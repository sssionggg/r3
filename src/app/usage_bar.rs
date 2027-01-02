#![forbid(unsafe_code)]

//! Daily spend/token vs. yesterday comparison, per-window reset pace targets, and streak tracking
//! for the bottom usage status bar, the fallback top-bar Usage pill when hidden, and the
//! quick-peek popover.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::client::ClientCommand;
use crate::protocol::{
    ServerProvider, ServerProviderUsageWindow, UsageSummary, epoch_secs_now, format_day_from_days,
    local_utc_offset_secs, parse_day_to_days, parse_iso8601_utc_secs, usage_window_bounds,
};
use crate::ui::theme::provider_display_name;

use super::AppState;

/// Minimum interval between debounced automatic status-bar usage fetches (e.g. after turns finish).
const AUTO_USAGE_DEBOUNCE: Duration = Duration::from_secs(45);
/// Periodic background refresh interval for today-vs-yesterday usage while connected.
const PERIODIC_USAGE_REFRESH: Duration = Duration::from_secs(180);
/// Periodic background refresh interval for provider quota limits while connected.
const PERIODIC_LIMITS_REFRESH: Duration = Duration::from_secs(300);
/// Maximum number of local dates retained in `usage_quota_cleared_days`.
const MAX_STREAK_DAYS_STORED: usize = 120;
/// Maximum observed burndown samples retained per provider limit window.
const MAX_LIMIT_SAMPLES_PER_WINDOW: usize = 180;
/// Minimum elapsed seconds before recording an unchanged quota reading.
const LIMIT_SAMPLE_HEARTBEAT_SECS: i64 = 1800;

#[derive(Default)]
pub struct UsageBarState {
    pub summary: Option<Arc<UsageSummary>>,
    pub loading: bool,
    pub awaiting_fresh: bool,
    pub dirty: bool,
    pub last_fetched_at: Option<Instant>,
    pub last_limits_fetched_at: Option<Instant>,
    pub last_clock_min: i64,
    pub popover_open: bool,
}

impl UsageBarState {
    pub fn reset_for_server_change(&mut self) {
        self.summary = None;
        self.loading = false;
        self.awaiting_fresh = false;
        self.dirty = false;
        self.last_fetched_at = None;
        self.last_limits_fetched_at = None;
        self.popover_open = false;
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DailyCompare {
    pub has_data: bool,
    pub today_day: String,
    pub yesterday_day: String,
    /// `None` when every bucket today is unpriced (never misreports unknown cost as `$0.00`).
    pub today_cost: Option<f64>,
    pub yesterday_cost: Option<f64>,
    pub today_tokens: u64,
    pub yesterday_tokens: u64,
    pub cost_delta_pct: Option<f64>,
    pub tokens_delta_pct: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaWindowKind {
    ShortWindow,
    MultiDay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QuotaTone {
    Neutral,
    Warning,
    Success,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QuotaWindowTarget {
    pub provider_key: String,
    pub provider_name: String,
    pub short_provider: String,
    pub window_id: String,
    pub window_label: String,
    pub short_window: String,
    pub kind: QuotaWindowKind,
    pub used_pct: f64,
    pub remaining_pct: f64,
    pub elapsed_pct: Option<f64>,
    pub time_left_pct: Option<f64>,
    pub need_today_pct: f64,
    pub goal_frac: f64,
    pub resets_in_secs: Option<i64>,
    pub resets_short: String,
    pub is_behind_pace: bool,
    pub is_cleared: bool,
    pub target_label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct UsageBarSnapshot {
    pub daily: DailyCompare,
    pub windows: Vec<QuotaWindowTarget>,
    pub daily_target_pct: Option<u32>,
    pub goal_cleared: bool,
    pub streak_days: u32,
    pub next_pill_text: String,
    pub next_pill_short: String,
    pub top_hint: Option<String>,
    pub next_pill_tone: QuotaTone,
}

pub fn short_provider_name(driver_key: &str, display_name: &str) -> String {
    let lower = driver_key.to_ascii_lowercase();
    if lower.contains("claude") {
        "Claude".to_owned()
    } else if lower.contains("codex") || lower.contains("openai") {
        "Codex".to_owned()
    } else if lower.contains("antigravity") {
        "Antigravity".to_owned()
    } else if lower.contains("copilot") {
        "Copilot".to_owned()
    } else if lower.contains("opencode") {
        "OpenCode".to_owned()
    } else if lower == "pi" || lower.starts_with("pi-") {
        "Pi".to_owned()
    } else if lower.contains("muse") {
        "Muse".to_owned()
    } else {
        display_name
            .split_whitespace()
            .next()
            .unwrap_or(display_name)
            .to_owned()
    }
}

pub fn short_window_label(win: &ServerProviderUsageWindow) -> String {
    if let Some(mins) = win.window_duration_mins {
        if mins == 300 {
            return "5h".to_owned();
        }
        if mins == 1440 {
            return "24h".to_owned();
        }
        if mins == 10_080 {
            return "7d".to_owned();
        }
        if mins >= 1440 && mins.is_multiple_of(1440) {
            return format!("{}d", mins / 1440);
        }
        if mins >= 60 && mins.is_multiple_of(60) {
            return format!("{}h", mins / 60);
        }
    }
    let lower = win.label.to_ascii_lowercase();
    if lower.contains("weekly") || lower.contains("7-day") || lower.contains("7 day") {
        "7d".to_owned()
    } else if lower.contains("5-hour") || lower.contains("5 hour") {
        "5h".to_owned()
    } else if lower.contains("daily") || lower.contains("24") {
        "24h".to_owned()
    } else {
        win.label.clone()
    }
}

/// Compact countdown string (`1h 24m`, `3d 2h`, `45m`, `<1m`) from remaining seconds.
pub fn format_countdown_short(secs_left: i64) -> String {
    if secs_left <= 0 {
        return "now".to_owned();
    }
    if secs_left < 60 {
        return "<1m".to_owned();
    }
    let total_mins = (secs_left + 30) / 60;
    if total_mins < 60 {
        return format!("{total_mins}m");
    }
    let total_hrs = total_mins / 60;
    let rem_mins = total_mins % 60;
    if total_hrs < 24 {
        if rem_mins == 0 {
            format!("{total_hrs}h")
        } else {
            format!("{total_hrs}h {rem_mins}m")
        }
    } else {
        let days = total_hrs / 24;
        let rem_hrs = total_hrs % 24;
        if rem_hrs == 0 {
            format!("{days}d")
        } else {
            format!("{days}d {rem_hrs}h")
        }
    }
}

fn compute_daily_compare(
    summary: Option<&UsageSummary>,
    today_day: &str,
    yesterday_day: &str,
) -> DailyCompare {
    let mut out = DailyCompare {
        today_day: today_day.to_owned(),
        yesterday_day: yesterday_day.to_owned(),
        ..DailyCompare::default()
    };
    let Some(summary) = summary else {
        return out;
    };
    if summary.since_day.is_empty() && summary.buckets.is_empty() {
        return out;
    }
    out.has_data = true;

    let mut today_cost = 0.0f64;
    let mut today_tokens = 0u64;
    let mut today_records = 0u64;
    let mut today_unpriced_records = 0u64;

    let mut yest_cost = 0.0f64;
    let mut yest_tokens = 0u64;
    let mut yest_records = 0u64;
    let mut yest_unpriced_records = 0u64;

    for b in &summary.buckets {
        // Ignore hourly buckets unless day matches cleanly (status bar fetches daily resolution,
        // and fallback checks daily summaries; summing hourly buckets of the same day is still valid).
        if b.day == today_day {
            today_cost += b.cost_usd;
            today_tokens += b.totals.total_tokens();
            today_records += b.records;
            today_unpriced_records += b.unpriced_records;
        } else if b.day == yesterday_day {
            yest_cost += b.cost_usd;
            yest_tokens += b.totals.total_tokens();
            yest_records += b.records;
            yest_unpriced_records += b.unpriced_records;
        }
    }

    let today_unknown = today_records > 0 && today_unpriced_records >= today_records && today_cost <= 0.0;
    let yest_unknown = yest_records > 0 && yest_unpriced_records >= yest_records && yest_cost <= 0.0;

    out.today_cost = (!today_unknown).then_some(today_cost);
    out.yesterday_cost = (!yest_unknown).then_some(yest_cost);
    out.today_tokens = today_tokens;
    out.yesterday_tokens = yest_tokens;

    if let (Some(tc), Some(yc)) = (out.today_cost, out.yesterday_cost)
        && yc >= 0.01
    {
        out.cost_delta_pct = Some(((tc - yc) / yc) * 100.0);
    }
    if yest_tokens > 0 {
        out.tokens_delta_pct =
            Some(((today_tokens as f64 - yest_tokens as f64) / yest_tokens as f64) * 100.0);
    }
    out
}

pub fn compute_window_target(
    prov: &ServerProvider,
    win: &ServerProviderUsageWindow,
    now_secs: i64,
    secs_until_midnight: i64,
) -> QuotaWindowTarget {
    let driver_key = if prov.driver.is_empty() {
        prov.instance_id.as_str()
    } else {
        prov.driver.as_str()
    };
    let provider_name = prov
        .display_name
        .as_deref()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| provider_display_name(driver_key))
        .to_owned();
    let short_provider = short_provider_name(driver_key, &provider_name);
    let short_window = short_window_label(win);

    let used_pct = win.used_percent.clamp(0.0, 100.0);
    let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
    let resets_in_secs = win
        .resets_at
        .as_deref()
        .and_then(parse_iso8601_utc_secs)
        .map(|reset| (reset - now_secs).max(0));
    let resets_short = resets_in_secs.map(format_countdown_short).unwrap_or_default();
    let duration_secs = win
        .window_duration_mins
        .filter(|&m| m > 0)
        .map(|m| m as i64 * 60);

    let time_left_pct = resets_in_secs.zip(duration_secs).map(|(left, dur)| {
        ((left.min(dur) as f64 / dur as f64) * 100.0).clamp(0.0, 100.0)
    });
    let elapsed_pct = time_left_pct.map(|rem| (100.0 - rem).clamp(0.0, 100.0));

    let kind = match win.window_duration_mins {
        Some(m) if m > 1440 => QuotaWindowKind::MultiDay,
        Some(_) => QuotaWindowKind::ShortWindow,
        None => {
            let lower = win.label.to_ascii_lowercase();
            if lower.contains("weekly") || lower.contains("week") || lower.contains("7d") {
                QuotaWindowKind::MultiDay
            } else {
                QuotaWindowKind::ShortWindow
            }
        }
    };

    let (need_today_pct, goal_frac, is_behind_pace, is_cleared, target_label) = match kind {
        QuotaWindowKind::MultiDay => {
            // Target percentage by local end-of-day to finish cleanly at 100% by reset.
            let eod_elapsed_pct = match (resets_in_secs, duration_secs) {
                (Some(left), Some(dur)) => {
                    let left_at_eod = (left - secs_until_midnight).max(0).min(dur);
                    let elapsed_by_eod = (dur - left_at_eod).max(0);
                    ((elapsed_by_eod as f64 / dur as f64) * 100.0).clamp(0.0, 100.0)
                }
                _ => elapsed_pct.unwrap_or(100.0),
            };
            let need = (eod_elapsed_pct - used_pct).max(0.0);
            let cleared = need < 1.0 || remaining_pct <= 5.0;
            let frac = if cleared || eod_elapsed_pct <= 0.5 {
                1.0
            } else {
                (used_pct / eod_elapsed_pct).clamp(0.0, 1.0)
            };
            let behind = !cleared && elapsed_pct.is_some_and(|e| e - used_pct >= 6.0);
            let label = if cleared {
                "Done ✓".to_owned()
            } else {
                format!("+{:.0}% today", need.ceil())
            };
            (need, frac, behind, cleared, label)
        }
        QuotaWindowKind::ShortWindow => {
            let cleared = remaining_pct <= 5.0 || used_pct >= 90.0;
            let pace_gap = elapsed_pct.map_or(0.0, |e| e - used_pct);
            let frac = if cleared {
                1.0
            } else if let Some(e) = elapsed_pct {
                // Avoid penalizing the first few minutes of a brand-new window.
                (used_pct / e.max(20.0)).clamp(0.0, 1.0)
            } else {
                (used_pct / 90.0).clamp(0.0, 1.0)
            };
            let expiring_soon = resets_in_secs.is_some_and(|s| s <= 2 * 3600);
            let behind = !cleared && remaining_pct >= 15.0 && (pace_gap >= 10.0 || expiring_soon);
            let label = if cleared {
                "Done ✓".to_owned()
            } else {
                format!("{remaining_pct:.0}% left")
            };
            (remaining_pct, frac, behind, cleared, label)
        }
    };

    QuotaWindowTarget {
        provider_key: driver_key.to_owned(),
        provider_name,
        short_provider,
        window_id: format!("{}/{}", prov.instance_id, win.id),
        window_label: win.label.clone(),
        short_window,
        kind,
        used_pct,
        remaining_pct,
        elapsed_pct,
        time_left_pct,
        need_today_pct,
        goal_frac,
        resets_in_secs,
        resets_short,
        is_behind_pace,
        is_cleared,
        target_label,
    }
}

/// Counts consecutive cleared local days ending at `today_day` (or `yesterday_day` while today is
/// still in progress).
pub fn count_streak_days(cleared_days: &[String], today_day: &str, yesterday_day: &str) -> u32 {
    let mut day_nums: Vec<i64> = cleared_days
        .iter()
        .filter_map(|d| parse_day_to_days(d))
        .collect();
    if day_nums.is_empty() {
        return 0;
    }
    day_nums.sort_unstable();
    day_nums.dedup();
    let Some(today_n) = parse_day_to_days(today_day) else {
        return 0;
    };
    let yest_n = parse_day_to_days(yesterday_day).unwrap_or(today_n - 1);

    let mut cursor = if day_nums.binary_search(&today_n).is_ok() {
        today_n
    } else if day_nums.binary_search(&yest_n).is_ok() {
        yest_n
    } else {
        return 0;
    };

    let mut streak = 0u32;
    while day_nums.binary_search(&cursor).is_ok() {
        streak += 1;
        cursor -= 1;
    }
    streak
}

pub fn record_cleared_day(cleared_days: &mut Vec<String>, day: &str) -> bool {
    if day.is_empty() || cleared_days.iter().any(|d| d == day) {
        return false;
    }
    cleared_days.push(day.to_owned());
    cleared_days.sort();
    cleared_days.dedup();
    if cleared_days.len() > MAX_STREAK_DAYS_STORED {
        let excess = cleared_days.len() - MAX_STREAK_DAYS_STORED;
        cleared_days.drain(0..excess);
    }
    true
}

impl AppState {
    pub fn shows_usage_status_bar(&self) -> bool {
        self.persisted.show_usage_status_bar && !self.needs_connection()
    }

    pub fn toggle_usage_status_bar(&mut self) {
        self.persisted.show_usage_status_bar = !self.persisted.show_usage_status_bar;
        self.usage_bar.popover_open = false;
        self.usage_bar.dirty = true;
        self.save_persisted();
    }

    pub fn toggle_usage_bar_popover(&mut self) {
        self.clear_active_tooltip();
        self.usage_bar.popover_open = !self.usage_bar.popover_open;
        if self.usage_bar.popover_open {
            self.close_notifications_tray();
        }
        if self.usage_bar.popover_open && self.connection.is_live() {
            let stale_usage = self
                .usage_bar
                .last_fetched_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(60));
            if stale_usage && !self.usage_bar.loading {
                self.load_status_bar_usage(false);
            }
            let stale_limits = self
                .usage_bar
                .last_limits_fetched_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(120));
            if stale_limits && !self.limits_loading {
                self.refresh_provider_limits_quiet();
            }
        }
    }

    pub fn close_usage_bar_popover(&mut self) {
        self.usage_bar.popover_open = false;
    }

    pub fn refresh_usage_bar_now(&mut self) {
        if !self.connection.is_live() {
            return;
        }
        self.load_status_bar_usage(true);
        self.refresh_provider_limits_quiet();
    }

    pub fn load_status_bar_usage(&mut self, await_refresh: bool) {
        if self.bridge.is_none() || !self.connection.is_live() {
            return;
        }
        let bounds = usage_window_bounds(2, false);
        self.usage_bar.loading = true;
        self.usage_bar.awaiting_fresh = await_refresh;
        self.usage_bar.dirty = false;
        self.usage_bar.last_fetched_at = Some(Instant::now());
        self.send_live(ClientCommand::LoadStatusBarUsage {
            bounds: Box::new(bounds),
            await_refresh,
        });
    }

    /// Refreshes provider quota limits in the background without triggering the Usage page's
    /// toolbar spinner or error state.
    pub(super) fn refresh_provider_limits_quiet(&mut self) {
        if self.bridge.is_none() || !self.connection.is_live() {
            return;
        }
        self.usage_bar.last_limits_fetched_at = Some(Instant::now());
        self.send_live(ClientCommand::RefreshProviderLimits);
    }

    pub(super) fn finish_status_bar_usage_loaded(&mut self, summary: Option<Box<UsageSummary>>) {
        let Some(summary) = summary else {
            self.usage_bar.loading = false;
            self.usage_bar.awaiting_fresh = false;
            return;
        };
        let summary = Arc::new(*summary);
        let needs_fresh = !self.usage_bar.awaiting_fresh && summary.has_refreshing_source();
        self.usage_bar.summary = Some(summary);
        if needs_fresh {
            self.load_status_bar_usage(true);
        } else {
            self.usage_bar.loading = false;
            self.usage_bar.awaiting_fresh = false;
        }
        self.sync_usage_quota_streak();
    }

    pub(super) fn mark_usage_bar_dirty(&mut self) {
        self.usage_bar.dirty = true;
    }

    /// Resolves `(today_ymd, yesterday_ymd, secs_until_midnight, source_summary)` deterministically
    /// from `now_secs`.
    fn usage_bar_daily_source(&self, now_secs: i64) -> (String, String, i64, Option<&UsageSummary>) {
        let offset = local_utc_offset_secs();
        let local_secs = now_secs + offset;
        let local_days = local_secs.div_euclid(86_400);
        let secs_into_day = local_secs.rem_euclid(86_400);
        let secs_until_midnight = (86_400 - secs_into_day).max(1);

        if let Some(summary) = self.usage_bar.summary.as_deref() {
            let today = format_day_from_days(local_days);
            let yest = format_day_from_days(local_days - 1);
            return (today, yest, secs_until_midnight, Some(summary));
        }

        // In offline demo / fixture mode (`bridge.is_none()`), anchor "today" to the demo summary's
        // `until_day` so Today vs Yesterday renders realistic demo totals immediately.
        if self.bridge.is_none()
            && !self.usage_summary.until_day.is_empty()
            && let Some(end_days) = parse_day_to_days(&self.usage_summary.until_day)
        {
            let today = format_day_from_days(end_days);
            let yest = format_day_from_days(end_days - 1);
            return (today, yest, secs_until_midnight, Some(self.usage_summary.as_ref()));
        }

        let today = format_day_from_days(local_days);
        let yest = format_day_from_days(local_days - 1);
        (today, yest, secs_until_midnight, None)
    }

    pub fn usage_bar_snapshot(&self, now_secs: i64) -> UsageBarSnapshot {
        let (today_day, yesterday_day, secs_until_midnight, summary) =
            self.usage_bar_daily_source(now_secs);
        let daily = compute_daily_compare(summary, &today_day, &yesterday_day);

        let mut windows: Vec<QuotaWindowTarget> = Vec::new();
        for prov in self.providers.iter() {
            let Some(limits) = prov.usage_limits.as_ref() else {
                continue;
            };
            for win in &limits.windows {
                windows.push(compute_window_target(prov, win, now_secs, secs_until_midnight));
            }
        }

        // Order popover rows: behind-pace short windows expiring soonest first, then multi-day
        // slices still needing burn today, then remaining windows by soonest reset.
        windows.sort_by(|a, b| {
            let rank = |w: &QuotaWindowTarget| -> u8 {
                if w.is_cleared {
                    3
                } else if w.kind == QuotaWindowKind::ShortWindow && w.is_behind_pace {
                    0
                } else if w.need_today_pct >= 1.0 {
                    1
                } else {
                    2
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| {
                    a.resets_in_secs
                        .unwrap_or(i64::MAX)
                        .cmp(&b.resets_in_secs.unwrap_or(i64::MAX))
                })
                .then_with(|| {
                    b.need_today_pct
                        .partial_cmp(&a.need_today_pct)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.window_id.cmp(&b.window_id))
        });

        let (daily_target_pct, goal_cleared) = if windows.is_empty() {
            (None, false)
        } else {
            let mean = windows.iter().map(|w| w.goal_frac).sum::<f64>() / windows.len() as f64;
            let pct = ((mean * 100.0).round() as u32).min(100);
            let cleared = pct >= 100 || windows.iter().all(|w| w.is_cleared);
            (Some(if cleared { 100 } else { pct }), cleared)
        };

        let mut streak_days =
            count_streak_days(&self.persisted.usage_quota_cleared_days, &today_day, &yesterday_day);
        // Reflect today's newly cleared goal immediately even before persistence flushes.
        if goal_cleared
            && !self
                .persisted
                .usage_quota_cleared_days
                .iter()
                .any(|d| d == &today_day)
        {
            streak_days += 1;
        }

        let (next_pill_text, next_pill_short, top_hint, next_pill_tone) = if windows.is_empty() {
            ("Quota limits".to_owned(), "Limits".to_owned(), None, QuotaTone::Neutral)
        } else if goal_cleared {
            (
                "Today’s quota cleared".to_owned(),
                "Cleared ✓".to_owned(),
                Some("Today’s quota cleared".to_owned()),
                QuotaTone::Success,
            )
        } else if let Some(top) = windows.first() {
            let reset_part = if top.resets_short.is_empty() {
                String::new()
            } else {
                format!(" · {}", top.resets_short)
            };
            let hint_reset = if top.resets_short.is_empty() {
                String::new()
            } else {
                format!(" ({})", top.resets_short)
            };
            match top.kind {
                QuotaWindowKind::ShortWindow => {
                    let full = format!(
                        "Use {} · {:.0}% left{reset_part}",
                        top.short_provider, top.remaining_pct
                    );
                    let short = format!("{} {:.0}%{reset_part}", top.short_provider, top.remaining_pct);
                    let (hint, tone) = if top.is_behind_pace {
                        (
                            format!(
                                "Behind pace · {} {:.0}% left{hint_reset}",
                                top.short_provider, top.remaining_pct
                            ),
                            QuotaTone::Warning,
                        )
                    } else {
                        (
                            format!(
                                "{} {:.0}% left{hint_reset}",
                                top.short_provider, top.remaining_pct
                            ),
                            QuotaTone::Neutral,
                        )
                    };
                    (full, short, Some(hint), tone)
                }
                QuotaWindowKind::MultiDay => {
                    let need = top.need_today_pct.ceil();
                    let full = format!(
                        "Use {} · +{need:.0}% today{reset_part}",
                        top.short_provider
                    );
                    let short = format!("{} +{need:.0}%", top.short_provider);
                    let (hint, tone) = if top.is_behind_pace {
                        (
                            format!(
                                "Behind pace · {} +{need:.0}% today{hint_reset}",
                                top.short_provider
                            ),
                            QuotaTone::Warning,
                        )
                    } else if need >= 10.0 {
                        (
                            format!(
                                "Daily target · {} +{need:.0}% today{hint_reset}",
                                top.short_provider
                            ),
                            QuotaTone::Warning,
                        )
                    } else {
                        (
                            format!("{} +{need:.0}% today{hint_reset}", top.short_provider),
                            QuotaTone::Neutral,
                        )
                    };
                    (full, short, Some(hint), tone)
                }
            }
        } else {
            ("Quota limits".to_owned(), "Limits".to_owned(), None, QuotaTone::Neutral)
        };

        UsageBarSnapshot {
            daily,
            windows,
            daily_target_pct,
            goal_cleared,
            streak_days,
            next_pill_text,
            next_pill_short,
            top_hint,
            next_pill_tone,
        }
    }

    pub fn set_limits_view_mode(&mut self, mode: super::LimitsViewMode) {
        self.limits_view_mode = mode;
    }

    pub fn select_limit_window(&mut self, instance_id: String, window_id: String) {
        self.limits_selected_window.insert(instance_id, window_id);
    }

    /// Appends observed quota-remaining points for every active provider window so the Limits
    /// burndown chart builds a real historical curve over time.
    pub fn record_usage_limit_samples(&mut self, now_secs: i64) -> bool {
        let mut changed = false;
        for prov in self.providers.iter() {
            let Some(limits) = prov.usage_limits.as_ref() else {
                continue;
            };
            for win in &limits.windows {
                let key = format!("{}/{}", prov.instance_id, win.id);
                let remaining_pct = (100.0 - win.used_percent).clamp(0.0, 100.0) as f32;
                let resets_at_secs = win.resets_at.as_deref().and_then(parse_iso8601_utc_secs);
                let dur_secs = win
                    .window_duration_mins
                    .filter(|&m| m > 0)
                    .map(|m| m as i64 * 60)
                    .unwrap_or(7 * 86_400);
                let entry = self.persisted.usage_limit_history.entry(key).or_default();

                let should_push = match entry.last() {
                    None => true,
                    Some(last) => {
                        (last.remaining_pct - remaining_pct).abs() >= 0.5
                            || last.resets_at_secs != resets_at_secs
                            || now_secs.saturating_sub(last.at_secs) >= LIMIT_SAMPLE_HEARTBEAT_SECS
                    }
                };
                if should_push {
                    entry.push(crate::storage::UsageLimitSample {
                        at_secs: now_secs,
                        remaining_pct,
                        resets_at_secs,
                    });
                    changed = true;
                }

                // Prune samples older than two window lengths (or 14 days) and cap count.
                let min_keep = resets_at_secs
                    .map(|r| r - dur_secs.saturating_mul(2))
                    .unwrap_or(now_secs - 14 * 86_400)
                    .max(now_secs - 14 * 86_400);
                let before_len = entry.len();
                entry.retain(|s| s.at_secs >= min_keep);
                if entry.len() > MAX_LIMIT_SAMPLES_PER_WINDOW {
                    let excess = entry.len() - MAX_LIMIT_SAMPLES_PER_WINDOW;
                    entry.drain(0..excess);
                }
                if entry.len() != before_len {
                    changed = true;
                }
            }
        }
        changed
    }

    /// Seeds realistic demo burndown curves in fixture mode (`bridge.is_none()`) so the Limits
    /// burndown chart immediately renders with a genuine multi-day/session history.
    #[cfg(any(test, debug_assertions))]
    pub(super) fn seed_demo_limit_history(&mut self) {
        type DemoCurve = (&'static str, &'static str, &'static [(f64, f32)]);
        let now_secs = epoch_secs_now();
        let curves: &[DemoCurve] = &[
            (
                "claude-code",
                "claude-weekly",
                &[
                    (0.00, 100.0),
                    (0.08, 96.0),
                    (0.15, 89.0),
                    (0.22, 85.0),
                    (0.30, 82.0),
                    (0.36, 73.0),
                    (0.43, 68.0),
                    (0.50, 61.0),
                    (0.56, 54.0),
                    (0.64, 52.0),
                    (0.70, 48.0),
                    (0.75, 46.0),
                ],
            ),
            (
                "claude-code",
                "claude-5h",
                &[
                    (0.00, 100.0),
                    (0.12, 92.0),
                    (0.24, 84.0),
                    (0.36, 75.0),
                    (0.48, 69.0),
                    (0.60, 62.0),
                ],
            ),
            (
                "codex",
                "codex-weekly",
                &[
                    (0.00, 100.0),
                    (0.10, 97.0),
                    (0.18, 91.0),
                    (0.28, 88.0),
                    (0.36, 82.0),
                    (0.44, 78.0),
                    (0.52, 74.0),
                    (0.60, 71.0),
                    (0.68, 69.0),
                ],
            ),
            (
                "codex",
                "codex-5h",
                &[
                    (0.00, 100.0),
                    (0.14, 95.0),
                    (0.28, 88.0),
                    (0.40, 84.0),
                    (0.52, 78.0),
                ],
            ),
        ];

        for prov in self.providers.iter() {
            let Some(limits) = prov.usage_limits.as_ref() else {
                continue;
            };
            for win in &limits.windows {
                let Some((_, _, pts)) = curves
                    .iter()
                    .find(|(p, w, _)| *p == prov.instance_id && *w == win.id)
                else {
                    continue;
                };
                let (Some(reset_secs), Some(dur_mins)) = (
                    win.resets_at.as_deref().and_then(parse_iso8601_utc_secs),
                    win.window_duration_mins,
                ) else {
                    continue;
                };
                let dur_secs = dur_mins as i64 * 60;
                let start_secs = reset_secs - dur_secs;
                let elapsed = (now_secs - start_secs).max(60);
                let last_frac = pts.last().map_or(1.0, |(f, _)| *f).max(0.01);
                let samples: Vec<crate::storage::UsageLimitSample> = pts
                    .iter()
                    .map(|&(frac, rem)| {
                        let t = start_secs + ((frac / last_frac) * elapsed as f64).round() as i64;
                        crate::storage::UsageLimitSample {
                            at_secs: t.min(now_secs),
                            remaining_pct: rem,
                            resets_at_secs: Some(reset_secs),
                        }
                    })
                    .collect();
                self.persisted
                    .usage_limit_history
                    .insert(format!("{}/{}", prov.instance_id, win.id), samples);
            }
        }
    }

    pub(super) fn sync_usage_quota_streak(&mut self) {
        if self.bridge.is_none() {
            return;
        }
        let now_secs = epoch_secs_now();
        let mut save = self.record_usage_limit_samples(now_secs);
        let snap = self.usage_bar_snapshot(now_secs);
        if snap.goal_cleared
            && record_cleared_day(
                &mut self.persisted.usage_quota_cleared_days,
                &snap.daily.today_day,
            )
        {
            save = true;
        }
        if save {
            self.save_persisted();
        }
    }

    /// Drives quiet background refreshes for the bottom usage status bar (and the fallback top-bar
    /// Usage pill when the status bar is hidden), and schedules minute-boundary countdown ticks
    /// only while a live countdown is visible.
    pub fn poll_usage_status_bar(&mut self, now: Instant, tx: &mut rune::Tx) -> bool {
        if self.needs_connection() || !self.connection.is_live() {
            return false;
        }
        let mut dirty = false;

        let should_fetch_usage = !self.usage_bar.loading
            && match self.usage_bar.last_fetched_at {
                None => self.usage_bar.dirty,
                Some(last) => {
                    let elapsed = now.saturating_duration_since(last);
                    (self.usage_bar.dirty && elapsed >= AUTO_USAGE_DEBOUNCE)
                        || elapsed >= PERIODIC_USAGE_REFRESH
                }
            };
        if should_fetch_usage {
            self.load_status_bar_usage(false);
        }

        let now_secs = epoch_secs_now();
        let any_window_expired = self
            .providers
            .iter()
            .filter_map(|p| p.usage_limits.as_ref())
            .flat_map(|l| &l.windows)
            .filter_map(|w| w.resets_at.as_deref().and_then(parse_iso8601_utc_secs))
            .any(|reset| reset <= now_secs);
        let should_fetch_limits = !self.limits_loading
            && match self.usage_bar.last_limits_fetched_at {
                None => any_window_expired,
                Some(last) => {
                    let elapsed = now.saturating_duration_since(last);
                    (any_window_expired && elapsed >= AUTO_USAGE_DEBOUNCE)
                        || elapsed >= PERIODIC_LIMITS_REFRESH
                }
            };
        if should_fetch_limits {
            self.refresh_provider_limits_quiet();
        }

        let now_min = now_secs.div_euclid(60);
        if self.usage_bar.last_clock_min != now_min {
            self.usage_bar.last_clock_min = now_min;
            dirty = true;
        }

        let countdown_visible = self.shows_usage_status_bar()
            || self.usage_bar.popover_open
            || (self.active_tab == super::WorkspaceTab::Usage
                && self.usage_metric == super::UsageMetric::Limits);
        if countdown_visible
            && self
                .providers
                .iter()
                .filter_map(|p| p.usage_limits.as_ref())
                .flat_map(|l| &l.windows)
                .any(|w| w.resets_at.is_some())
        {
            let secs_to_next_min = (60 - now_secs.rem_euclid(60)).clamp(1, 60) as u64;
            tx.wake_after(Duration::from_secs(secs_to_next_min));
        }
        dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerProviderUsageLimits, UsageBucket, UsageTokenTotals};

    fn mk_provider_window(
        used_percent: f64,
        resets_in_secs: i64,
        duration_mins: u64,
        now_secs: i64,
    ) -> (ServerProvider, ServerProviderUsageWindow) {
        let win = ServerProviderUsageWindow {
            id: "w1".to_owned(),
            kind: if duration_mins > 1440 { "weekly" } else { "session" }.to_owned(),
            label: if duration_mins > 1440 {
                "Weekly limit"
            } else {
                "5-hour session"
            }
            .to_owned(),
            used_percent,
            resets_at: Some(crate::protocol::iso8601_utc_from_epoch_secs(
                now_secs + resets_in_secs,
            )),
            overage_allowed: None,
            window_duration_mins: Some(duration_mins),
        };
        let prov = ServerProvider {
            instance_id: "codex".to_owned(),
            driver: "codex".to_owned(),
            display_name: Some("Codex".to_owned()),
            usage_limits: Some(ServerProviderUsageLimits {
                checked_at: crate::protocol::iso8601_utc_from_epoch_secs(now_secs),
                windows: vec![win.clone()],
                ..Default::default()
            }),
            ..Default::default()
        };
        (prov, win)
    }

    #[test]
    fn weekly_slice_math_targets_end_of_day_pace() {
        let now = 1_700_000_000;
        // 7-day window (168h). 84h (3.5d) left, 12h until midnight -> 72h left at midnight
        // -> 96/168 = 57.14% elapsed by midnight. Currently at 48% -> needs ~9.14% -> "+10% today".
        let (prov, win) = mk_provider_window(48.0, 84 * 3600, 10_080, now);
        let t = compute_window_target(&prov, &win, now, 12 * 3600);
        assert_eq!(t.kind, QuotaWindowKind::MultiDay);
        assert!((t.need_today_pct - 9.142857).abs() < 0.05);
        assert_eq!(t.target_label, "+10% today");
        assert!(!t.is_cleared);

        // Once used_pct reaches 58%, today's slice is done.
        let (prov2, win2) = mk_provider_window(58.0, 84 * 3600, 10_080, now);
        let t2 = compute_window_target(&prov2, &win2, now, 12 * 3600);
        assert!(t2.is_cleared);
        assert_eq!(t2.target_label, "Done ✓");
        assert_eq!(t2.goal_frac, 1.0);
    }

    #[test]
    fn short_window_flags_expiring_surplus_behind_pace() {
        let now = 1_700_000_000;
        // 5-hour window, 1h 24m (5040s) left -> 72% elapsed, only 42% used -> 58% left & behind pace.
        let (prov, win) = mk_provider_window(42.0, 5040, 300, now);
        let t = compute_window_target(&prov, &win, now, 10_000);
        assert_eq!(t.kind, QuotaWindowKind::ShortWindow);
        assert!(t.is_behind_pace);
        assert_eq!(t.target_label, "58% left");
        assert_eq!(t.resets_short, "1h 24m");
        assert!((t.remaining_pct - 58.0).abs() < 1e-6);
        assert!((t.elapsed_pct.unwrap() - 72.0).abs() < 1e-6);
        assert!((t.time_left_pct.unwrap() - 28.0).abs() < 1e-6);
    }

    #[test]
    fn daily_compare_computes_today_vs_yesterday_deltas() {
        let summary = UsageSummary {
            since_day: "2026-12-17".to_owned(),
            until_day: "2026-12-18".to_owned(),
            buckets: vec![
                UsageBucket {
                    day: "2026-12-17".to_owned(),
                    cost_usd: 20.0,
                    totals: UsageTokenTotals {
                        uncached_input_tokens: 1_000_000,
                        ..Default::default()
                    },
                    records: 5,
                    ..Default::default()
                },
                UsageBucket {
                    day: "2026-12-18".to_owned(),
                    cost_usd: 25.0,
                    totals: UsageTokenTotals {
                        uncached_input_tokens: 1_500_000,
                        ..Default::default()
                    },
                    records: 6,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let d = compute_daily_compare(Some(&summary), "2026-12-18", "2026-12-17");
        assert!(d.has_data);
        assert_eq!(d.today_cost, Some(25.0));
        assert_eq!(d.yesterday_cost, Some(20.0));
        assert!((d.cost_delta_pct.unwrap() - 25.0).abs() < 0.01);
        assert!((d.tokens_delta_pct.unwrap() - 50.0).abs() < 0.01);
    }

    #[test]
    fn streak_counts_consecutive_days_ending_today_or_yesterday() {
        let days: Vec<String> = ["2026-12-15", "2026-12-16", "2026-12-17"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        // Today still in progress, yesterday cleared -> keeps 3-day streak alive.
        assert_eq!(count_streak_days(&days, "2026-12-18", "2026-12-17"), 3);
        // Clearing today bumps it to 4.
        let mut days2 = days.clone();
        assert!(record_cleared_day(&mut days2, "2026-12-18"));
        assert!(!record_cleared_day(&mut days2, "2026-12-18"));
        assert_eq!(count_streak_days(&days2, "2026-12-18", "2026-12-17"), 4);
        // Skipping a full day resets streak to 0.
        assert_eq!(count_streak_days(&days, "2026-12-19", "2026-12-18"), 0);
    }
}

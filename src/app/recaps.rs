#![forbid(unsafe_code)]

mod work;
pub use work::{UsageActivity, WorkPeriod, WorkStats};

use std::collections::{HashMap, HashSet, VecDeque};

use jiff::{Timestamp, ToSpan, Zoned, civil::Date};
use rune::{ClipboardImage, Pixels, PowerEvent, task::Reply};
use uuid::Uuid;

use super::{ActiveModal, AppState, ConnectionState};
use crate::client::ClientCommand;
use crate::protocol::{PullRequestEntry, ThreadShell, UsageSummary, UsageWindowBounds};
use crate::ui::prs_issues_view::{PrLane, classify_pr_lane};

const MORNING: i8 = 5;
const MIN_REST_SECONDS: i64 = 4 * 60 * 60;

fn workday(date: Date, hour: i8) -> Date {
    if hour < MORNING {
        date.saturating_sub(1.day())
    } else {
        date
    }
}

fn monday(date: Date) -> Date {
    date.saturating_sub(date.weekday().to_monday_zero_offset().days())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecapKind {
    Daily,
    Weekly,
}

pub enum RecapUsage {
    Unavailable,
    Offline,
    Loading(Uuid),
    Ready(Box<UsageSummary>),
}

pub struct RecapReport {
    pub kind: RecapKind,
    pub now: Zoned,
    pub first: Date,
    pub last: Date,
    pub usage: RecapUsage,
    pub share: Option<SharePreview>,
    pub work: WorkStats,
    pub hourly_work: Vec<WorkPeriod>,
    /// One entry for each day of a measured week, Monday first.
    pub days: Vec<WorkStats>,
    pub hover_day: Option<usize>,
    pub share_time: bool,
    week_activity: HashMap<String, Timestamp>,
}

pub enum SharePreview {
    Rendering(Reply<Option<ShareImage>>),
    Ready(ShareImage),
    Failed,
}

pub struct ShareImage {
    pub preview: Pixels,
    pub png: ClipboardImage,
    pub message: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub struct Activity<'a> {
    pub thread: &'a ThreadShell,
    pub started: bool,
    pub settled: bool,
    pub preview: Option<&'a str>,
}

/// Counts of currently open PRs by status lane plus PRs merged/closed during the recap period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrStatusCounts {
    pub fix: usize,
    pub review: usize,
    pub ready: usize,
    pub waiting: usize,
    pub draft: usize,
    pub merged_yesterday: usize,
    pub closed_yesterday: usize,
    pub merged_additions: usize,
    pub merged_deletions: usize,
}

impl PrStatusCounts {
    pub fn open(&self) -> usize {
        self.fix + self.review + self.ready + self.waiting + self.draft
    }

    pub fn has_any(&self) -> bool {
        self.open() > 0 || self.merged_yesterday > 0 || self.closed_yesterday > 0
    }

    pub fn record(&mut self, lane: PrLane, pr: &PullRequestEntry, in_period: bool) {
        match lane {
            PrLane::FixAndShip => self.fix += 1,
            PrLane::ReviewQueue => self.review += 1,
            PrLane::ReadyToMerge => self.ready += 1,
            PrLane::Waiting => self.waiting += 1,
            PrLane::Draft => self.draft += 1,
            PrLane::Merged if in_period => {
                self.merged_yesterday += 1;
                self.merged_additions = self.merged_additions.saturating_add(pr.additions as usize);
                self.merged_deletions = self.merged_deletions.saturating_add(pr.deletions as usize);
            }
            PrLane::Closed if in_period => {
                self.closed_yesterday += 1;
            }
            PrLane::Merged | PrLane::Closed => {}
        }
    }
}

fn activity_times(t: &ThreadShell) -> impl Iterator<Item = &str> {
    [
        Some(t.created_at.as_str()),
        t.settled_at.as_deref(),
        t.latest_visible_message
            .as_ref()
            .map(|m| m.updated_at.as_str()),
        Some(t.updated_at.as_str()),
        t.latest_user_message_at.as_deref(),
        t.latest_run_requested_at.as_deref(),
        t.latest_run_started_at.as_deref(),
        t.latest_run_completed_at.as_deref(),
    ]
    .into_iter()
    .flatten()
}

impl RecapReport {
    pub fn new(kind: RecapKind, now: Zoned) -> Self {
        let (first, last) = match kind {
            RecapKind::Daily => {
                let yesterday = workday(now.date(), now.hour()).saturating_sub(1.day());
                (yesterday, yesterday)
            }
            RecapKind::Weekly => {
                let start = monday(now.date());
                (
                    start.saturating_sub(7.days()),
                    start.saturating_sub(1.day()),
                )
            }
        };
        Self {
            kind,
            now,
            first,
            last,
            usage: RecapUsage::Unavailable,
            share: None,
            work: WorkStats::default(),
            hourly_work: Vec::new(),
            days: Vec::new(),
            hover_day: None,
            share_time: true,
            week_activity: HashMap::new(),
        }
    }

    fn bounds(&self) -> UsageWindowBounds {
        UsageWindowBounds {
            since_day: self.first.to_string(),
            until_day: self.last.to_string(),
            time_zone: self.now.time_zone().iana_name().unwrap_or("UTC").to_owned(),
            resolution: "day".into(),
            since_time: None,
            until_time: None,
        }
    }

    fn cache_key(&self) -> (Date, Date, String) {
        (
            self.first,
            self.last,
            self.now.time_zone().iana_name().unwrap_or("UTC").to_owned(),
        )
    }

    /// True while required remote data for this recap is still in flight, so the dialog holds a
    /// single loading view until the full recap is ready rather than shifting as pieces arrive.
    pub fn is_loading(&self, s: &AppState) -> bool {
        if matches!(self.usage, RecapUsage::Loading(_)) {
            return true;
        }
        matches!(self.kind, RecapKind::Daily)
            && s.pull_requests.is_empty()
            && s.pull_requests_loading()
    }

    fn in_period(&self, time: &str) -> Option<Timestamp> {
        let timestamp = time.parse::<Timestamp>().ok()?;
        let local = self.now.time_zone().to_datetime(timestamp);
        let day = match self.kind {
            RecapKind::Daily => workday(local.date(), local.hour()),
            RecapKind::Weekly => local.date(),
        };
        (self.first..=self.last).contains(&day).then_some(timestamp)
    }

    // The shell is a snapshot, not a run log. Count a thread once even if several
    // events fall in the period. Never excerpt a message from a later day.
    pub fn activity<'a>(&self, s: &'a AppState) -> Vec<Activity<'a>> {
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for t in s.all_threads_iter() {
            if !t.is_listed() || s.draft_threads.contains(&t.id) || !seen.insert(&t.id) {
                continue;
            }
            let started = self.in_period(&t.created_at);
            let settled = t.settled_at.as_deref().and_then(|at| self.in_period(at));
            let message = t.latest_visible_message.as_ref();
            let message_at = message.and_then(|m| self.in_period(&m.updated_at));
            let last = activity_times(t)
                .filter_map(|at| self.in_period(at))
                .chain(self.week_activity.get(&t.id).copied())
                .max();
            if let Some(at) = last {
                rows.push((
                    at,
                    Activity {
                        thread: t,
                        started: started.is_some(),
                        settled: settled.is_some(),
                        preview: message
                            .filter(|m| message_at.is_some() && m.role == "assistant")
                            .map(|m| m.text.trim())
                            .filter(|text| !text.is_empty()),
                    },
                ));
            }
        }
        rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Whether a pull request's merge/close/update event falls inside this recap period.
    pub fn pr_in_period(&self, pr: &PullRequestEntry) -> bool {
        let ts = if pr.state.eq_ignore_ascii_case("merged") {
            pr.merged_at
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(pr.updated_at.as_str())
        } else if pr.state.eq_ignore_ascii_case("closed") {
            pr.closed_at
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or(pr.updated_at.as_str())
        } else {
            pr.updated_at.as_str()
        };
        self.in_period(ts).is_some()
    }

    /// Deduplicated workspace pull requests annotated with their canonical lane and whether their
    /// merge/close timestamp falls inside this recap period.
    pub fn deduplicated_prs<'a>(&self, s: &'a AppState) -> Vec<(&'a PullRequestEntry, PrLane, bool)> {
        let mut seen: HashSet<(String, u64)> = HashSet::new();
        let mut out = Vec::new();
        for pr in &s.pull_requests {
            if seen.insert((pr.repository.to_ascii_lowercase(), pr.number)) {
                let lane = classify_pr_lane(s, pr);
                let in_period = self.pr_in_period(pr);
                out.push((pr, lane, in_period));
            }
        }
        out
    }

    /// Workspace-wide PR status counts (currently open by lane + merged/closed in this recap period).
    #[cfg(test)]
    pub fn pr_status_counts(&self, s: &AppState) -> PrStatusCounts {
        let mut counts = PrStatusCounts::default();
        for (pr, lane, in_period) in self.deduplicated_prs(s) {
            counts.record(lane, pr, in_period);
        }
        counts
    }

    /// Buckets yesterday's thread activity into 24 workday hours (index 0 = 5 AM .. index 23 = 4 AM).
    pub fn hourly_thread_counts(&self, s: &AppState) -> [u32; 24] {
        let mut counts = [0u32; 24];
        let mut seen = HashSet::new();
        for t in s.all_threads_iter() {
            if !t.is_listed() || s.draft_threads.contains(&t.id) || !seen.insert(&t.id) {
                continue;
            }
            let last = activity_times(t)
                .filter_map(|at| self.in_period(at))
                .chain(self.week_activity.get(&t.id).copied())
                .max();
            if let Some(at) = last {
                let local = self.now.time_zone().to_datetime(at);
                let slot = ((local.hour() - MORNING).rem_euclid(24)) as usize;
                counts[slot] = counts[slot].saturating_add(1);
            }
        }
        counts
    }
}

fn is_overnight_return(start: Timestamp, now: &Zoned) -> bool {
    let local = now.time_zone().to_datetime(start);
    now.hour() >= MORNING
        && now.timestamp().as_second() - start.as_second() >= MIN_REST_SECONDS
        && workday(local.date(), local.hour()) < now.date()
}

pub struct WakeNotice {
    pub weekly: bool,
    pub threads: usize,
    now: Zoned,
}

#[derive(Default)]
pub struct Recaps {
    away_since: Option<Timestamp>,
    unfocused_since: Option<Timestamp>,
    /// Last observed user activity in this process so an overnight break while the window stayed
    /// focused (no `WillSleep` or focus loss) still offers the morning update on return.
    last_interaction_at: Option<Timestamp>,
    /// Preserved across offline wakes, unfocused wakes, and reconnects so a morning return is
    /// offered once the environment is live and the window is focused instead of getting dropped.
    pending_wake: Option<Zoned>,
    /// Tracks which environment already checked a cold-launch morning return in this process.
    launch_checked_env: Option<String>,
    pub notice: Option<WakeNotice>,
    pub report: Option<RecapReport>,
    usage_cache: HashMap<(Date, Date, String), UsageSummary>,
    usage_cache_order: VecDeque<(Date, Date, String)>,
}

impl Recaps {
    pub(super) fn clear_usage_cache(&mut self) {
        self.usage_cache.clear();
        self.usage_cache_order.clear();
    }

    pub fn poll_share(&mut self) -> bool {
        let Some(share) = self.report.as_mut().and_then(|r| r.share.as_mut()) else {
            return false;
        };
        let SharePreview::Rendering(job) = share else {
            return false;
        };
        let Some(result) = job.take() else {
            return false;
        };
        *share = match result {
            Ok(Some(image)) => SharePreview::Ready(image),
            _ => SharePreview::Failed,
        };
        true
    }

    // Only a long break that crosses the local morning boundary starts a day.
    // Automatic wakes can be followed by more sleep events before the user returns.
    fn morning_return(&mut self, event: PowerEvent, now: &Zoned) -> bool {
        match event {
            PowerEvent::WillSleep | PowerEvent::ScreenLocked | PowerEvent::SessionInactive => {
                self.away_since.get_or_insert(now.timestamp());
                false
            }
            PowerEvent::DidWake { user: true }
            | PowerEvent::ScreenUnlocked
            | PowerEvent::SessionActive => {
                let Some(start) = self.away_since.take() else {
                    return false;
                };
                is_overnight_return(start, now)
            }
            _ => false,
        }
    }

    pub(super) fn finish_usage(&mut self, id: Uuid, summary: Option<UsageSummary>) {
        let Some(report) = &mut self.report else {
            return;
        };
        if !matches!(report.usage, RecapUsage::Loading(pending) if pending == id) {
            return;
        }
        let bounds = report.bounds();
        let cache_key = report.cache_key();
        report.usage = match summary {
            Some(summary) if bounds.matches(&summary) => {
                const MAX_RECAP_USAGE_CACHE: usize = 16;
                self.usage_cache_order.retain(|k| k != &cache_key);
                self.usage_cache_order.push_back(cache_key.clone());
                self.usage_cache.insert(cache_key, summary.clone());
                while self.usage_cache.len() > MAX_RECAP_USAGE_CACHE {
                    let Some(oldest) = self.usage_cache_order.pop_front() else {
                        break;
                    };
                    self.usage_cache.remove(&oldest);
                }
                RecapUsage::Ready(Box::new(summary))
            }
            _ => RecapUsage::Unavailable,
        };
    }
}

impl AppState {
    pub(super) fn may_overwrite_last_active(&self, now: &Zoned) -> bool {
        if self.recaps.launch_checked_env.is_some() {
            return true;
        }
        !self.persisted.last_active_epoch_secs.is_some_and(|secs| {
            Timestamp::from_second(secs).is_ok_and(|prev| is_overnight_return(prev, now))
        })
    }

    fn persist_last_active_secs(&mut self, now: &Zoned, force: bool) {
        if !self.may_overwrite_last_active(now) {
            return;
        }
        let now_secs = now.timestamp().as_second();
        let should_save = force
            || self
                .persisted
                .last_active_epoch_secs
                .is_none_or(|prev| now_secs.saturating_sub(prev) >= 300);
        self.persisted.last_active_epoch_secs = Some(now_secs);
        if should_save {
            self.save_persisted();
        }
    }

    pub(super) fn recap_power_at(&mut self, event: PowerEvent, now: Zoned) {
        if matches!(
            event,
            PowerEvent::WillSleep | PowerEvent::ScreenLocked | PowerEvent::SessionInactive
        ) && self.recaps.away_since.is_none()
        {
            self.persist_last_active_secs(&now, true);
        }
        if !self.recaps.morning_return(event, &now) || !self.persisted.show_wake_recaps {
            return;
        }
        self.recaps.pending_wake = Some(now);
        self.try_deliver_pending_wake_recap();
    }

    pub(super) fn recap_focus_at(&mut self, focused: bool, now: Zoned) {
        if !focused {
            self.recaps.unfocused_since.get_or_insert(now.timestamp());
            if self.recaps.away_since.is_none() {
                self.persist_last_active_secs(&now, true);
            }
            return;
        }
        let unfocused = self.recaps.unfocused_since.take();
        let away = self.recaps.away_since.take();
        if let Some(start) = away.or(unfocused)
            && is_overnight_return(start, &now)
            && self.persisted.show_wake_recaps
        {
            self.recaps.pending_wake = Some(now.clone());
        }
        self.try_deliver_pending_wake_recap();
        self.recaps.last_interaction_at = Some(now.timestamp());
    }

    /// Detects an overnight break when the window stayed focused with no OS sleep or unfocus
    /// events, and periodically refreshes the persisted active timestamp for crash/kill recovery.
    pub(super) fn recap_activity_at(&mut self, now: Zoned) {
        if let Some(prev) = self.recaps.last_interaction_at
            && is_overnight_return(prev, &now)
            && self.persisted.show_wake_recaps
            && self.recaps.notice.is_none()
            && self.recaps.pending_wake.is_none()
        {
            self.recaps.pending_wake = Some(now.clone());
            self.try_deliver_pending_wake_recap();
        }
        self.recaps.last_interaction_at = Some(now.timestamp());
        if self.connection.is_live() && !self.environment.environment_id.is_empty() {
            self.persist_last_active_secs(&now, false);
        }
    }

    pub(super) fn try_deliver_pending_wake_recap(&mut self) {
        if !self.persisted.show_wake_recaps {
            self.recaps.pending_wake = None;
            return;
        }
        // Hold delivery while disconnected or unfocused so a background wake never silently burns
        // today's daily update before the user even looks at r3.
        if !self.window_focused
            || !self.connection.is_live()
            || !self.can("orchestration:read")
            || self.environment.environment_id.is_empty()
        {
            return;
        }
        let Some(now) = self.recaps.pending_wake.take() else {
            return;
        };
        self.offer_wake_notice(now);
    }

    fn offer_wake_notice(&mut self, now: Zoned) {
        let today = now.date();
        let id = &self.environment.environment_id;
        let previous = self
            .persisted
            .recap_wake_days
            .get(id)
            .and_then(|s| s.parse::<Date>().ok());
        if previous.is_some_and(|day| day >= today) {
            return;
        }
        let yesterday = RecapReport::new(RecapKind::Daily, now.clone());
        let now_secs = now.timestamp().as_second();
        self.recaps.notice = Some(WakeNotice {
            weekly: previous.is_none_or(|day| day < monday(today)),
            threads: yesterday.activity(self).len(),
            now,
        });
        self.persisted
            .recap_wake_days
            .insert(id.clone(), today.to_string());
        self.persisted.last_active_epoch_secs = Some(now_secs);
        self.save_persisted();
    }

    pub(super) fn on_recap_shell_loaded(&mut self, now: Zoned) {
        if self.connection.is_live() && !self.environment.environment_id.is_empty() {
            let env_id = self.environment.environment_id.clone();
            if self.recaps.launch_checked_env.as_deref() != Some(env_id.as_str()) {
                self.recaps.launch_checked_env = Some(env_id.clone());
                if self.persisted.show_wake_recaps
                    && self.recaps.notice.is_none()
                    && self.recaps.pending_wake.is_none()
                {
                    let morning_launch = if let Some(last_secs) = self.persisted.last_active_epoch_secs {
                        Timestamp::from_second(last_secs)
                            .is_ok_and(|start| is_overnight_return(start, &now))
                    } else {
                        // If the previous process was killed before saving `last_active_epoch_secs`,
                        // still offer today's update once when we know an earlier day was offered.
                        now.hour() >= MORNING
                            && self
                                .persisted
                                .recap_wake_days
                                .get(&env_id)
                                .and_then(|s| s.parse::<Date>().ok())
                                .is_some_and(|day| day < now.date())
                    };
                    if morning_launch {
                        self.recaps.pending_wake = Some(now.clone());
                    }
                }
            }
        }
        self.try_deliver_pending_wake_recap();
        if let Some(notice_now) = self.recaps.notice.as_ref().map(|n| n.now.clone()) {
            let report = RecapReport::new(RecapKind::Daily, notice_now);
            let threads = report.activity(self).len();
            if let Some(notice) = &mut self.recaps.notice {
                notice.threads = threads;
            }
        }
        self.recaps.last_interaction_at = Some(now.timestamp());
        if self.connection.is_live() && !self.environment.environment_id.is_empty() {
            self.persist_last_active_secs(&now, false);
        }
    }

    pub fn toggle_wake_recaps(&mut self) {
        self.persisted.show_wake_recaps = !self.persisted.show_wake_recaps;
        self.recaps.notice = None;
        self.recaps.pending_wake = None;
        self.save_persisted();
    }

    /// Resets environment-scoped recap state on environment switch or disconnect while keeping
    /// machine-level sleep/wake return tracking intact so an overnight wake before connect is not
    /// lost.
    pub(super) fn reset_recaps(&mut self) {
        self.recaps.notice = None;
        self.recaps.report = None;
        self.recaps.usage_cache.clear();
        self.recaps.usage_cache_order.clear();
        self.recaps.launch_checked_env = None;
        self.usage_activity.take();
        self.usage_cache.clear();
        if matches!(self.active_modal, ActiveModal::Recap(_)) {
            self.active_modal = ActiveModal::None;
        }
    }

    /// Preserves an active wake banner, sleep timer, and pending morning return when reconnecting
    /// to the same environment (e.g. post-wake `WakeProbe` or T3 Connect token renewal).
    pub(super) fn reset_recaps_on_reconnect(&mut self) {
        self.recaps.clear_usage_cache();
        self.usage_activity.take();
        self.usage_cache.clear();
        if let Some(report) = &mut self.recaps.report
            && matches!(report.usage, RecapUsage::Loading(_))
        {
            report.usage = RecapUsage::Unavailable;
        }
    }

    pub(super) fn load_recap(&mut self, kind: RecapKind, now: Zoned) {
        self.recaps.notice = None;
        if kind == RecapKind::Daily
            && now.hour() >= MORNING
            && self.connection.is_live()
            && !self.environment.environment_id.is_empty()
        {
            let env_id = self.environment.environment_id.clone();
            let today = now.date().to_string();
            if self.persisted.recap_wake_days.get(&env_id).map(String::as_str) != Some(today.as_str()) {
                self.persisted.recap_wake_days.insert(env_id, today);
                self.save_persisted();
            }
        }
        let mut report = RecapReport::new(kind, now);
        match kind {
            RecapKind::Daily => report.measure_day(self),
            RecapKind::Weekly => report.measure_week(self),
        }
        if let Some(cached) = self.recaps.usage_cache.get(&report.cache_key()).cloned() {
            report.usage = RecapUsage::Ready(Box::new(cached));
        }
        self.recaps.report = Some(report);
        self.recap_socket_changed(matches!(
            self.connection,
            ConnectionState::Connected { ws_live: true, .. }
        ));
    }

    pub(super) fn recap_socket_changed(&mut self, live: bool) {
        let ActiveModal::Recap(kind) = self.active_modal else {
            return;
        };
        if self.recaps.report.is_none() {
            return;
        }
        let can_read = self.can("diagnostics:read");
        if !live {
            if let Some(report) = &mut self.recaps.report
                && !matches!(report.usage, RecapUsage::Ready(_))
            {
                report.usage = RecapUsage::Offline;
            }
            return;
        }
        let await_refresh = match kind {
            RecapKind::Daily => {
                self.send_live(ClientCommand::SubscribeScheduledTasks);
                self.refresh_prs_and_issues_if_stale();
                false
            }
            RecapKind::Weekly => true,
        };
        let Some(bridge) = &self.bridge else { return };
        let Some(report) = &mut self.recaps.report else {
            return;
        };
        if can_read && !matches!(report.usage, RecapUsage::Ready(_) | RecapUsage::Loading(_)) {
            let id = Uuid::new_v4();
            report.usage = if bridge.try_send(ClientCommand::LoadUsageSummary {
                bounds: Box::new(report.bounds()),
                await_refresh,
                recap_id: Some(id),
            }) {
                RecapUsage::Loading(id)
            } else {
                RecapUsage::Unavailable
            };
        }
    }
}

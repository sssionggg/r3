#![forbid(unsafe_code)]

use std::collections::HashMap;

use jiff::Timestamp;
use rune::{Color, Cursor, El, Shape, TextStyle, Tx, canvas_with, col, el, icon, row, text};
use rune_kit::{Divider, Kit};

use super::super::{format_duration, format_ratio, format_tokens, format_usd};
use super::RecapThreadSummary;
use crate::app::{
    AppState, PaletteAction, PrStatusCounts, RecapActivity, RecapReport, RecapUsage, WorkspaceTab,
};
use crate::protocol::{
    PullRequestEntry, ScheduledTaskSummary, ThreadShell, collapse_single_line, single_line_title,
};
use crate::ui::prs_issues_view::PrLane;
use crate::ui::sidebar::project_monogram_badge;
use crate::ui::theme::{
    ICON_CHEVRON_RIGHT, ICON_PR, count_label, diff_stat, group_digits, h_rule, loading_spinner,
    merged_color, status_dot, thread_attention, v_rule,
};

fn open_threads(s: &AppState) -> impl Iterator<Item = &ThreadShell> {
    s.threads.iter().filter(|t| {
        t.is_listed()
            && !t.is_settled()
            && !t.is_archived()
            && !t.is_snoozed()
            && !s.draft_threads.contains(&t.id)
    })
}

/// How many threads and pull requests need the user, then how many finished threads are unread.
pub(super) fn waiting(s: &AppState) -> (usize, usize) {
    let threads = open_threads(s).filter(|t| t.needs_attention()).count();
    let ready = open_threads(s)
        .filter(|t| !t.needs_attention() && s.has_unseen_completion(t))
        .count();
    (threads + s.prs_waiting_on_user(), ready)
}

fn micro_heading(label: &'static str, size: f32, k: &Kit) -> El {
    text(label)
        .font(TextStyle::new(size, 600.0).mono().tracking(0.6))
        .color(k.c.text_faint)
        .nowrap()
}

fn item(
    key: String,
    title: &str,
    note: String,
    color: Color,
    action: PaletteAction,
    k: &Kit,
) -> El {
    let title = single_line_title(title);
    let note = single_line_title(&note);
    row()
        .key(key)
        .w_full()
        .gap(9.0)
        .px(8.0)
        .py(6.5)
        .center_y()
        .role("button")
        .label(format!("{title} · {note}"))
        .focusable(true)
        .focus_ring(1.0, 0.0, k.c.border_focus)
        .radius(8.0)
        .hover_fill(k.c.layer_02)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.run_palette_action(action.clone());
            s.apply_pending_layout_effects(tx);
        })
        .child(status_dot(color))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.5)
                .child(
                    text(title)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .truncate(),
                )
                .child(
                    text(note)
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_muted)
                        .max_lines(2),
                ),
        )
        .child(icon(&ICON_CHEVRON_RIGHT, 12.0).color(k.c.icon_muted))
}

fn daily_usage_totals(s: &AppState, report: &RecapReport) -> Option<(u64, f64, bool, Option<u64>)> {
    let day = report.first.to_string();
    let summary = match &report.usage {
        RecapUsage::Ready(summary) => Some(summary.as_ref()),
        _ if !s.usage_summary.buckets.is_empty()
            && !s.usage_summary.since_day.is_empty()
            && day >= s.usage_summary.since_day
            && day <= s.usage_summary.until_day =>
        {
            Some(s.usage_summary.as_ref())
        }
        _ => None,
    }?;
    let mut total_tokens = 0u64;
    let mut cached_tokens = 0u64;
    let mut input_tokens = 0u64;
    let mut cost_usd = 0.0f64;
    let mut priced_any = false;
    for b in &summary.buckets {
        if b.day == day {
            total_tokens = total_tokens.saturating_add(b.totals.total_tokens());
            cached_tokens = cached_tokens.saturating_add(b.totals.cached_input_tokens);
            input_tokens = input_tokens
                .saturating_add(b.totals.uncached_input_tokens)
                .saturating_add(b.totals.cached_input_tokens);
            if b.cost_usd > 0.0 || b.unpriced_records < b.records {
                cost_usd += b.cost_usd;
                priced_any = true;
            }
        }
    }
    if total_tokens == 0 {
        return None;
    }
    let cache_pct = (input_tokens > 0 && cached_tokens > 0)
        .then(|| ((cached_tokens as f64 / input_tokens as f64) * 100.0).round() as u64);
    Some((total_tokens, cost_usd, priced_any, cache_pct))
}

enum StatBar {
    Progress(f32, Color),
    Segments(Vec<(f32, Color)>),
}

fn daily_stat_card(
    key: &'static str,
    title: &'static str,
    value_row: El,
    sub: El,
    bar: Option<StatBar>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut card = col()
        .key(key)
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(4.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(micro_heading(title, 10.0, k))
        .child(value_row)
        .child(sub);
    match bar {
        Some(StatBar::Progress(fraction, color)) => {
            let pct = fraction.clamp(0.0, 1.0);
            card = card.child(
                canvas_with(move |[w, h], _| {
                    let mut shape = Shape::new().rounded_rect(
                        [0.0, 0.0, w, h],
                        h * 0.5,
                        color.alpha(0.16),
                    );
                    if pct > 0.0 {
                        shape =
                            shape.rounded_rect([0.0, 0.0, (w * pct).max(h), h], h * 0.5, color);
                    }
                    shape
                })
                .w_full()
                .h(3.0),
            );
        }
        Some(StatBar::Segments(segs)) if !segs.is_empty() => {
            let track = c.border_base.alpha(0.45);
            card = card.child(
                canvas_with(move |[w, h], _| {
                    let total: f32 = segs.iter().map(|(v, _)| v.max(0.0)).sum();
                    if total <= 0.0 {
                        return Shape::new().rounded_rect([0.0, 0.0, w, h], h * 0.5, track);
                    }
                    let active: Vec<(f32, Color)> =
                        segs.iter().copied().filter(|(v, _)| *v > 0.0).collect();
                    let gap = if active.len() > 1 { 2.0 } else { 0.0 };
                    let avail = (w - gap * (active.len().saturating_sub(1) as f32)).max(1.0);
                    let mut x = 0.0f32;
                    let mut shape = Shape::new();
                    for (idx, (v, col)) in active.iter().enumerate() {
                        let sw = if idx + 1 == active.len() {
                            (w - x).max(h)
                        } else {
                            (avail * (*v / total)).max(h)
                        };
                        shape = shape.rounded_rect(
                            [x, 0.0, sw.min((w - x).max(0.0)), h],
                            h * 0.5,
                            *col,
                        );
                        x += sw + gap;
                    }
                    shape
                })
                .w_full()
                .h(3.0),
            );
        }
        _ => {}
    }
    card
}

fn hour_label(slot: usize) -> String {
    let h24 = (slot + 5) % 24;
    match h24 {
        0 => "12 AM".to_owned(),
        12 => "12 PM".to_owned(),
        1..=11 => format!("{h24} AM"),
        _ => format!("{} PM", h24 - 12),
    }
}

fn daily_hero(
    s: &AppState,
    report: &RecapReport,
    rows: &[RecapActivity<'_>],
    pr_counts: PrStatusCounts,
    project_hub_count: usize,
    k: &Kit,
) -> El {
    let c = &k.c;
    let summary = RecapThreadSummary::from_rows(s, rows);
    let total_threads = summary.total;
    let settled = summary.settled;
    let started = summary.started;
    let project_count = summary.projects.len();
    let settle_pct = if total_threads > 0 {
        ((settled as f64 / total_threads as f64) * 100.0).round() as usize
    } else {
        0
    };

    let hero_num = |val: String, color: Color| {
        text(val)
            .font(TextStyle::new(21.0, 700.0).mono().lh(25.0))
            .font_features([(*b"tnum", 1)])
            .color(color)
            .nowrap()
    };
    let sub_text = |s: String| {
        text(s)
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate()
            .min_w(0.0)
    };

    let orange = Color::srgb(0xff6234);

    // 1. Threads & settle progress
    let threads_sub = if total_threads == 0 {
        "Quiet day".to_owned()
    } else if settled > 0 {
        format!("{settled} settled · {settle_pct}%")
    } else {
        format!("{started} started · {}", count_label(project_count, "project", "projects"))
    };
    let threads_card = daily_stat_card(
        "daily-stat-threads",
        "THREADS",
        row()
            .gap(6.0)
            .center_y()
            .child(hero_num(group_digits(total_threads as u64), c.text_strong)),
        sub_text(threads_sub),
        (total_threads > 0)
            .then_some(StatBar::Progress(settled as f32 / total_threads as f32, c.success.fg)),
        k,
    );

    // 2. Agent compute + leverage multiplier (or worktrees/projects fallback)
    let work = report.work;
    let agent_card = if work.agent_ms > 0 {
        let mut val_row = row()
            .gap(6.0)
            .center_y()
            .child(hero_num(format_duration(work.agent_ms), c.text_strong));
        if let Some(r) = work.ratio() {
            val_row = val_row.child(
                row()
                    .key("daily-leverage-pill")
                    .px(5.5)
                    .py(1.5)
                    .radius(999.0)
                    .fill(orange.alpha(0.16))
                    .border(1.0, orange.alpha(0.35))
                    .child(
                        text(format_ratio(r))
                            .font(TextStyle::new(11.0, 700.0).mono())
                            .color(orange)
                            .nowrap(),
                    ),
            );
        }
        let sub = if work.human_ms > 0 && work.prompts > 0 {
            format!(
                "{} human · {} prompts",
                format_duration(work.human_ms),
                work.prompts
            )
        } else if work.human_ms > 0 {
            format!("{} human time (est.)", format_duration(work.human_ms))
        } else if work.prompts > 0 {
            format!("{} prompts sent", group_digits(work.prompts as u64))
        } else {
            "Agent compute time".to_owned()
        };
        daily_stat_card(
            "daily-stat-agent",
            "AGENT TIME",
            val_row,
            sub_text(sub),
            None,
            k,
        )
    } else {
        let wt_count = summary.worktrees;
        let (title, val, sub) = if wt_count > 0 {
            (
                "WORKTREES",
                group_digits(wt_count as u64),
                format!("{} · {started} started", count_label(project_count, "project", "projects")),
            )
        } else {
            (
                "PROJECTS",
                group_digits(project_count as u64),
                format!("{started} started · {settled} settled"),
            )
        };
        daily_stat_card(
            "daily-stat-agent",
            title,
            row().child(hero_num(val, c.text_strong)),
            sub_text(sub),
            None,
            k,
        )
    };

    // 3. Tokens + cost / cache efficiency
    let tokens_card = if let Some((toks, cost_usd, priced_any, cache_pct)) =
        daily_usage_totals(s, report)
    {
        let mut bits = Vec::new();
        if priced_any && cost_usd > 0.0 {
            bits.push(format_usd(cost_usd));
        }
        if let Some(pct) = cache_pct {
            bits.push(format!("{pct}% cached"));
        }
        let sub = if bits.is_empty() {
            "Processed yesterday".to_owned()
        } else {
            bits.join(" · ")
        };
        daily_stat_card(
            "daily-stat-tokens",
            "TOKENS",
            row().child(hero_num(format_tokens(toks), c.text_strong)),
            sub_text(sub),
            None,
            k,
        )
    } else if matches!(report.usage, RecapUsage::Loading(_)) {
        daily_stat_card(
            "daily-stat-tokens",
            "TOKENS",
            row()
                .h(25.0)
                .gap(6.0)
                .center_y()
                .child(loading_spinner(13.0, c.text_muted))
                .child(text("Reading…").font(k.ty.ui_medium).color(c.text_muted)),
            sub_text("Fetching usage totals".to_owned()),
            None,
            k,
        )
    } else {
        daily_stat_card(
            "daily-stat-tokens",
            "TOKENS",
            row().child(hero_num("—".to_owned(), c.text_muted)),
            sub_text(match report.usage {
                RecapUsage::Offline => "Offline".to_owned(),
                _ => "No usage recorded".to_owned(),
            }),
            None,
            k,
        )
    };

    // 4. Pull request status overview (open + merged/closed yesterday), or worktrees / queue fallback
    let open_prs = pr_counts.open();
    let shipped_card = if pr_counts.has_any() {
        let (val_text, val_color) = if open_prs > 0 {
            (format!("{} open", group_digits(open_prs as u64)), c.info.fg)
        } else if pr_counts.merged_yesterday > 0 {
            (
                format!("{} merged", group_digits(pr_counts.merged_yesterday as u64)),
                merged_color(k),
            )
        } else {
            (
                format!("{} closed", group_digits(pr_counts.closed_yesterday as u64)),
                c.text_muted,
            )
        };
        let sub_el = if open_prs > 0 {
            sub_text(format!(
                "{} merged · {} closed",
                pr_counts.merged_yesterday, pr_counts.closed_yesterday
            ))
        } else if pr_counts.merged_yesterday > 0
            && pr_counts.closed_yesterday == 0
            && pr_counts.merged_additions + pr_counts.merged_deletions > 0
        {
            row()
                .gap(6.0)
                .center_y()
                .child(diff_stat(
                    pr_counts.merged_additions,
                    pr_counts.merged_deletions,
                    k,
                ))
                .child(sub_text("yesterday".to_owned()))
        } else {
            sub_text(format!(
                "{} merged · {} closed",
                pr_counts.merged_yesterday, pr_counts.closed_yesterday
            ))
        };
        let bar = if open_prs > 0 {
            Some(StatBar::Segments(vec![
                (pr_counts.fix as f32, c.danger.fg),
                (pr_counts.review as f32, c.warning.fg),
                (pr_counts.ready as f32, c.success.fg),
                (
                    (pr_counts.waiting + pr_counts.draft) as f32,
                    c.text_faint.alpha(0.55),
                ),
            ]))
        } else {
            Some(StatBar::Segments(vec![
                (pr_counts.merged_yesterday as f32, merged_color(k)),
                (pr_counts.closed_yesterday as f32, c.text_faint.alpha(0.55)),
            ]))
        };
        daily_stat_card(
            "daily-stat-shipped",
            "PULL REQUESTS",
            row().child(hero_num(val_text, val_color)),
            sub_el,
            bar,
            k,
        )
    } else if work.agent_ms > 0 && summary.worktrees > 0 {
        daily_stat_card(
            "daily-stat-shipped",
            "WORKTREES",
            row().child(hero_num(group_digits(summary.worktrees as u64), c.text_strong)),
            sub_text(format!("Across {}", count_label(project_count, "project", "projects"))),
            None,
            k,
        )
    } else {
        let prs_waiting = s.prs_waiting_on_user();
        let ready = s
            .threads
            .iter()
            .filter(|t| {
                t.is_listed()
                    && !t.is_settled()
                    && !t.is_archived()
                    && s.has_unseen_completion(t)
            })
            .count();
        daily_stat_card(
            "daily-stat-shipped",
            "UP NEXT",
            row().child(hero_num(
                group_digits((prs_waiting + ready) as u64),
                if prs_waiting + ready > 0 {
                    c.text_accent
                } else {
                    c.text_strong
                },
            )),
            sub_text(format!("{} · {ready} ready", count_label(prs_waiting, "PR", "PRs"))),
            None,
            k,
        )
    };

    let mut hero = col().key("daily-hero").w_full().gap(10.0).child(
        row()
            .w_full()
            .gap(10.0)
            .child(threads_card)
            .child(agent_card)
            .child(tokens_card)
            .child(shipped_card),
    );

    // 24-hour rhythm sparkbar (5 AM -> 5 AM).
    let agent_hours: Vec<u64> = if report.hourly_work.len() == 24 {
        report
            .hourly_work
            .iter()
            .map(|p| p.stats.agent_ms.max(0) as u64)
            .collect()
    } else {
        Vec::new()
    };
    let use_agent_hours = agent_hours.iter().any(|&v| v > 0);
    let thread_hours = report.hourly_thread_counts(s);
    let values: [u64; 24] = if use_agent_hours {
        let mut arr = [0u64; 24];
        for (i, v) in agent_hours.into_iter().take(24).enumerate() {
            arr[i] = v;
        }
        arr
    } else {
        let mut arr = [0u64; 24];
        for (i, v) in thread_hours.into_iter().enumerate() {
            arr[i] = v as u64;
        }
        arr
    };
    let peak_val = values.iter().copied().max().unwrap_or(0);
    if peak_val > 0 || project_count > 0 {
        let peak_slot = values
            .iter()
            .enumerate()
            .max_by_key(|&(_, v)| v)
            .map(|(i, _)| i)
            .unwrap_or(0);
        let peak_note = if peak_val == 0 {
            "No hourly spikes".to_owned()
        } else if use_agent_hours {
            format!(
                "Peak {} · {}",
                hour_label(peak_slot),
                format_duration(peak_val as i64)
            )
        } else {
            format!(
                "Peak {} · {}",
                hour_label(peak_slot),
                count_label(peak_val as usize, "thread", "threads")
            )
        };
        let mut extras = Vec::new();
        extras.push(peak_note);
        if let Some(m) = work.mobile.filter(|&n| n > 0) {
            extras.push(format!("{m} from mobile"));
        }
        if work.words > 0 {
            extras.push(format!("{} words", group_digits(work.words as u64)));
        }

        let idle_bar = c.border_base.alpha(0.65);
        let active_bar = if use_agent_hours {
            orange.alpha(0.55)
        } else {
            c.text_accent.alpha(0.55)
        };
        let peak_bar = if use_agent_hours {
            orange
        } else {
            c.text_accent
        };
        let spark = canvas_with(move |[w, h], _| {
            let mut shape = Shape::new();
            let slot_w = w / 24.0;
            let bar_w = (slot_w - 3.0).clamp(3.0, 14.0);
            let pad = (slot_w - bar_w) * 0.5;
            for (i, &v) in values.iter().enumerate() {
                let x = i as f32 * slot_w + pad;
                if v == 0 || peak_val == 0 {
                    shape = shape.rounded_rect([x, h - 2.0, bar_w, 2.0], 1.0, idle_bar);
                } else {
                    let bh = ((v as f32 / peak_val as f32) * h).max(4.0);
                    let color = if i == peak_slot { peak_bar } else { active_bar };
                    shape = shape.rounded_rect([x, h - bh, bar_w, bh], 2.0, color);
                }
            }
            shape
        })
        .w_full()
        .h(22.0);

        let right_note = if project_hub_count > 0 {
            Some(
                text(format!(
                    "{} active",
                    count_label(project_hub_count, "project", "projects")
                ))
                .font(k.ty.small)
                .color(c.text_faint)
                .nowrap(),
            )
        } else {
            None
        };

        let rhythm = col()
            .key("daily-rhythm")
            .w_full()
            .px(12.0)
            .py(9.0)
            .gap(6.0)
            .radius(10.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(micro_heading("DAY RHYTHM", 10.0, k))
                    .child(
                        text(extras.join("  ·  "))
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .truncate()
                            .min_w(0.0)
                            .shrink(),
                    )
                    .child(el().grow(1.0))
                    .children(right_note),
            )
            .child(spark)
            .child(
                row().w_full().justify_between().children(
                    ["5a", "11a", "5p", "11p", "4a"].map(|tick| {
                        text(tick)
                            .font(TextStyle::new(9.5, 500.0).mono())
                            .color(c.text_faint)
                    }),
                ),
            );
        hero = hero.child(rhythm);
    }

    hero
}

const OTHER_REPOS_KEY: &str = "__other_repos__";
const NO_PROJECT_KEY: &str = "__no_project__";

fn resolve_thread_project(s: &AppState, project_id: &str) -> (String, Option<String>, String) {
    let pid = project_id.trim();
    if !pid.is_empty()
        && let Some(p) = s.project_for(pid)
    {
        if s.is_project_scratch(p) {
            return (NO_PROJECT_KEY.to_owned(), None, "No project".to_owned());
        }
        return (p.id.clone(), Some(p.id.clone()), single_line_title(&p.title));
    }
    (NO_PROJECT_KEY.to_owned(), None, "No project".to_owned())
}

fn resolve_pr_project(s: &AppState, pr: &PullRequestEntry) -> (String, Option<String>, String, bool) {
    let (key, label, is_workspace_project) = s.resolved_pr_project_in_env("", pr);
    if is_workspace_project {
        (key.clone(), Some(key), label, false)
    } else {
        (
            OTHER_REPOS_KEY.to_owned(),
            None,
            "Other repositories".to_owned(),
            true,
        )
    }
}

struct ProjectHub<'a> {
    key: String,
    pr_filter_key: Option<String>,
    title: String,
    is_other_repos: bool,
    yesterday: Vec<RecapActivity<'a>>,
    settled: usize,
    pr_counts: PrStatusCounts,
    attention_threads: Vec<(&'a ThreadShell, &'static str, Color)>,
    action_prs: Vec<(&'a PullRequestEntry, PrLane)>,
    scheduled_tasks: Vec<(jiff::civil::DateTime, &'a ScheduledTaskSummary)>,
    active_threads: Vec<(&'a ThreadShell, &'static str, Color)>,
}

fn ensure_hub<'a, 'b>(
    hubs: &'b mut HashMap<String, ProjectHub<'a>>,
    key: String,
    pr_filter_key: Option<String>,
    title: String,
    is_other_repos: bool,
) -> &'b mut ProjectHub<'a> {
    hubs.entry(key.clone()).or_insert_with(|| ProjectHub {
        key,
        pr_filter_key,
        title,
        is_other_repos,
        yesterday: Vec::new(),
        settled: 0,
        pr_counts: PrStatusCounts::default(),
        attention_threads: Vec::new(),
        action_prs: Vec::new(),
        scheduled_tasks: Vec::new(),
        active_threads: Vec::new(),
    })
}

fn hub_for_project<'a, 'b>(
    s: &AppState,
    hubs: &'b mut HashMap<String, ProjectHub<'a>>,
    project_id: &str,
) -> &'b mut ProjectHub<'a> {
    let (key, fkey, title) = resolve_thread_project(s, project_id);
    ensure_hub(hubs, key, fkey, title, false)
}

impl ProjectHub<'_> {
    fn ahead_count(&self) -> usize {
        self.attention_threads.len()
            + self.action_prs.len()
            + self.scheduled_tasks.len()
            + self.active_threads.len()
    }

    fn activity_weight(&self) -> usize {
        self.yesterday.len()
            + self.ahead_count()
            + self.pr_counts.open()
            + self.pr_counts.merged_yesterday
            + self.pr_counts.closed_yesterday
    }
}

fn pr_mini_pill(dot_color: Color, n: usize, label: &'static str, k: &Kit) -> El {
    let c = &k.c;
    row()
        .px(6.5)
        .py(2.0)
        .gap(4.5)
        .center_y()
        .radius(999.0)
        .fill(c.bg_deep)
        .border(1.0, c.border_weak)
        .child(status_dot(dot_color))
        .child(
            text(format!("{n} {label}"))
                .font(TextStyle::new(10.5, 500.0).mono())
                .font_features([(*b"tnum", 1)])
                .color(c.text_base)
                .nowrap(),
        )
}

fn open_pr_queue_for_project(s: &mut AppState, filter_key: Option<String>) {
    s.clear_all_pr_filters();
    if let Some(fkey) = filter_key {
        s.toggle_pr_filter_project(fkey);
    }
    s.set_pr_issues_subtab(0);
    s.run_palette_action(PaletteAction::SwitchTab(WorkspaceTab::PullRequests));
}

fn pr_lane_entries(
    counts: PrStatusCounts,
    include_closed: bool,
    k: &Kit,
) -> impl Iterator<Item = (usize, &'static str, Color)> {
    let c = &k.c;
    let all = [
        (counts.fix, "fix", c.danger.fg),
        (counts.review, "review", c.warning.fg),
        (counts.ready, "ready", c.success.fg),
        (counts.waiting, "wait", c.text_muted),
        (counts.draft, "draft", c.text_faint),
        (counts.merged_yesterday, "merged", merged_color(k)),
        (counts.closed_yesterday, "closed", c.text_faint),
    ];
    let limit = if include_closed { all.len() } else { 5 };
    all.into_iter().take(limit).filter(|(n, _, _)| *n > 0)
}

fn pr_status_pills_strip(
    key: String,
    counts: PrStatusCounts,
    filter_key: Option<String>,
    k: &Kit,
) -> Option<El> {
    let pills: Vec<El> = pr_lane_entries(counts, true, k)
        .map(|(n, label, color)| pr_mini_pill(color, n, label, k))
        .collect();
    if pills.is_empty() {
        return None;
    }
    Some(
        row()
            .key(key)
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .radius(999.0)
            .role("button")
            .label("Open pull requests for this project")
            .focusable(true)
            .focus_ring(1.0, 0.0, k.c.border_focus)
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut AppState| open_pr_queue_for_project(s, filter_key.clone()))
            .children(pills),
    )
}

fn project_hub_card(hub: &ProjectHub<'_>, k: &Kit) -> El {
    let c = &k.c;
    let thread_stat = if hub.yesterday.is_empty() {
        "0 threads yesterday".to_owned()
    } else if hub.settled > 0 {
        format!(
            "{} · {} settled",
            count_label(hub.yesterday.len(), "thread", "threads"),
            hub.settled
        )
    } else {
        count_label(hub.yesterday.len(), "thread", "threads")
    };

    let pr_pills = pr_status_pills_strip(
        format!("recap-project-prs/{}", hub.key),
        hub.pr_counts,
        hub.pr_filter_key.clone(),
        k,
    );

    let mut header_left = row()
        .gap(7.0)
        .center_y()
        .min_w(0.0)
        .shrink()
        .child(if hub.is_other_repos {
            icon(&ICON_PR, 14.0).color(c.icon_muted).shrink_by(0.0)
        } else {
            project_monogram_badge(&hub.title, 16.0, k)
        })
        .child(
            text(hub.title.clone())
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    if !hub.is_other_repos {
        header_left = header_left.child(
            text(thread_stat)
                .font(k.ty.small)
                .color(c.text_muted)
                .nowrap()
                .shrink_by(0.0),
        );
    }

    let header = row()
        .w_full()
        .px(12.0)
        .py(8.5)
        .gap(8.0)
        .center_y()
        .fill(c.layer_02.alpha(0.55))
        .child(header_left)
        .child(el().grow(1.0).min_w(6.0))
        .children(pr_pills);

    let col_label = |label: &'static str| micro_heading(label, 9.5, k).px(8.0).pb(2.0);

    // Left column: Yesterday's threads in this project
    const MAX_YESTERDAY_PER_PROJECT: usize = 5;
    let mut yest_col = col()
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .gap(1.5)
        .child(col_label("YESTERDAY"));
    if hub.yesterday.is_empty() {
        yest_col = yest_col.child(
            text("No threads yesterday")
                .font(k.ty.small)
                .color(c.text_faint)
                .px(8.0)
                .py(6.0),
        );
    } else {
        for entry in hub.yesterday.iter().take(MAX_YESTERDAY_PER_PROJECT) {
            let t = entry.thread;
            let (label, color) = if entry.settled {
                ("Settled", c.success.fg)
            } else if entry.started {
                ("Started", c.info.fg)
            } else {
                ("Updated", c.text_muted)
            };
            let mut note = label.to_owned();
            if let Some(snippet) = entry.preview {
                let clean = collapse_single_line(snippet);
                if !clean.is_empty() {
                    note.push_str("  ·  ");
                    note.extend(clean.chars().take(120));
                }
            }
            yest_col = yest_col.child(item(
                format!("recap-history/{}", t.id),
                &t.title,
                note,
                color,
                PaletteAction::SelectThread(t.id.clone()),
                k,
            ));
        }
        if hub.yesterday.len() > MAX_YESTERDAY_PER_PROJECT {
            yest_col = yest_col.child(
                text(format!(
                    "+ {} more threads",
                    hub.yesterday.len() - MAX_YESTERDAY_PER_PROJECT
                ))
                .font(k.ty.small)
                .color(c.text_muted)
                .px(8.0)
                .py(4.0),
            );
        }
    }

    // Right column: What's ahead in this project
    const MAX_PRS_PER_PROJECT: usize = 3;
    const MAX_ACTIVE_THREADS_PER_PROJECT: usize = 4;
    let mut ahead_col = col()
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .gap(1.5)
        .child(col_label("WHAT’S AHEAD"));
    let mut ahead_items = 0usize;

    for &(t, label, color) in &hub.attention_threads {
        ahead_col = ahead_col.child(item(
            format!("recap-next/{}", t.id),
            &t.title,
            label.to_owned(),
            color,
            PaletteAction::SelectThread(t.id.clone()),
            k,
        ));
        ahead_items += 1;
    }

    for &(pr, lane) in hub.action_prs.iter().take(MAX_PRS_PER_PROJECT) {
        let note = if hub.is_other_repos && !pr.repository.trim().is_empty() {
            format!("{}  ·  {}", lane.title(), pr.key())
        } else {
            format!("{}  ·  #{}", lane.title(), pr.number)
        };
        ahead_col = ahead_col.child(item(
            format!("recap-pr/{}", pr.key()),
            &pr.title,
            note,
            lane.dot_color(k),
            PaletteAction::InspectPullRequest(Box::new(pr.clone())),
            k,
        ));
        ahead_items += 1;
    }

    for &(local, task) in &hub.scheduled_tasks {
        ahead_col = ahead_col.child(item(
            format!("recap-task/{}", task.id),
            &task.title,
            format!("Scheduled for {}", local.strftime("%H:%M")),
            c.info.fg,
            PaletteAction::SwitchTab(WorkspaceTab::Automations),
            k,
        ));
        ahead_items += 1;
    }

    for &(t, label, color) in hub
        .active_threads
        .iter()
        .take(MAX_ACTIVE_THREADS_PER_PROJECT)
    {
        ahead_col = ahead_col.child(item(
            format!("recap-next/{}", t.id),
            &t.title,
            label.to_owned(),
            color,
            PaletteAction::SelectThread(t.id.clone()),
            k,
        ));
        ahead_items += 1;
    }
    if hub.active_threads.len() > MAX_ACTIVE_THREADS_PER_PROJECT {
        ahead_col = ahead_col.child(
            text(format!(
                "+ {} more active",
                hub.active_threads.len() - MAX_ACTIVE_THREADS_PER_PROJECT
            ))
            .font(k.ty.small)
            .color(c.text_muted)
            .px(8.0)
            .py(3.0),
        );
    }

    let open_prs = hub.pr_counts.open();
    if open_prs > 0 {
        let filter_key = hub.pr_filter_key.clone();
        ahead_col = ahead_col.child(
            row()
                .key(format!("recap-project-open-prs/{}", hub.key))
                .px(8.0)
                .py(4.0)
                .gap(4.0)
                .center_y()
                .radius(6.0)
                .hover_fill(c.layer_02)
                .role("button")
                .label(format!(
                    "View {} in {}",
                    count_label(open_prs, "open PR", "open PRs"),
                    hub.title
                ))
                .focusable(true)
                .focus_ring(1.0, 0.0, c.border_focus)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| open_pr_queue_for_project(s, filter_key.clone()))
                .child(
                    text(format!("View {}", count_label(open_prs, "open PR", "open PRs")))
                        .font(k.ty.small_medium)
                        .color(c.text_muted),
                )
                .child(icon(&ICON_CHEVRON_RIGHT, 11.0).color(c.icon_muted)),
        );
        ahead_items += 1;
    }

    if ahead_items == 0 {
        ahead_col = ahead_col.child(
            text("All caught up")
                .font(k.ty.small)
                .color(c.text_faint)
                .px(8.0)
                .py(6.0),
        );
    }

    let mut card = col()
        .key(format!("recap-project/{}", hub.key))
        .w_full()
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .clip_rounded(10.0)
        .child(header);
    if !hub.yesterday.is_empty() || ahead_items > 0 {
        card = card.child(h_rule(k));
        if hub.is_other_repos && hub.yesterday.is_empty() {
            card = card.child(row().w_full().px(6.0).py(8.0).child(ahead_col));
        } else {
            card = card.child(
                row()
                    .w_full()
                    .px(6.0)
                    .py(8.0)
                    .gap(10.0)
                    .child(yest_col)
                    .child(v_rule(k))
                    .child(ahead_col),
            );
        }
    }
    card
}

fn empty(label: &str, k: &Kit) -> El {
    text(label.to_owned())
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .px(9.0)
        .py(10.0)
        .wrap()
}

pub(super) fn view(s: &AppState, report: &RecapReport, k: &Kit) -> El {
    let c = &k.c;
    let rows = report.activity(s);
    let dedup_prs = report.deduplicated_prs(s);
    let mut total_prs = PrStatusCounts::default();

    let mut hubs: HashMap<String, ProjectHub<'_>> = HashMap::new();

    for &entry in &rows {
        let hub = hub_for_project(s, &mut hubs, &entry.thread.project_id);
        if entry.settled {
            hub.settled += 1;
        }
        hub.yesterday.push(entry);
    }

    for (pr, lane, in_period) in dedup_prs {
        total_prs.record(lane, pr, in_period);
        let is_open = !matches!(lane, PrLane::Merged | PrLane::Closed);
        if is_open || in_period {
            let (key, fkey, title, is_other_repos) = resolve_pr_project(s, pr);
            let hub = ensure_hub(&mut hubs, key, fkey, title, is_other_repos);
            hub.pr_counts.record(lane, pr, in_period);
            if matches!(lane, PrLane::FixAndShip | PrLane::ReviewQueue) {
                hub.action_prs.push((pr, lane));
            }
        }
    }

    for t in open_threads(s) {
        if let Some((label, color)) = thread_attention(t, k) {
            hub_for_project(s, &mut hubs, &t.project_id)
                .attention_threads
                .push((t, label, color));
        } else if s.has_unseen_completion(t) {
            hub_for_project(s, &mut hubs, &t.project_id)
                .active_threads
                .push((t, "Ready to read", c.success.fg));
        } else if t.is_working_or_waiting() {
            let (label, color) = if t.is_waiting() {
                ("Waiting", c.text_muted)
            } else {
                ("Working", c.info.fg)
            };
            hub_for_project(s, &mut hubs, &t.project_id)
                .active_threads
                .push((t, label, color));
        }
    }

    let mut tasks: Vec<_> = s
        .scheduled_tasks
        .iter()
        .filter(|t| t.enabled && t.blocked_by_policy.is_none())
        .filter_map(|t| {
            let at = t.next_run_at.as_ref()?.parse::<Timestamp>().ok()?;
            let local = report.now.time_zone().to_datetime(at);
            (at >= report.now.timestamp() && local.date() == report.now.date())
                .then_some((local, t))
        })
        .collect();
    tasks.sort_by_key(|(local, _)| *local);

    let mut unscoped_tasks = Vec::new();
    for (local, task) in tasks {
        if !task.project_id.trim().is_empty()
            && s.project_for(&task.project_id)
                .is_some_and(|p| !s.is_project_scratch(p))
        {
            hub_for_project(s, &mut hubs, &task.project_id)
                .scheduled_tasks
                .push((local, task));
        } else {
            unscoped_tasks.push((local, task));
        }
    }

    let mut hub_list: Vec<ProjectHub<'_>> = hubs.into_values().collect();
    for hub in &mut hub_list {
        hub.action_prs.sort_by_key(|(_, lane)| match lane {
            PrLane::FixAndShip => 0u8,
            PrLane::ReviewQueue => 1u8,
            _ => 2u8,
        });
    }
    hub_list.sort_by(|a, b| {
        a.is_other_repos
            .cmp(&b.is_other_repos)
            .then_with(|| {
                a.attention_threads
                    .is_empty()
                    .cmp(&b.attention_threads.is_empty())
            })
            .then_with(|| b.activity_weight().cmp(&a.activity_weight()))
            .then_with(|| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            })
    });
    let real_project_count = hub_list.iter().filter(|h| !h.is_other_repos).count();

    let day = report.first.strftime("%a, %b %-d");
    let today_str = report.now.strftime("%a, %b %-d");
    let pr_lane_bits: Vec<String> = pr_lane_entries(total_prs, false, k)
        .map(|(n, label, _)| format!("{n} {label}"))
        .collect();

    let mut strip = row()
        .w_full()
        .px(2.0)
        .gap(8.0)
        .center_y()
        .child(
            text(format!("Yesterday · {day}"))
                .key("recap-yesterday")
                .font(k.ty.small_medium)
                .color(c.text_base)
                .nowrap(),
        )
        .child(text("→").font(k.ty.small).color(c.text_faint).nowrap())
        .child(
            text(format!("What’s ahead · {today_str}"))
                .key("recap-ahead")
                .font(k.ty.small_medium)
                .color(c.text_muted)
                .nowrap(),
        )
        .child(el().grow(1.0));
    if !pr_lane_bits.is_empty() {
        strip = strip.child(
            text(pr_lane_bits.join(" · "))
                .font(TextStyle::new(11.0, 500.0).mono())
                .color(c.text_muted)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
    }
    if total_prs.has_any() {
        strip = strip.child(
            row()
                .key("recap-more-prs")
                .px(6.0)
                .py(2.0)
                .gap(3.0)
                .center_y()
                .radius(6.0)
                .hover_fill(c.layer_02)
                .role("button")
                .label("Open pull request queue")
                .focusable(true)
                .focus_ring(1.0, 0.0, c.border_focus)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState| open_pr_queue_for_project(s, None))
                .child(
                    text("PR queue")
                        .font(k.ty.small_medium)
                        .color(c.text_accent)
                        .nowrap(),
                )
                .child(icon(&ICON_CHEVRON_RIGHT, 11.0).color(c.text_accent)),
        );
    }

    let mut project_cards = col().key("recap-projects").w_full().gap(10.0);
    if hub_list.is_empty() {
        project_cards = project_cards.child(
            col()
                .w_full()
                .px(14.0)
                .py(18.0)
                .radius(10.0)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(empty(
                    "No thread or pull request activity yesterday, and nothing waiting right now.",
                    k,
                )),
        );
    } else {
        for hub in &hub_list {
            project_cards = project_cards.child(project_hub_card(hub, k));
        }
    }

    let mut out = col()
        .w_full()
        .px(18.0)
        .py(16.0)
        .gap(12.0)
        .child(daily_hero(s, report, &rows, total_prs, real_project_count, k))
        .child(strip)
        .child(project_cards);

    if !unscoped_tasks.is_empty() {
        let mut sched = col()
            .key("recap-scheduled")
            .w_full()
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(10.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(micro_heading("SCHEDULED TODAY", 9.5, k).px(8.0).pb(2.0));
        for (local, task) in unscoped_tasks {
            sched = sched.child(item(
                format!("recap-task/{}", task.id),
                &task.title,
                format!("Scheduled for {}", local.strftime("%H:%M")),
                c.info.fg,
                PaletteAction::SwitchTab(WorkspaceTab::Automations),
                k,
            ));
        }
        out = out.child(sched);
    }

    col()
        .w_full()
        .child(Divider::horizontal().build(k))
        .child(
            out.child(
                text("Yesterday includes work in loaded threads and merged/closed PRs from 5 am to 5 am local time.")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .px(4.0),
            ),
        )
}

#![forbid(unsafe_code)]

mod daily;
mod share;
mod weekly;

use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use rune::{El, col, el, icon, row, text};
use rune_kit::{
    ButtonVariant, ControlSize, Dialog, DialogMetrics, Divider, IconButton, IconButtonVariant, Kit,
};

use crate::app::{ActiveModal, AppState, RecapActivity, RecapKind, RecapReport};
use crate::ui::theme::{
    ICON_CLOSE, ICON_SPARK, centered_status, count_label, loading_spinner, segmented, small_button,
};

/// Threads touched in a recap window, and where.
struct RecapThreadSummary {
    total: usize,
    started: usize,
    settled: usize,
    worktrees: usize,
    /// Project titles and thread counts, busiest first.
    projects: Vec<(String, usize)>,
}

impl RecapThreadSummary {
    fn from_rows(s: &AppState, rows: &[RecapActivity<'_>]) -> Self {
        let mut projects: HashMap<&str, usize> = HashMap::new();
        let mut worktrees: HashSet<&str> = HashSet::new();
        for entry in rows {
            let t = entry.thread;
            *projects.entry(t.project_id.as_str()).or_insert(0) += 1;
            if let Some(path) = t.worktree_path.as_deref().filter(|p| !p.is_empty()) {
                worktrees.insert(path);
            }
        }
        let mut ranked: Vec<_> = projects.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        Self {
            total: rows.len(),
            started: rows.iter().filter(|r| r.started).count(),
            settled: rows.iter().filter(|r| r.settled).count(),
            worktrees: worktrees.len(),
            projects: ranked
                .into_iter()
                .map(|(id, n)| {
                    let title = s.project_for(id).map_or("Other", |p| &p.title);
                    (title.to_owned(), n)
                })
                .collect(),
        }
    }

    fn of(s: &AppState, report: &RecapReport) -> Self {
        Self::from_rows(s, &report.activity(s))
    }
}

pub fn buttons(weekly: bool, source: &'static str, k: &Kit) -> El {
    let button = |kind, label, key| {
        small_button(format!("{source}-{key}"), label, ButtonVariant::Outline)
            .on_press(move |s: &mut AppState| s.open_modal(ActiveModal::Recap(kind)))
            .build(k)
    };
    row()
        .gap(6.0)
        .shrink_by(0.0)
        .child(button(RecapKind::Daily, "Daily update", "open-daily-recap"))
        .children(weekly.then(|| button(RecapKind::Weekly, "Weekly recap", "open-weekly-recap")))
}

/// Where the dialog's title starts, and so where the text below it does.
const DIALOG_INSET: f32 = 20.0;
/// The height the header's title shares with the tabs and buttons beside it.
const HEADER_CONTROLS_H: f32 = 24.0;

/// The dialog's own padding and corners, for bodies that run to its edges.
fn dialog_metrics(k: &Kit) -> DialogMetrics {
    // The title is the day or week everything under it is about, so it reads as a heading.
    let mut title = k.ty.body_medium;
    title.size = 20.0;
    DialogMetrics {
        padding: DIALOG_INSET,
        // The kit starts the title at the top of the header, so its line is made as tall as the
        // controls beside it to sit level with them.
        title: Some(title.lh(HEADER_CONTROLS_H)),
        ..DialogMetrics::kit(k)
    }
}

/// `December 14 – 20` (or `Dec 14 – 20` when `abbreviated`), repeating the month when the range
/// crosses into the next one.
fn format_date_range(first: Date, last: Date, abbreviated: bool) -> String {
    let start = if abbreviated { "%b %-d" } else { "%B %-d" };
    let end = if first.month() == last.month() {
        "%-d"
    } else {
        start
    };
    format!("{} – {}", first.strftime(start), last.strftime(end))
}

pub fn wake_banner(s: &AppState, k: &Kit) -> El {
    let Some(notice) = &s.recaps.notice else {
        return el();
    };
    // Lead with what needs you, as the daily update does.
    let (waiting, ready) = daily::waiting(s);
    let mut parts = Vec::new();
    if waiting > 0 {
        parts.push(count_label(waiting, "thing needs you", "things need you"));
    }
    if ready > 0 {
        parts.push(format!("{ready} ready to read"));
    }
    parts.push(format!(
        "{} yesterday",
        count_label(notice.threads, "thread", "threads")
    ));
    let summary = parts.remove(0);
    col()
        .key("wake-recap")
        .w_full()
        .fill(k.c.layer_01)
        .child(
            row()
                .w_full()
                .px(14.0)
                .py(8.0)
                .gap(9.0)
                .center_y()
                .fill(k.c.bg_accent.alpha(0.07))
                .child(icon(&ICON_SPARK, 16.0).color(k.c.text_accent))
                .child(
                    text(summary)
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .shrink_by(0.0),
                )
                .child(
                    text(parts.join("  ·  "))
                        .font(k.ty.ui)
                        .color(k.c.text_muted)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(buttons(notice.weekly, "wake", k))
                .child(
                    IconButton::new(&ICON_CLOSE)
                        .label("Dismiss update")
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .on_press(|s: &mut AppState| s.recaps.notice = None)
                        .build(k)
                        .key("dismiss-recap"),
                ),
        )
        .child(Divider::horizontal().build(k))
}

fn loading_view(kind: RecapKind, k: &Kit) -> El {
    let (heading, subtitle) = match kind {
        RecapKind::Daily => (
            "Loading daily update…",
            "Gathering usage, threads, and pull requests…",
        ),
        RecapKind::Weekly => (
            "Loading weekly recap…",
            "Gathering token usage, models, and weekly activity…",
        ),
    };
    col()
        .key("recap-loading")
        .w_full()
        .child(Divider::horizontal().build(k))
        .child(
            centered_status(
                Some(loading_spinner(20.0, k.c.text_accent)),
                heading,
                Some(subtitle),
                None,
                k,
            )
            .h(360.0)
            .px(DIALOG_INSET)
            .py(0.0),
        )
}

pub fn mount(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let (ActiveModal::Recap(kind), Some(report)) = (s.active_modal, s.recaps.report.as_ref())
    else {
        return;
    };
    let switch = segmented(
        "recap-period",
        &[
            ("recap-daily", "Daily update", RecapKind::Daily),
            ("recap-weekly", "Weekly recap", RecapKind::Weekly),
        ],
        kind,
        |s, kind, _| s.open_modal(ActiveModal::Recap(kind)),
        k,
    );
    let loading = report.share.is_none() && report.is_loading(s);
    // The switch names the view, so the title is free to say which day or week it covers.
    let week = || format_date_range(report.first, report.last, false);
    let (key, title, subtitle, actions, body) = match (kind, &report.share) {
        (RecapKind::Daily, _) => (
            "daily-recap",
            report.now.strftime("%A, %B %-d").to_string(),
            None,
            switch,
            if loading {
                loading_view(RecapKind::Daily, k)
            } else {
                daily::view(s, report, k)
            },
        ),
        (RecapKind::Weekly, Some(preview)) => (
            "weekly-share",
            "Share weekly recap".to_owned(),
            Some(week()),
            share::actions(report, k),
            share::view(preview, k),
        ),
        (RecapKind::Weekly, None) => (
            "weekly-recap",
            week(),
            None,
            row()
                .center_y()
                .gap(12.0)
                .child(switch)
                .child(share::button(report, k)),
            if loading {
                loading_view(RecapKind::Weekly, k)
            } else {
                weekly::view(s, report, k)
            },
        ),
    };
    let mut dialog_kit = k.clone();
    dialog_kit.metrics.dialog = Some(dialog_metrics(k));
    let mut dialog = Dialog::new(key, title);
    if let Some(subtitle) = subtitle {
        dialog = dialog.description(subtitle);
    }
    dialog
        .open(true)
        .width(804.0)
        .fit()
        .body_scrollable(true)
        .header_action(actions)
        .child(body)
        .on_close(AppState::close_modals)
        .build(&dialog_kit, layer);
}

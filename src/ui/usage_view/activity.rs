#![forbid(unsafe_code)]

use rune::{Color, El, Shape, canvas_with, col, el, row, text};
use rune_kit::Kit;

use super::chart::ChartSeries;
use super::{
    HERO_GAP, HERO_SUMMARY_W, NARROW_STAGE_W, format_duration, format_ratio, hero_chart_w,
    minimal_metric, num_cell, render_chart, table_divider,
};
use crate::app::{AppState, UsageActivity, WorkStats};
use crate::ui::theme::{centered_status, count_label, group_digits, usage_colors};

const HOUR: f64 = 3_600_000.0;

pub(super) fn hours(value: f64) -> String {
    format_duration((value * HOUR).round() as i64)
}

pub(super) fn axis(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}h")
    } else if value < 1.0 {
        format!("{:.0}m", value * 60.0)
    } else {
        format!("{value:.1}h")
    }
}

fn number(count: usize) -> String {
    group_digits(count as u64)
}

fn ratio(stats: WorkStats) -> String {
    stats.ratio().map_or_else(|| "—".into(), format_ratio)
}

fn mobile(stats: WorkStats) -> String {
    stats.mobile.map_or_else(|| "—".into(), number)
}

/// The human and agent colors, wherever the two are compared.
pub(super) fn time_colors(dark: bool) -> (Color, Color) {
    let colors = usage_colors(dark);
    (colors.human_time, colors.agent_time)
}

/// Human time over agent time, each as a bar against the longer of the two.
pub(super) fn time_meters(total: WorkStats, dark: bool, k: &Kit) -> [El; 2] {
    let c = &k.c;
    let (human, agent) = time_colors(dark);
    let peak = total.human_ms.max(total.agent_ms).max(1);
    [
        ("Human time (est.)", total.human_ms, human),
        ("Agent run time", total.agent_ms, agent),
    ]
    .map(|(title, ms, color)| {
        let track = c.layer_02;
        let fraction = ms as f32 / peak as f32;
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(7.0)
                    .center_y()
                    .child(el().size(7.0, 7.0).radius(3.5).fill(color))
                    .child(text(title).font(k.ty.ui).color(c.text_base))
                    .child(el().grow(1.0))
                    .child(
                        text(format_duration(ms))
                            .font(k.ty.ui_medium.mono())
                            .color(c.text_base),
                    ),
            )
            .child(
                canvas_with(move |[w, h], _| {
                    let shape = Shape::new().rounded_rect([0.0, 0.0, w, h], 3.0, track);
                    if fraction > 0.0 {
                        shape.rounded_rect([0.0, 0.0, (w * fraction).max(1.0), h], 3.0, color)
                    } else {
                        shape
                    }
                })
                .w_full()
                .h(6.0),
            )
    })
}

fn hero(s: &AppState, activity: &UsageActivity, stage_w: f32, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let total = activity.total;
    let (human, agent) = time_colors(dark);
    let mut font = k.ty.body_medium.mono();
    font.size = 36.0;
    let (headline, subtitle) = if total.ratio().is_some() {
        (ratio(total), "Agent hours per estimated human hour")
    } else if total.prompts > 0 {
        (number(total.prompts), "Prompts sent")
    } else {
        (format_duration(total.agent_ms), "Agent run time")
    };
    let narrow = stage_w < NARROW_STAGE_W;
    let summary = if narrow {
        col().w_full().min_w(0.0).gap(14.0)
    } else {
        col().w(HERO_SUMMARY_W).gap(20.0)
    };
    let summary = summary.shrink_by(0.0)
        .child(col().w_full().min_w(0.0).gap(3.0)
            .child(text(headline).key("activity-headline").font(font.lh(42.0)).color(c.text_base))
            .child(text(subtitle).w_full().font(k.ty.small).color(c.text_muted).wrap()))
        .children(time_meters(total, dark, k))
        .child(text("Human time includes gaps of up to 15 minutes between prompts. Agent time includes waits and counts parallel runs separately.")
            .w_full()
            .font(k.ty.small.lh(16.0)).color(c.text_muted).wrap());
    let chart = if total.human_ms > 0 || total.agent_ms > 0 {
        let series = vec![
            ChartSeries {
                name: "Human".to_owned(),
                color: human,
                values: activity.periods.iter().map(|p| p.stats.human_ms as f64 / HOUR).collect(),
            },
            ChartSeries {
                name: "Agent".to_owned(),
                color: agent,
                values: activity.periods.iter().map(|p| p.stats.agent_ms as f64 / HOUR).collect(),
            },
        ];
        let labels = activity.periods.iter().map(|p| p.label.clone()).collect();
        render_chart(
            s,
            if s.usage_window.is_hourly() {
                "Time by hour"
            } else {
                "Time by day"
            },
            labels,
            series,
            hero_chart_w(stage_w),
            k,
        )
    } else {
        col().grow(1.0).center().child(
            text("No timing data in this range")
                .font(k.ty.ui)
                .color(c.text_muted),
        )
    };
    let layout = if narrow { col() } else { row() };
    layout
        .key("activity-hero")
        .w_full()
        .gap(HERO_GAP)
        .child(summary)
        .child(chart)
}

fn totals(s: &AppState, activity: &UsageActivity, stage_w: f32, k: &Kit) -> El {
    let total = activity.total;
    let known = |n| {
        if total.prompts > 0 {
            number(n)
        } else {
            "—".into()
        }
    };
    let sessions =
        if s.usage_bounds.matches(&s.usage_summary) && !s.usage_summary.sources.is_empty() {
            group_digits(s.usage_summary.distinct_sessions())
        } else {
            "—".into()
        };
    let cells = [
        ("Prompts sent", known(total.prompts)),
        ("From mobile", mobile(total)),
        ("Words sent", known(total.words)),
        ("Provider sessions", sessions),
        ("Worktrees used", number(activity.worktrees)),
        ("Active days", known(total.days)),
        (
            "Longest streak",
            if total.streak == 0 {
                "—".to_owned()
            } else {
                count_label(total.streak, "day", "days")
            },
        ),
        (
            "Avg. human time / day",
            format_duration(total.human_ms / i64::from(s.usage_window.days())),
        ),
    ];
    let mut section = col().key("activity-totals").w_full().gap(15.0).child(
        row()
            .w_full()
            .center_y()
            .child(text("Totals").font(k.ty.ui_medium).color(k.c.text_base))
            .child(el().grow(1.0))
            .child(
                text("Based on loaded thread history")
                    .font(k.ty.small)
                    .color(k.c.text_muted),
            ),
    );
    for group in cells.chunks(if stage_w < NARROW_STAGE_W { 2 } else { 4 }) {
        let mut line = row().w_full().gap(20.0);
        for (label, value) in group {
            line = line.child(minimal_metric(label, value.clone(), k).flex_basis(0.0));
        }
        section = section.child(line);
    }
    section
}

fn breakdown(activity: &UsageActivity, hourly: bool, compact: bool, k: &Kit) -> El {
    let c = &k.c;
    let make_row = |values: [String; 7], header: bool| {
        let mut line = row().w_full().px(8.0).py(9.0).gap(12.0).center_y();
        for (i, value) in values.into_iter().enumerate() {
            if compact && matches!(i, 2 | 3) {
                continue;
            }
            let font = if header {
                k.ty.small
            } else if i == 0 {
                k.ty.ui
            } else {
                k.ty.ui.mono()
            };
            let color = if header { c.text_faint } else { c.text_base };
            let cell = if i == 0 {
                row()
                    .grow(1.0)
                    .flex_basis(0.0)
                    .min_w(0.0)
                    .child(text(value).font(font).color(color).truncate())
            } else {
                num_cell(0.0, value, color, font)
            };
            line = line.child(cell);
        }
        line
    };
    let mut table = col()
        .key("activity-breakdown")
        .w_full()
        .child(text("Breakdown").font(k.ty.ui_medium).color(c.text_base))
        .child(el().h(8.0))
        .child(make_row(
            [
                if hourly { "Hour" } else { "Day" },
                "Prompts",
                "Mobile",
                "Words",
                "Human (est.)",
                "Agent",
                "Agent / human",
            ]
            .map(str::to_owned),
            true,
        ))
        .child(table_divider(true, k));
    for p in activity.periods.iter().rev() {
        let t = p.stats;
        if t.prompts == 0 && t.human_ms == 0 && t.agent_ms == 0 {
            continue;
        }
        table = table
            .child(make_row(
                [
                    p.label.clone(),
                    number(t.prompts),
                    mobile(t),
                    number(t.words),
                    format_duration(t.human_ms),
                    format_duration(t.agent_ms),
                    ratio(t),
                ],
                false,
            ))
            .child(table_divider(false, k));
    }
    table
}

pub(super) fn view(s: &AppState, stage_w: f32, dark: bool, k: &Kit) -> El {
    let body = col().key("usage-activity").w_full().gap(26.0);
    if !s.can("orchestration:read") {
        return body.center().child(
            text("This session cannot read thread activity.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    }
    let activity = s
        .usage_activity
        .get_or_init(|| UsageActivity::for_window(s, &s.usage_bounds).unwrap_or_default());
    if activity.total.prompts == 0 && activity.total.agent_ms == 0 {
        return centered_status(
            None,
            "No thread activity loaded for this range",
            Some("Activity comes from prompts and agent runs in threads r3 has loaded."),
            None,
            k,
        )
        .key("usage-activity")
        .py(56.0);
    }
    body.child(hero(s, activity, stage_w, dark, k))
        .child(totals(s, activity, stage_w, k))
        .child(breakdown(
            activity,
            s.usage_window.is_hourly(),
            stage_w < NARROW_STAGE_W,
            k,
        ))
}

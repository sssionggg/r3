#![forbid(unsafe_code)]

use std::collections::HashSet;

use jiff::ToSpan;
use rune::{Color, El, Shape, TextStyle, canvas_with, col, el, row, text};
use rune_kit::{ButtonVariant, Divider, Kit};

use super::super::chart::{
    BarChart, BarLayout, ChartSeries, ReadoutStyle, XAxisMode, render_bar_chart,
};
use super::super::{
    MergedUsageView, activity, format_duration, format_ratio, format_tokens, format_tokens_f64,
    format_usd, merge_summary, num_cell,
};
use super::{DIALOG_INSET, RecapThreadSummary};
use crate::app::{ActiveModal, AppState, RecapKind, RecapReport, RecapUsage};
use crate::protocol::UsageSummary;
use crate::ui::theme::{
    centered_status, count_label, group_digits, is_dark, loading_spinner, meta_text,
    provider_badge_mark, provider_color, small_button,
};

const HOUR: f64 = 3_600_000.0;
const PLOT_H: f32 = 132.0;
const AXIS_W: f32 = 34.0;
const MAX_MODELS: usize = 5;

/// A big number set in the app's own face, not the monospace one tables use.
fn figure(value: String, size: f32, k: &Kit) -> El {
    text(value)
        .font(
            TextStyle::new(size, 600.0)
                .tracking(size * -0.015)
                .lh(size * 1.15),
        )
        .color(k.c.text_base)
        .nowrap()
}

fn number(n: usize) -> String {
    group_digits(n as u64)
}

fn or_dash(value: Option<String>) -> String {
    value.unwrap_or_else(|| "—".to_owned())
}

/// Ticks are round numbers, so `15M` rather than the `15.0M` of a measured value.
fn token_axis(value: f64) -> String {
    let label = format_tokens_f64(value);
    let digits = label.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    if !digits.contains('.') {
        return label;
    }
    let unit = &label[digits.len()..];
    format!(
        "{}{unit}",
        digits.trim_end_matches('0').trim_end_matches('.')
    )
}

struct Series {
    title: &'static str,
    parts: Vec<ChartSeries>,
    min_step: f64,
    value: fn(f64) -> String,
    axis: fn(f64) -> String,
}

impl Series {
    fn hours(report: &RecapReport, dark: bool) -> Self {
        let (human, agent) = activity::time_colors(dark);
        let hours = |of: fn(&crate::app::WorkStats) -> i64| {
            report.days.iter().map(|d| of(d) as f64 / HOUR).collect()
        };
        Self {
            title: "Time by day",
            parts: vec![
                ChartSeries {
                    name: "Human".to_owned(),
                    color: human,
                    values: hours(|d| d.human_ms),
                },
                ChartSeries {
                    name: "Agent".to_owned(),
                    color: agent,
                    values: hours(|d| d.agent_ms),
                },
            ],
            min_step: 1.0 / 60.0,
            value: activity::hours,
            axis: activity::axis,
        }
    }

    fn tokens(usage: &MergedUsageView, k: &Kit) -> Self {
        let days = usage.periods.iter().map(|p| p.total_tokens as f64);
        Self {
            title: "Tokens by day",
            parts: vec![ChartSeries {
                name: "Tokens".to_owned(),
                color: k.c.bg_accent,
                values: days.collect(),
            }],
            min_step: 1.0,
            value: format_tokens_f64,
            axis: token_axis,
        }
    }
}

fn set_weekly_hover(s: &mut AppState, idx: Option<usize>) -> bool {
    if let Some(report) = &mut s.recaps.report
        && report.hover_day != idx
    {
        report.hover_day = idx;
        return true;
    }
    false
}

/// The week, a cluster of bars a day. Pointing at a day reads out its values above the plot.
fn chart(report: &RecapReport, series: Series, k: &Kit) -> El {
    let days: Vec<_> = (0..7)
        .map(|i| report.first.saturating_add(i.days()))
        .collect();
    let summary = days
        .iter()
        .enumerate()
        .map(|(i, day)| {
            let values = series.parts.iter().map(|part| {
                format!(
                    "{} {}",
                    part.name,
                    (series.value)(part.values.get(i).copied().unwrap_or(0.0))
                )
            });
            format!(
                "{}: {}",
                day.strftime("%A"),
                values.collect::<Vec<_>>().join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join(". ");
    render_bar_chart(
        BarChart {
            title: series.title,
            x_labels: days.iter().map(|d| d.strftime("%a").to_string()).collect(),
            readout_labels: Some(
                days.iter()
                    .map(|d| d.strftime("%a, %b %-d").to_string())
                    .collect(),
            ),
            series: series.parts,
            layout: BarLayout::Clustered,
            plot_h: PLOT_H,
            tick_count: 3,
            min_step: series.min_step,
            format_value: series.value,
            format_axis: series.axis,
            hover_idx: report.hover_day,
            on_hover: set_weekly_hover,
            canvas_key: "weekly-chart",
            readout_key: "weekly-chart-readout",
            y_tick_key_prefix: None,
            a11y_label: Some(summary),
            axis_w: AXIS_W,
            axis_gap: 6.0,
            x_axis: XAxisMode::Every,
            readout: ReadoutStyle::Inline,
        },
        k,
    )
}

/// Where the week's threads ran, when there's no timing to compare.
fn project_list(threads: &RecapThreadSummary, k: &Kit) -> El {
    let line = |title: String, n: usize| {
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(
                text(title)
                    .font(k.ty.ui)
                    .color(k.c.text_base)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .truncate(),
            )
            .child(text(number(n)).font(k.ty.ui.mono()).color(k.c.text_muted))
    };
    let mut list = col().w_full().gap(7.0);
    for (title, n) in threads.projects.iter().take(3) {
        list = list.child(line(title.clone(), *n));
    }
    if threads.projects.len() > 3 {
        let rest = threads.projects[3..].iter().map(|p| p.1).sum();
        list = list.child(line("Other projects".to_owned(), rest));
    }
    list
}

fn hero(
    report: &RecapReport,
    threads: &RecapThreadSummary,
    usage: Option<&MergedUsageView>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let work = report.work;
    let timed = work.human_ms > 0 || work.agent_ms > 0;
    let (headline, caption) = if let Some(ratio) = work.ratio() {
        (format_ratio(ratio), "Agent hours per human hour")
    } else if work.prompts > 0 {
        (
            number(work.prompts),
            if work.prompts == 1 {
                "Prompt sent"
            } else {
                "Prompts sent"
            },
        )
    } else if work.agent_ms > 0 {
        (format_duration(work.agent_ms), "Agent run time")
    } else if let Some(usage) = usage.filter(|_| threads.total == 0) {
        (format_tokens(usage.total_tokens), "Tokens used")
    } else {
        (
            number(threads.total),
            if threads.total == 1 {
                "Active thread"
            } else {
                "Active threads"
            },
        )
    };
    let mut summary = col().w(228.0).shrink_by(0.0).gap(15.0).child(
        col()
            .gap(1.0)
            .child(figure(headline, 40.0, k).key("weekly-headline"))
            .child(text(caption).font(k.ty.ui).color(c.text_muted)),
    );
    if timed {
        summary = summary.children(activity::time_meters(work, dark, k));
        if work.human_ms > 0 {
            summary = summary.child(
                text(format!(
                    "You averaged {} a day.",
                    format_duration(work.human_ms / 7)
                ))
                .font(k.ty.small)
                .color(c.text_muted),
            );
        }
    } else {
        summary = summary.child(project_list(threads, k));
    }
    let series = if timed {
        Some(Series::hours(report, dark))
    } else {
        usage
            .filter(|u| u.total_tokens > 0)
            .map(|u| Series::tokens(u, k))
    };
    let plot = match series {
        Some(series) => chart(report, series, k),
        None => col().w(0.0).grow(1.0).min_h(PLOT_H).center().child(
            text("No timing data for this week")
                .font(k.ty.ui)
                .color(c.text_muted),
        ),
    };
    row()
        .key("weekly-hero")
        .w_full()
        .gap(32.0)
        .child(summary)
        .child(plot)
}

/// Active days and the longest run of them, from provider usage.
fn usage_days(usage: &MergedUsageView) -> (usize, usize) {
    let (mut days, mut streak, mut longest) = (0, 0, 0);
    for period in &usage.periods {
        if period.total_tokens > 0 {
            days += 1;
            streak += 1;
            longest = longest.max(streak);
        } else {
            streak = 0;
        }
    }
    (days, longest)
}

fn totals(
    report: &RecapReport,
    threads: &RecapThreadSummary,
    usage: Option<&MergedUsageView>,
    k: &Kit,
) -> El {
    let work = report.work;
    let projects = count_label(threads.projects.len(), "project", "projects");
    let worktrees = count_label(threads.worktrees, "worktree", "worktrees");
    let streak = |days: usize| (days > 0).then(|| format!("{days}-day streak"));
    let cells: [(&str, String, Option<String>); 4] = if work.prompts > 0 {
        [
            (
                "Prompts sent",
                number(work.prompts),
                work.mobile.map(|n| format!("{} from mobile", number(n))),
            ),
            (
                "Words sent",
                number(work.words),
                Some(format!("{} a prompt", number(work.words / work.prompts))),
            ),
            (
                "Active days",
                format!("{} of 7", work.days),
                streak(work.streak),
            ),
            (
                "Threads",
                number(threads.total),
                Some(format!("{projects}, {worktrees}")),
            ),
        ]
    } else {
        let days = usage.map(usage_days);
        [
            ("Threads started", number(threads.started), None),
            ("Threads settled", number(threads.settled), None),
            ("Projects", number(threads.projects.len()), Some(worktrees)),
            (
                "Days with usage",
                or_dash(days.map(|(days, _)| format!("{days} of 7"))),
                days.and_then(|(_, longest)| streak(longest)),
            ),
        ]
    };
    let mut strip = row().key("weekly-totals").w_full().gap(20.0);
    for (label, value, note) in cells {
        strip = strip.child(
            col()
                .w(0.0)
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(label).font(k.ty.small).color(k.c.text_muted))
                .child(figure(value, 20.0, k))
                .children(
                    note.map(|note| text(note).font(k.ty.small).color(k.c.text_faint).truncate()),
                ),
        );
    }
    strip
}

fn model_row(
    mark: Option<El>,
    name: String,
    bar: Option<(f32, Color)>,
    tokens: u64,
    cost: Option<f64>,
    k: &Kit,
) -> El {
    let c = &k.c;
    let num_font = k.ty.ui.mono();
    let track = row().w(0.0).grow(1.0).min_w(0.0).center_y();
    row()
        .w_full()
        .h(28.0)
        .gap(12.0)
        .center_y()
        .child(
            row()
                .w(216.0)
                .shrink_by(0.0)
                .gap(9.0)
                .center_y()
                .child(row().size(16.0, 16.0).center().children(mark))
                .child(
                    text(name)
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .child(track.children(bar.map(|(share, color)| {
            canvas_with(move |[w, h], _| {
                Shape::new().rounded_rect([0.0, 0.0, (w * share).max(3.0), h], 3.0, color)
            })
            .w_full()
            .h(6.0)
        })))
        .child(num_cell(64.0, format_tokens(tokens), c.text_muted, num_font))
        .child(num_cell(
            84.0,
            or_dash(cost.map(format_usd)),
            if cost.is_some() {
                c.text_base
            } else {
                c.text_faint
            },
            num_font,
        ))
}

fn models(s: &AppState, summary: &UsageSummary, merged: &MergedUsageView, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let models = &merged.models;
    let mut detail = format!("{} tokens", format_tokens(merged.total_tokens));
    let sessions = summary.distinct_sessions();
    if sessions > 0 {
        detail.push_str(&format!(
            " in {} session{}",
            group_digits(sessions),
            if sessions == 1 { "" } else { "s" }
        ));
    }
    let partial = models.iter().any(|m| m.unpriced_records > 0);
    let cost = (!models.iter().all(|m| m.is_cost_unknown())).then(|| format_usd(merged.total_cost));
    let mut section = col().key("weekly-tokens").w_full().child(
        row()
            .w_full()
            .pb(8.0)
            .gap(8.0)
            .center_y()
            .child(text("Models").font(k.ty.ui_medium).color(c.text_base))
            .child(meta_text(detail, k))
            .child(el().grow(1.0))
            .child(meta_text(
                if partial { "Priced only" } else { "Est. cost" },
                k,
            ))
            .child(figure(or_dash(cost), 20.0, k)),
    );
    let peak = models
        .iter()
        .map(|m| m.total_tokens)
        .max()
        .unwrap_or(0)
        .max(1);
    let show = if models.len() > MAX_MODELS {
        MAX_MODELS - 1
    } else {
        models.len()
    };
    for m in &models[..show] {
        section = section.child(model_row(
            Some(provider_badge_mark(&m.provider, 15.0, dark, k)),
            s.model_name_for_slug(&m.model),
            Some((
                m.total_tokens as f32 / peak as f32,
                provider_color(&m.provider, dark),
            )),
            m.total_tokens,
            (!m.is_cost_unknown()).then_some(m.cost_usd),
            k,
        ));
    }
    if show < models.len() {
        let rest = &models[show..];
        section = section.child(model_row(
            None,
            count_label(rest.len(), "more model", "more models"),
            None,
            rest.iter().map(|m| m.total_tokens).sum(),
            rest.iter()
                .any(|m| !m.is_cost_unknown())
                .then(|| rest.iter().map(|m| m.cost_usd).sum()),
            k,
        ));
    }
    let tokens = &merged.tokens;
    let mut split = row().pt(10.0).gap(18.0);
    for (label, n) in [
        ("Input", tokens.uncached_input_tokens),
        ("Output", tokens.output_tokens),
        (
            "Cache",
            tokens.cached_input_tokens + tokens.cache_creation_tokens,
        ),
    ] {
        split = split.child(
            row().gap(6.0).center_y().child(meta_text(label, k)).child(
                text(format_tokens(n))
                    .font(k.ty.small.mono())
                    .color(c.text_base),
            ),
        );
    }
    section.child(split)
}

pub(super) fn view(s: &AppState, report: &RecapReport, k: &Kit) -> El {
    let c = &k.c;
    let mut usage = None;
    let mut note = "Costs reflect reported or estimated API prices.";
    let mut message = match &report.usage {
        RecapUsage::Offline => "Waiting for a connection…",
        RecapUsage::Loading(_) => "Reading usage…",
        RecapUsage::Unavailable if !s.can("diagnostics:read") => "This session cannot read usage.",
        RecapUsage::Unavailable => "Couldn’t load usage.",
        RecapUsage::Ready(_) => "No usage recorded last week.",
    };
    let mut missing = false;
    if let RecapUsage::Ready(summary) = &report.usage {
        missing = summary.has_missing_sources();
        if missing {
            note = "Some sources are unavailable. Costs reflect reported or estimated API prices.";
            message = "Usage sources unavailable.";
        }
        if !summary.buckets.is_empty() {
            usage = Some((
                summary,
                merge_summary(summary, &HashSet::new(), true, false, None),
            ));
        }
    }
    let threads = RecapThreadSummary::of(s, report);
    let merged = usage.as_ref().map(|(_, merged)| merged);
    let timed = report.work.prompts > 0 || report.work.agent_ms > 0;
    let quiet = !timed && threads.total == 0;
    let models = if let Some((summary, merged)) = &usage {
        models(s, summary, merged, k)
    } else {
        let leading = matches!(report.usage, RecapUsage::Loading(_))
            .then(|| loading_spinner(13.0, c.text_muted));
        let retry = (matches!(report.usage, RecapUsage::Unavailable) && s.can("diagnostics:read"))
            .then(|| {
                small_button("recap-retry", "Try again", ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| {
                        s.open_modal(ActiveModal::Recap(RecapKind::Weekly))
                    })
                    .build(k)
            });
        // With nothing else to show either, say so once instead of drawing a page of zeros.
        if quiet {
            centered_status(
                leading,
                "No thread activity last week",
                Some(message),
                retry,
                k,
            )
            .h(240.0)
            .py(0.0)
        } else {
            centered_status(leading, message, None, retry, k)
                .h(128.0)
                .py(0.0)
        }
    };
    let fine_print = |label: &'static str, color| text(label).font(k.ty.small).color(color).wrap();
    let divider = || Divider::horizontal().build(k);
    // Reserve steady height for the async models + pricing footer so the hero, chart, and totals
    // stay anchored without jumping when usage finishes loading.
    let mut lower = col()
        .w_full()
        .gap(16.0)
        .child(models)
        .children((timed || usage.is_some()).then(|| {
            col()
                .w_full()
                .gap(2.0)
                .children(timed.then(|| {
                    fine_print("Based on loaded history. Human time counts gaps up to 15 min between prompts. Agent runs include waits and overlap.", c.text_faint)
                }))
                .children(usage.is_some().then(|| {
                    fine_print(note, if missing { c.warning.fg } else { c.text_faint })
                }))
        }));
    if !quiet {
        lower = lower.min_h(240.0);
    }
    col()
        .key("weekly-activity")
        .w_full()
        .child(divider())
        .child(
            col()
                .w_full()
                .px(DIALOG_INSET)
                .pt(18.0)
                .pb(16.0)
                .gap(16.0)
                .children((!quiet || merged.is_some()).then(|| {
                    col()
                        .w_full()
                        .gap(16.0)
                        .child(hero(report, &threads, merged, k))
                        .child(divider())
                }))
                .children((!quiet).then(|| {
                    col()
                        .w_full()
                        .gap(16.0)
                        .child(totals(report, &threads, merged, k))
                        .child(divider())
                }))
                .child(lower),
        )
}

#![forbid(unsafe_code)]

mod activity;
mod burndown;
mod chart;
pub(super) mod recaps;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use rune::{
    Color, Cursor, El, LineCap, ScrollSpec, Shape, TextStyle, canvas_with, col, el, icon, row,
    text,
};
use rune_kit::{ButtonVariant, Divider, Kit};

use chart::{BarChart, BarLayout, ChartSeries, PLOT_H, ReadoutStyle, XAxisMode, render_bar_chart};
use crate::app::{
    AppState, LimitsViewMode, RefreshTarget, UsageBreakdownMode, UsageLoad, UsageMetric,
    UsageWindow,
};
use crate::protocol::{
    ServerProvider, ServerProviderUsageWindow, UsageBucket, UsageSummary, UsageTokenTotals,
    enumerate_days, enumerate_hour_starts, epoch_secs_now, format_day_short, format_hour_short,
    format_resets_in, iso8601_utc_from_epoch_secs, local_utc_offset_secs, parse_iso8601_utc_secs,
};
use crate::ui::theme::{
    FastHasher, ICON_GAUGE, ICON_REFRESH, centered_status, elevate_floating, elevate_raised,
    faint_meta, group_digits, h_rule, hash_unordered, is_dark, loading_spinner, meta_font,
    meta_medium_font, meta_text, num, provider_badge_mark, provider_chart_color,
    provider_display_name, refresh_icon_button, refresh_text_button, scroll_pane, segmented,
    small_button, small_prose, usage_colors, v_hairline,
};

const PROVIDER_ORDER: &[&str] = &[
    "codex",
    "claude",
    "grok",
    "cursor",
    "opencode",
    "antigravity",
    "pi",
    "githubCopilot",
    "muse",
];

/// Providers with a column of their own in the day and hour table; the rest share one.
const TIME_COLUMNS: usize = 4;

/// Under this width of page, a chart goes below its numbers instead of beside them.
const NARROW_STAGE_W: f32 = 810.0;
const PAGE_PAD_X: f32 = 28.0;
const PAGE_MAX_W: f32 = 1080.0;
/// The numbers beside a chart, and the space between the two.
const HERO_SUMMARY_W: f32 = 276.0;
const HERO_GAP: f32 = 28.0;

/// How wide the page's content is.
fn page_w(stage_w: f32) -> f32 {
    (stage_w - 2.0 * PAGE_PAD_X).clamp(0.0, PAGE_MAX_W)
}

/// How wide the chart at the top of the page is.
fn hero_chart_w(stage_w: f32) -> f32 {
    let beside = if stage_w < NARROW_STAGE_W { 0.0 } else { HERO_SUMMARY_W + HERO_GAP };
    page_w(stage_w) - beside
}

/// Right-aligned numeric (or header) table cell. A positive `w` pins a fixed column width; `0.0`
/// shares remaining row width equally with sibling columns.
pub(super) fn num_cell(
    w: f32,
    value: impl Into<String>,
    color: Color,
    font: rune::TextStyle,
) -> El {
    let cell = if w > 0.0 {
        row().w(w).shrink_by(0.0)
    } else {
        row().grow(1.0).flex_basis(0.0).min_w(0.0)
    };
    cell.justify_end()
        .child(
            text(value.into())
                .font(font)
                .color(color)
                .font_features([(*b"tnum", 1)])
                .truncate(),
        )
}

pub(super) fn table_divider(strong: bool, k: &Kit) -> El {
    h_rule(k).fill(if strong {
        k.c.border_base
    } else {
        k.c.border_weak.alpha(0.6)
    })
}

fn format_duration(ms: i64) -> String {
    if ms <= 0 {
        return "—".into();
    }
    if ms < 60_000 {
        return "<1m".into();
    }
    let minutes = (ms + 30_000) / 60_000;
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    }
}

fn format_ratio(value: f64) -> String {
    if value < 0.05 {
        "<0.1×".to_owned()
    } else {
        format!("{value:.1}×")
    }
}

pub(crate) fn format_tokens(n: u64) -> String {
    if n < 1_000 {
        return group_digits(n);
    }
    let units = ["K", "M", "B", "T"];
    let mut scaled = n as f64 / 1_000.0;
    let mut unit = 0usize;
    while scaled >= 999.95 && unit + 1 < units.len() {
        scaled /= 1_000.0;
        unit += 1;
    }
    if scaled >= 100.0 {
        format!("{scaled:.0}{}", units[unit])
    } else if scaled >= 10.0 {
        format!("{scaled:.1}{}", units[unit])
    } else {
        format!("{scaled:.2}{}", units[unit])
    }
}

fn format_tokens_f64(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "0".to_owned();
    }
    format_tokens(v.round() as u64)
}

pub(crate) fn format_usd(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "$0.00".to_owned();
    }
    let cents = (v * 100.0).round() as u64;
    let dollars = cents / 100;
    let rem = cents % 100;
    format!("${}.{rem:02}", group_digits(dollars))
}

fn format_usd_axis(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "0".to_owned();
    }
    if v >= 10.0 && (v - v.round()).abs() < 1e-4 {
        format!("${}", group_digits(v.round() as u64))
    } else {
        format_usd(v)
    }
}

fn format_percent(fraction: f64) -> String {
    if !fraction.is_finite() || fraction <= 0.0 {
        return "0%".to_owned();
    }
    let pct = fraction * 100.0;
    if pct < 0.5 {
        "<1%".to_owned()
    } else if pct >= 10.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

#[derive(Clone, Debug, Default)]
struct ProviderTotals {
    provider: String,
    cost_usd: f64,
    total_tokens: u64,
    sessions: u64,
    cost_share: f64,
    token_share: f64,
}

#[derive(Clone, Debug, Default)]
struct ModelTotals {
    provider: String,
    model: String,
    cost_usd: f64,
    total_tokens: u64,
    records: u64,
    unpriced_records: u64,
    cost_share: f64,
    token_share: f64,
}

impl ModelTotals {
    fn is_cost_unknown(&self) -> bool {
        self.records > 0 && self.unpriced_records >= self.records
    }
}

#[derive(Clone, Debug, Default)]
struct PeriodColumn {
    key: String,
    by_provider: HashMap<String, (f64, u64)>, // (cost_usd, total_tokens)
    total_cost: f64,
    total_tokens: u64,
}

#[derive(Clone, Debug, Default)]
struct CategoryCostSummary {
    input: f64,
    cache_read: f64,
    cache_write: f64,
    output: f64,
    unsplit: f64,
}

#[derive(Clone, Debug, Default)]
struct SpeedCostSummary {
    standard: f64,
    fast: f64,
    ultrafast: f64,
    premium: f64,
}

#[derive(Default)]
struct MergedUsageView {
    total_cost: f64,
    t3_cost_usd: f64,
    total_tokens: u64,
    tokens: UsageTokenTotals,
    cache_savings_usd: f64,
    sessions: u64,
    all_providers: Vec<String>,
    providers: Vec<ProviderTotals>,
    models: Vec<ModelTotals>,
    periods: Vec<PeriodColumn>,
    category_cost: CategoryCostSummary,
    speed_cost: SpeedCostSummary,
    hourly: bool,
}

impl MergedUsageView {
    /// What a sum of these costs leaves out, if it isn't all of them.
    fn priced_only(&self) -> Option<String> {
        let is_partial = self.models.iter().any(|m| m.unpriced_records > 0);
        match self.models.iter().filter(|m| m.is_cost_unknown()).count() {
            0 => is_partial.then(|| "Priced only".to_owned()),
            n => Some(format!("Priced only · {n} unpriced")),
        }
    }

    /// The cost, unless no model has a price: then it isn't $0.00 but unknown.
    fn known_cost(&self, provider: Option<&str>, cost: f64) -> Option<f64> {
        let mut models =
            self.models.iter().filter(|m| provider.is_none_or(|p| m.provider == p)).peekable();
        let unknown = models.peek().is_some() && models.all(ModelTotals::is_cost_unknown);
        (!unknown).then_some(cost)
    }

    fn unpriced_models_of(&self, provider: &str) -> usize {
        self.models.iter().filter(|m| m.provider == provider && m.is_cost_unknown()).count()
    }
}

fn format_known_usd(cost: Option<f64>) -> String {
    cost.map_or_else(|| "—".to_owned(), format_usd)
}

fn provider_sort_rank(provider: &str) -> usize {
    PROVIDER_ORDER
        .iter()
        .position(|p| p.eq_ignore_ascii_case(provider))
        .unwrap_or(PROVIDER_ORDER.len())
}

fn usage_merge_key(
    summary: &UsageSummary,
    hidden: &HashSet<String>,
    is_tokens: bool,
    hourly: bool,
    times: Option<(&str, &str)>,
) -> u64 {
    let mut h = FastHasher::new();
    (is_tokens, hourly, times).hash(&mut h);
    (&summary.since_day, &summary.until_day, summary.buckets.len()).hash(&mut h);
    hash_unordered(hidden.len(), hidden, &mut h, |p, ph| p.hash(ph));
    for b in &summary.buckets {
        (&b.day, &b.hour_start, &b.provider, &b.model, &b.source_path, &b.cost_source).hash(&mut h);
        (
            b.totals.total_tokens(),
            b.totals.output_tokens,
            b.totals.cached_input_tokens,
            b.totals.uncached_input_tokens,
            b.totals.cache_creation_tokens,
            b.totals.reasoning_tokens,
            b.records,
            b.unpriced_records,
            b.unpriced_tokens,
            b.sessions,
        )
            .hash(&mut h);
        (
            b.cost_usd.to_bits(),
            b.t3_cost_usd.map(f64::to_bits),
            b.cache_savings_usd.to_bits(),
            b.fast_cost_usd.map(f64::to_bits),
            b.ultrafast_cost_usd.map(f64::to_bits),
            b.speed_premium_usd.map(f64::to_bits),
        )
            .hash(&mut h);
        if let Some(cat) = &b.category_cost_usd {
            (
                cat.input.to_bits(),
                cat.cache_read.to_bits(),
                cat.cache_write.to_bits(),
                cat.output.to_bits(),
            )
                .hash(&mut h);
        }
    }
    h.finish()
}

fn merge_usage(s: &AppState) -> (u64, Rc<MergedUsageView>) {
    thread_local! {
        static CACHE: RefCell<Option<(u64, Rc<MergedUsageView>)>> = const { RefCell::new(None) };
    }
    let bounds = &s.usage_bounds;
    let is_tokens = s.usage_metric == UsageMetric::Tokens;
    let hourly = s.usage_shown_window().is_hourly();
    let times = bounds.since_time.as_deref().zip(bounds.until_time.as_deref());
    let key = usage_merge_key(&s.usage_summary, &s.usage_hidden_providers, is_tokens, hourly, times);
    if let Some(hit) = CACHE.with(|c| {
        c.borrow()
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| Rc::clone(v))
    }) {
        return (key, hit);
    }
    let merged = Rc::new(merge_summary(
        &s.usage_summary,
        &s.usage_hidden_providers,
        is_tokens,
        hourly,
        times,
    ));
    CACHE.with(|c| *c.borrow_mut() = Some((key, Rc::clone(&merged))));
    (key, merged)
}

/// When the hour of a bucket starts. Servers write it with milliseconds, and the hours the app
/// counts have none, so only the time itself tells whether two are the same.
fn hour_start_secs(bucket: &UsageBucket) -> Option<i64> {
    parse_iso8601_utc_secs(bucket.hour_start.as_deref()?)
}

/// The hours between `times`, or between the first and last bucket without them. They start at the
/// same minute as the ones in `buckets`: these can have been read a few minutes before the range
/// was last moved to now.
fn hours_like_buckets(buckets: &[UsageBucket], times: Option<(&str, &str)>) -> Vec<String> {
    let starts = || buckets.iter().filter_map(hour_start_secs);
    let (Some(first), Some(last)) = (starts().min(), starts().max()) else {
        return Vec::new();
    };
    let (since, until) = times
        .and_then(|(since, until)| {
            parse_iso8601_utc_secs(since).zip(parse_iso8601_utc_secs(until))
        })
        .unwrap_or((first, last + 3600));
    let late = (since - first).rem_euclid(3600);
    enumerate_hour_starts(
        &iso8601_utc_from_epoch_secs(since - late),
        &iso8601_utc_from_epoch_secs(until - late),
    )
}

fn merge_summary(
    summary: &UsageSummary,
    hidden: &HashSet<String>,
    is_tokens: bool,
    hourly: bool,
    times: Option<(&str, &str)>,
) -> MergedUsageView {
    let hourly = hourly
        && summary
            .buckets
            .iter()
            .any(|b| b.hour_start.as_deref().is_some_and(|h| !h.is_empty()));

    let mut all_provider_set: Vec<String> = Vec::new();
    for b in &summary.buckets {
        if !b.provider.is_empty() && !all_provider_set.contains(&b.provider) {
            all_provider_set.push(b.provider.clone());
        }
    }
    all_provider_set.sort_by_key(|p| provider_sort_rank(p));

    let visible_buckets: Vec<&UsageBucket> = summary
        .buckets
        .iter()
        .filter(|b| !hidden.contains(&b.provider))
        .collect();

    let mut total_cost = 0.0f64;
    let mut t3_cost_usd = 0.0f64;
    let mut cache_savings_usd = 0.0f64;
    let mut tokens = UsageTokenTotals::default();
    let mut cat = CategoryCostSummary::default();
    let mut speed = SpeedCostSummary::default();

    let mut by_provider: HashMap<String, (f64, u64, u64)> = HashMap::new();
    let mut by_model: HashMap<(String, String), ModelTotals> = HashMap::new();
    let mut by_period: BTreeMap<String, PeriodColumn> = BTreeMap::new();

    // Seed continuous timeline periods so gaps render cleanly at zero like Electron.
    if hourly {
        for h in hours_like_buckets(&summary.buckets, times) {
            by_period.entry(h.clone()).or_insert_with(|| PeriodColumn {
                key: h,
                ..Default::default()
            });
        }
    } else if !summary.since_day.is_empty() && !summary.until_day.is_empty() {
        for day in enumerate_days(&summary.since_day, &summary.until_day) {
            by_period.entry(day.clone()).or_insert_with(|| PeriodColumn {
                key: day,
                ..Default::default()
            });
        }
    }

    for b in &visible_buckets {
        let bt = b.totals.total_tokens();
        total_cost += b.cost_usd;
        t3_cost_usd += b.t3_cost_usd.unwrap_or(0.0);
        cache_savings_usd += b.cache_savings_usd;
        tokens.uncached_input_tokens += b.totals.uncached_input_tokens;
        tokens.cached_input_tokens += b.totals.cached_input_tokens;
        tokens.cache_creation_tokens += b.totals.cache_creation_tokens;
        tokens.output_tokens += b.totals.output_tokens;
        tokens.reasoning_tokens += b.totals.reasoning_tokens;

        if let Some(cc) = b.category_cost_usd.as_ref() {
            cat.input += cc.input;
            cat.cache_read += cc.cache_read;
            cat.cache_write += cc.cache_write;
            cat.output += cc.output;
            let split = cc.input + cc.cache_read + cc.cache_write + cc.output;
            if b.cost_usd > split + 1e-4 {
                cat.unsplit += b.cost_usd - split;
            }
        } else if b.cost_usd > 0.0 {
            cat.unsplit += b.cost_usd;
        }

        let fast = b.fast_cost_usd.unwrap_or(0.0);
        let ultrafast = b.ultrafast_cost_usd.unwrap_or(0.0);
        speed.fast += fast;
        speed.ultrafast += ultrafast;
        speed.standard += (b.cost_usd - fast - ultrafast).max(0.0);
        speed.premium += b.speed_premium_usd.unwrap_or(0.0);

        let p_entry = by_provider.entry(b.provider.clone()).or_default();
        p_entry.0 += b.cost_usd;
        p_entry.1 += bt;
        p_entry.2 += b.sessions;

        let m_entry = by_model
            .entry((b.provider.clone(), b.model.clone()))
            .or_insert_with(|| ModelTotals {
                provider: b.provider.clone(),
                model: b.model.clone(),
                ..Default::default()
            });
        m_entry.cost_usd += b.cost_usd;
        m_entry.total_tokens += bt;
        m_entry.records += b.records;
        m_entry.unpriced_records += b.unpriced_records;

        let period_key = if hourly {
            hour_start_secs(b).map_or_else(|| b.day.clone(), iso8601_utc_from_epoch_secs)
        } else {
            b.day.clone()
        };
        if !period_key.is_empty() {
            let col = by_period
                .entry(period_key.clone())
                .or_insert_with(|| PeriodColumn {
                    key: period_key,
                    ..Default::default()
                });
            col.total_cost += b.cost_usd;
            col.total_tokens += bt;
            let pe = col.by_provider.entry(b.provider.clone()).or_default();
            pe.0 += b.cost_usd;
            pe.1 += bt;
        }
    }

    // Prefer deduplicated `sources[].distinct_sessions` per provider when reported by server.
    let mut distinct_sessions_by_provider: HashMap<String, u64> = HashMap::new();
    for src in &summary.sources {
        if !hidden.contains(&src.fingerprint.provider) && src.distinct_sessions > 0
        {
            *distinct_sessions_by_provider
                .entry(src.fingerprint.provider.clone())
                .or_default() += src.distinct_sessions;
        }
    }

    let total_tokens = tokens.total_tokens();
    let mut providers: Vec<ProviderTotals> = by_provider
        .into_iter()
        .map(|(provider, (cost, toks, bucket_sessions))| {
            let sessions = distinct_sessions_by_provider
                .get(&provider)
                .copied()
                .unwrap_or(bucket_sessions);
            ProviderTotals {
                provider,
                cost_usd: cost,
                total_tokens: toks,
                sessions,
                cost_share: if total_cost > 0.0 {
                    cost / total_cost
                } else {
                    0.0
                },
                token_share: if total_tokens > 0 {
                    toks as f64 / total_tokens as f64
                } else {
                    0.0
                },
            }
        })
        .collect();

    providers.sort_by(|a, b| {
        if is_tokens {
            b.total_tokens.cmp(&a.total_tokens)
        } else {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
        }
    });

    let sessions: u64 = providers.iter().map(|p| p.sessions).sum();

    let mut models: Vec<ModelTotals> = by_model
        .into_values()
        .map(|mut m| {
            m.cost_share = if total_cost > 0.0 {
                m.cost_usd / total_cost
            } else {
                0.0
            };
            m.token_share = if total_tokens > 0 {
                m.total_tokens as f64 / total_tokens as f64
            } else {
                0.0
            };
            m
        })
        .collect();

    models.sort_by(|a, b| {
        if is_tokens {
            b.total_tokens.cmp(&a.total_tokens).then_with(|| {
                b.cost_usd
                    .partial_cmp(&a.cost_usd)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        } else {
            b.cost_usd
                .partial_cmp(&a.cost_usd)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.total_tokens.cmp(&a.total_tokens))
        }
        .then_with(|| a.model.cmp(&b.model))
        .then_with(|| a.provider.cmp(&b.provider))
    });

    let periods: Vec<PeriodColumn> = by_period.into_values().collect();

    MergedUsageView {
        total_cost,
        t3_cost_usd,
        total_tokens,
        tokens,
        cache_savings_usd,
        sessions,
        all_providers: all_provider_set,
        providers,
        models,
        periods,
        category_cost: cat,
        speed_cost: speed,
        hourly,
    }
}

fn render_provider_chart(
    s: &AppState,
    merged: &MergedUsageView,
    chart_w: f32,
    dark: bool,
    k: &Kit,
) -> El {
    let is_tokens = s.usage_metric == UsageMetric::Tokens;
    let offset_secs = local_utc_offset_secs();

    let period_value = |col: &PeriodColumn, provider: &str| -> f64 {
        let Some(&(cost, toks)) = col.by_provider.get(provider) else {
            return 0.0;
        };
        if is_tokens { toks as f64 } else { cost }
    };

    let format_period = |key: &str| -> String {
        if merged.hourly {
            format_hour_short(key, offset_secs)
        } else {
            format_day_short(key)
        }
    };

    let chart_title = match (merged.hourly, is_tokens) {
        (true, true) => "Hourly processed tokens",
        (true, false) => "Hourly cost",
        (false, true) => "Daily processed tokens",
        (false, false) => "Daily cost",
    };

    let series: Vec<ChartSeries> = merged
        .providers
        .iter()
        .map(|p| ChartSeries {
            name: provider_display_name(&p.provider).to_owned(),
            color: provider_chart_color(&p.provider, dark),
            values: merged.periods.iter().map(|col| period_value(col, &p.provider)).collect(),
        })
        .collect();

    let labels = merged.periods.iter().map(|p| format_period(&p.key)).collect();
    render_chart(s, chart_title, labels, series, chart_w, k)
}

fn set_usage_hover(s: &mut AppState, idx: Option<usize>) -> bool {
    if s.usage_chart_hover_idx != idx {
        s.usage_chart_hover_idx = idx;
        true
    } else {
        false
    }
}

fn render_chart(
    s: &AppState,
    chart_title: &'static str,
    labels: Vec<String>,
    series: Vec<ChartSeries>,
    chart_w: f32,
    k: &Kit,
) -> El {
    let hours = s.usage_metric == UsageMetric::Activity;
    type Formatter = fn(f64) -> String;
    let (min_step, format_value, format_axis): (f64, Formatter, Formatter) = match s.usage_metric {
        UsageMetric::Tokens => (1.0, format_tokens_f64, format_tokens_f64),
        UsageMetric::Activity => (1.0 / 60.0, activity::hours, activity::axis),
        _ => (0.01, format_usd, format_usd_axis),
    };
    // Room for the date and the total comes first, then as many names as still fit.
    let max_named = (((chart_w - 380.0) / 125.0).floor().max(1.0) as usize).min(4);
    let show_total = !hours && series.len() > 1 && chart_w >= 520.0;
    let axis_w = 54.0;
    let axis_gap = 8.0;
    let plot_w = (chart_w - axis_w - axis_gap).max(0.0);
    let show_all_dates =
        !labels.is_empty() && labels.len() <= 7 && (plot_w / labels.len() as f32) >= 50.0;
    render_bar_chart(
        BarChart {
            title: chart_title,
            x_labels: labels,
            readout_labels: None,
            series,
            layout: if hours {
                BarLayout::Grouped
            } else {
                BarLayout::Stacked
            },
            plot_h: PLOT_H,
            tick_count: 4,
            min_step,
            format_value,
            format_axis,
            hover_idx: s.usage_chart_hover_idx,
            on_hover: set_usage_hover,
            canvas_key: "usage-chart-canvas",
            readout_key: "usage-chart-readout",
            y_tick_key_prefix: Some("usage-y-tick"),
            a11y_label: None,
            axis_w,
            axis_gap,
            x_axis: XAxisMode::Endpoints {
                first_key: "usage-x-first",
                mid_key: "usage-x-mid",
                last_key: "usage-x-last",
                show_all: show_all_dates,
            },
            readout: ReadoutStyle::Pill {
                max_named,
                always_all: hours,
                show_total,
            },
        },
        k,
    )
}

fn render_share_bar(
    title: &'static str,
    segments: &[(&'static str, f64, Color)],
    format_fn: fn(f64) -> String,
    aside: Option<String>,
    k: &Kit,
) -> Option<El> {
    let c = &k.c;
    let visible: Vec<(&'static str, f64, Color)> =
        segments.iter().copied().filter(|(_, v, _)| *v > 0.0).collect();
    let total: f64 = visible.iter().map(|(_, v, _)| *v).sum();
    if total <= 0.0 {
        return None;
    }

    let mut hdr = row().w_full().center_y().child(
        text(title)
            .font(k.ty.ui_medium)
            .color(c.text_base),
    );
    hdr = hdr.child(el().grow(1.0));
    if let Some(aside_text) = aside {
        hdr = hdr.child(faint_meta(aside_text, k));
    }

    let mut track = row().w_full().h(8.0).gap(2.0);
    let last_idx = visible.len().saturating_sub(1);
    for (idx, &(_, value, color)) in visible.iter().enumerate() {
        let share = ((value / total) * 100.0) as f32;
        let radius = if visible.len() == 1 || idx == 0 || idx == last_idx {
            4.0
        } else {
            2.0
        };
        track = track.child(
            el().grow(share.max(0.5))
                .shrink()
                .min_w(4.0)
                .h(8.0)
                .radius(radius)
                .fill(color),
        );
    }

    let mut legend = row().w_full().gap(14.0).flex_wrap();
    for &(label, value, color) in &visible {
        legend = legend.child(
            row()
                .gap(6.0)
                .center_y()
                .child(el().size(8.0, 8.0).radius(2.0).fill(color))
                .child(text(label).font(meta_font(k)).color(c.text_muted))
                .child(num(format_fn(value), meta_medium_font(k), c.text_base)),
        );
    }

    Some(
        col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(10.0)
            .child(hdr)
            .child(track)
            .child(legend),
    )
}

fn minimal_metric(label: &'static str, value: String, k: &Kit) -> El {
    let c = &k.c;
    let val_font = TextStyle {
        size: 18.0,
        weight: 600.0,
        line_height: 24.0,
        tracking: -0.2,
        ..k.ty.body_medium
    };
    col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(4.0)
        .child(text(label).font(meta_font(k)).color(c.text_muted))
        .child(num(value, val_font, c.text_strong))
}

/// Fills the page when there is nothing to show because it couldn't load.
fn load_failed(
    key: &'static str,
    title: impl Into<String>,
    error: &str,
    retry: fn(&mut AppState),
    k: &Kit,
) -> El {
    centered_status(
        None,
        title,
        Some(error),
        Some(
            row().pt(4.0).child(
                small_button("usage-retry", "Try again", ButtonVariant::Outline)
                    .icon(&ICON_REFRESH)
                    .on_press(retry)
                    .build(k),
            ),
        ),
        k,
    )
    .key(key)
    .py(56.0)
}

/// Goes above numbers that are still right but couldn't be brought up to date.
fn refresh_failed(error: &str, k: &Kit) -> El {
    text(format!("These numbers may be out of date. {error}"))
        .key("usage-refresh-error")
        .font(k.ty.small)
        .color(k.c.danger.fg)
        .wrap()
}

fn render_limits_section(s: &AppState, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let providers_with_limits: Vec<&ServerProvider> = s
        .providers
        .iter()
        .filter(|p| {
            p.usage_limits
                .as_ref()
                .is_some_and(|limits| !limits.windows.is_empty())
        })
        .collect();

    if let Some(error) = s.limits_error.as_deref().filter(|_| providers_with_limits.is_empty()) {
        return load_failed(
            "usage-limits-error",
            "Couldn’t load your limits",
            error,
            AppState::refresh_provider_limits,
            k,
        );
    }
    if s.limits_loading && providers_with_limits.is_empty() {
        return centered_status(
            Some(loading_spinner(15.0, c.text_muted)),
            "Asking your providers for their limits…",
            None,
            None,
            k,
        )
        .key("usage-limits-loading")
        .py(56.0);
    }
    if providers_with_limits.is_empty() {
        return centered_status(
            Some(icon(&ICON_GAUGE, 24.0).color(c.text_faint)),
            "No limits to show",
            Some("Refresh to ask your providers how much of each limit is left."),
            Some(row().pt(6.0).child(refresh_text_button(
                "limits-empty-refresh",
                "Refresh limits",
                "Refreshing limits…",
                s.is_refresh_spinning(RefreshTarget::Usage),
                false,
                true,
                |s: &mut AppState| s.refresh_provider_limits(),
                k,
            ))),
            k,
        )
        .key("usage-limits-empty")
        .py(56.0);
    }

    let now_secs = epoch_secs_now().div_euclid(60) * 60;
    let mut list = col().key("usage-limits-list").w_full().gap(20.0);
    if let Some(error) = s.limits_error.as_deref() {
        list = list.child(refresh_failed(error, k));
    }

    if s.limits_view_mode == LimitsViewMode::Burndown {
        for (idx, prov) in providers_with_limits.iter().enumerate() {
            let Some(limits) = prov.usage_limits.as_ref() else {
                continue;
            };
            list = list.child(burndown::render_burndown_card(
                s,
                prov,
                &limits.windows,
                now_secs,
                idx == 0,
                dark,
                k,
            ));
        }
        return list.child(
            meta_text(
                "The dashed line is even pace from 100% down to reset. Staying above it means reserve left to use before reset; dipping below projects running out early.",
                k,
            )
            .wrap(),
        );
    }

    for (idx, prov) in providers_with_limits.iter().enumerate() {
        let Some(limits) = prov.usage_limits.as_ref() else {
            continue;
        };
        let driver_key = if prov.driver.is_empty() {
            prov.instance_id.as_str()
        } else {
            prov.driver.as_str()
        };
        let color = provider_chart_color(driver_key, dark);
        let label = prov
            .display_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| provider_display_name(driver_key))
            .to_owned();

        let mut hdr = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(provider_badge_mark(driver_key, 18.0, dark, k))
            .child(text(label).font(k.ty.body_medium).color(c.text_base))
            .child(el().grow(1.0));
        if idx == 0 {
            hdr = hdr.child(burndown::render_limits_mode_toggle(s.limits_view_mode, k));
        }

        let mut card = col()
            .key(format!("limit-provider/{}", prov.instance_id))
            .w_full()
            .px(16.0)
            .py(16.0)
            .gap(14.0)
            .radius(12.0)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(hdr);

        for win in &limits.windows {
            card = card.child(render_limit_window_row(win, color, now_secs, k));
        }
        list = list.child(card);
    }

    list.child(meta_text(
        "The mark on a bar is how much of its time is left. A bar that stops before the mark is on course to run out early.",
        k,
    ).wrap())
}

/// Bar `(fill_frac, time_left_frac)` for a quota limit window: bar fill tracks remaining quota
/// (`1.0` = full, `0.0` = empty) and the pace tick marks the fraction of window time left.
pub(crate) fn limit_bar_fracs(
    win: &ServerProviderUsageWindow,
    now_secs: i64,
) -> (f32, Option<f32>) {
    let remaining_pct = (100.0 - win.used_percent).clamp(0.0, 100.0);
    let pace_left_frac = win
        .resets_at
        .as_deref()
        .and_then(parse_iso8601_utc_secs)
        .and_then(|reset| {
            let dur_secs = (win.window_duration_mins? as i64) * 60;
            if dur_secs <= 0 {
                return None;
            }
            let left = (reset - now_secs).clamp(0, dur_secs);
            Some(left as f32 / dur_secs as f32)
        });
    ((remaining_pct / 100.0) as f32, pace_left_frac)
}

fn render_limit_window_row(
    win: &ServerProviderUsageWindow,
    bar_color: Color,
    now_secs: i64,
    k: &Kit,
) -> El {
    let c = &k.c;
    let remaining_pct = (100.0 - win.used_percent).clamp(0.0, 100.0);
    let (fill_frac, pace_left_frac) = limit_bar_fracs(win, now_secs);
    let resets_label = win
        .resets_at
        .as_deref()
        .and_then(format_resets_in)
        .unwrap_or_default();

    let left_color = match remaining_pct {
        p if p <= 5.0 => c.danger.fg,
        p if p <= 20.0 => c.warning.fg,
        _ => c.text_base,
    };
    let track_bg = c.layer_02;
    let gap_bg = c.layer_01;
    let tick_color = c.text_muted;

    let bar = canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        if w <= 2.0 || h <= 2.0 {
            return shape;
        }
        let r = h * 0.5;
        shape = shape.rounded_rect([0.0, 0.0, w, h], r, track_bg);
        let fill_w = (w * fill_frac).clamp(0.0, w);
        if fill_w >= 2.0 {
            shape = shape.rounded_rect([0.0, 0.0, fill_w, h], r, bar_color);
        }
        if let Some(pace) = pace_left_frac {
            let px = (w * pace).clamp(4.0, w - 4.0);
            // Cut a crisp card-background slot around the pace marker so it stays clear on bright bars.
            shape = shape.rect([px - 3.0, 0.0, 6.0, h], gap_bg);
            shape = shape.segment([px, 0.0], [px, h], 2.0, LineCap::Round, tick_color);
        }
        shape
    })
    .w_full()
    .h(8.0);

    col()
        .key(format!("limit-win/{}", win.id))
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(win.label.clone()).font(k.ty.ui).color(c.text_base))
                .children((win.overage_allowed == Some(true)).then(|| {
                    row()
                        .key(format!("limit-overage/{}", win.id))
                        .h(18.0)
                        .px(6.0)
                        .radius(999.0)
                        .center_y()
                        .fill(c.layer_02)
                        .border(1.0, c.border_weak)
                        .child(
                            text("Overage allowed")
                                .font(meta_font(k))
                                .color(c.text_muted),
                        )
                }))
                .child(el().grow(1.0))
                .child(faint_meta(resets_label, k))
                .child(num(
                    format!("{remaining_pct:.0}% left"),
                    meta_medium_font(k),
                    left_color,
                )),
        )
        .child(bar)
}

/// A range as it reads within a sentence.
fn window_name(window: UsageWindow) -> &'static str {
    match window {
        UsageWindow::Past24h => "the past 24 hours",
        UsageWindow::Days7 => "7 days",
        UsageWindow::Days30 => "30 days",
        UsageWindow::Days90 => "90 days",
    }
}

pub fn usage_workspace(s: &AppState, stage_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let showing_limits = s.usage_metric == UsageMetric::Limits;
    let showing_activity = s.usage_metric == UsageMetric::Activity;
    let is_tokens = s.usage_metric == UsageMetric::Tokens;
    let load = s.usage_load();
    let has_numbers = matches!(load, UsageLoad::Ready { .. } | UsageLoad::Stale(_));
    let (merged_key, merged) = if showing_activity || showing_limits || !has_numbers {
        (0u64, Rc::new(MergedUsageView::default()))
    } else {
        merge_usage(s)
    };
    let offset_secs = local_utc_offset_secs();

    let days = |since: &str, until: &str| {
        format!("{} to {}", format_day_short(since), format_day_short(until))
    };
    let is_current = matches!(load, UsageLoad::Ready { .. });
    let window_range = if showing_activity || !is_current {
        if s.usage_window.is_hourly() || s.usage_bounds.since_day.is_empty() {
            s.usage_window.label().to_owned()
        } else {
            days(&s.usage_bounds.since_day, &s.usage_bounds.until_day)
        }
    } else if s.usage_summary.since_day.is_empty() {
        s.usage_window.label().to_owned()
    } else if merged.hourly {
        "Past 24h".to_owned()
    } else {
        days(&s.usage_summary.since_day, &s.usage_summary.until_day)
    };

    // Electron-style top header bar: breadcrumb + range + period segmented + metric segmented + refresh.
    let mut header = row()
        .key("usage-header")
        .w_full()
        .px(20.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .fill(c.bg_deep)
        .child(
            text(s.environment.label.clone())
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .shrink()
                .min_w(0.0)
                .truncate()
                .help_when_truncated(s.environment.label.clone()),
        );

    // The controls keep their width. The date range gives way before the workspace's name is cut,
    // and then the recap & period controls drop to a clean second line.
    let show_recaps = s.can("orchestration:read");
    let recaps_w = if show_recaps { 220.0 } else { 0.0 };
    let header_controls_w: f32 = if showing_limits { 300.0 + recaps_w } else { 705.0 + recaps_w };
    const HEADER_RANGE_W: f32 = 125.0;
    let label_w = (s.environment.label.chars().count() as f32 * 8.0).min(260.0);
    let wrap_header = stage_w < header_controls_w + label_w;
    let loading_badge = || {
        row()
            .key("usage-loading-indicator")
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .child(loading_spinner(12.0, c.text_accent))
            .child(
                text("Loading…")
                    .font(meta_font(k))
                    .color(c.text_muted)
                    .nowrap(),
            )
    };
    let recap_group = || {
        row()
            .key("usage-recap-actions")
            .gap(6.0)
            .center_y()
            .shrink_by(0.0)
            .child(recaps::buttons(true, "usage", k))
    };
    if !showing_limits && stage_w >= header_controls_w + label_w + HEADER_RANGE_W {
        header = header
            .child(text("·").font(k.ty.ui).color(c.text_faint))
            .child(
                text(window_range.clone())
                    .key("usage-range")
                    .font(meta_font(k))
                    .color(c.text_faint)
                    .shrink_by(0.0)
                    .nowrap(),
            );
        if s.usage_loading {
            header = header.child(loading_badge());
        }
    } else if !showing_limits && s.usage_loading {
        // Keep the loading indicator in the non-wrapping top header row so toggling
        // `usage_loading` never wraps the secondary header row onto an extra line.
        header = header.child(loading_badge());
    }

    header = header.child(el().grow(1.0));

    let window_toggle = || {
        segmented(
            "usage-window-toggle",
            &[
                ("usage-win-24h", "Past 24h", UsageWindow::Past24h),
                ("usage-win-7d", "7 days", UsageWindow::Days7),
                ("usage-win-30d", "30 days", UsageWindow::Days30),
                ("usage-win-90d", "90 days", UsageWindow::Days90),
            ],
            s.usage_window,
            |s: &mut AppState, v, _| s.set_usage_window(v),
            k,
        )
    };
    if !wrap_header {
        if show_recaps {
            header = header
                .child(recap_group())
                .child(v_hairline(k).key("usage-recap-div").h(16.0).shrink_by(0.0));
        }
        if !showing_limits {
            header = header.child(window_toggle());
        }
    }

    let show_wrapped = s.bridge.is_none()
        || s.environment.capabilities.wrapped_history == Some(true)
        || s.wrapped_history.is_some();
    header = header
        .child(segmented(
            "usage-metric-toggle",
            &[
                ("usage-metric-cost", "Cost", UsageMetric::Cost),
                ("usage-metric-tokens", "Tokens", UsageMetric::Tokens),
                ("usage-metric-activity", "Activity", UsageMetric::Activity),
                ("usage-metric-limits", "Limits", UsageMetric::Limits),
            ],
            s.usage_metric,
            |s: &mut AppState, v, _| s.set_usage_metric(v),
            k,
        ))
        .children(show_wrapped.then(|| {
            small_button("usage-open-wrapped", "Year in review", ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.open_wrapped_modal())
                .build(k)
        }))
        .child(refresh_icon_button(
            "usage-refresh",
            if showing_limits {
                "Refresh limits"
            } else {
                "Refresh usage"
            },
            if showing_limits {
                "Refreshing limits…"
            } else {
                "Refreshing usage…"
            },
            s.is_refresh_spinning(RefreshTarget::Usage),
            |s: &mut AppState| s.refresh_usage_summary_fresh(),
            k,
        ));

    if wrap_header && (!showing_limits || show_recaps) {
        header = col().w_full().child(header).child(
            row()
                .w_full()
                .px(20.0)
                .pb(10.0)
                .gap(10.0)
                .center_y()
                .flex_wrap()
                .children((!showing_limits).then(|| {
                    text(window_range)
                        .key("usage-range")
                        .font(meta_font(k))
                        .color(c.text_faint)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                }))
                .child(el().grow(1.0))
                .children(show_recaps.then(recap_group))
                .children((!showing_limits).then(window_toggle)),
        );
    }

    let narrow = stage_w < NARROW_STAGE_W;
    let content_w = page_w(stage_w);
    let mut content = col().w_full().max_w(PAGE_MAX_W).gap(26.0);
    let refresh_error = match load {
        UsageLoad::Ready { refresh_error } => refresh_error,
        _ => None,
    };

    // Compact provider filter pills when multiple providers exist in this window.
    if !showing_limits && !showing_activity && merged.all_providers.len() > 1 {
        let mut filter_row = row().key("usage-provider-filters").w_full().gap(6.0).flex_wrap();
        for prov in &merged.all_providers {
            let hidden = s.usage_hidden_providers.contains(prov);
            let p_toggle = prov.clone();
            let color = provider_chart_color(prov, dark);
            let dot = if hidden {
                el().size(7.0, 7.0)
                    .radius(3.5)
                    .fill(Color::TRANSPARENT)
                    .border(1.25, c.border_strong.alpha(0.65))
            } else {
                el().size(7.0, 7.0).radius(3.5).fill(color)
            };
            let mut pill = row()
                .key(format!("usage-filter-{prov}"))
                .role("button")
                .label(format!("Toggle {}", provider_display_name(prov)))
                .a11y_selected(!hidden)
                .px(10.0)
                .py(4.0)
                .gap(6.0)
                .radius(999.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(if hidden { c.layer_01 } else { c.layer_03 })
                .fill(if hidden {
                    Color::TRANSPARENT
                } else if dark {
                    c.layer_02
                } else {
                    c.layer_01
                })
                .border(
                    1.0,
                    if hidden {
                        c.border_muted
                    } else {
                        c.border_base
                    },
                )
                .on_press(move |s: &mut AppState| s.toggle_usage_provider(&p_toggle))
                .child(dot)
                .child(
                    text(provider_display_name(prov))
                        .font(if hidden {
                            meta_font(k)
                        } else {
                            meta_medium_font(k)
                        })
                        .color(if hidden {
                            c.text_faint.alpha(0.75)
                        } else {
                            c.text_strong
                        }),
                );
            if !hidden && !dark {
                pill = elevate_raised(pill, k);
            }
            filter_row = filter_row.child(pill);
        }
        content = content.child(filter_row);
    }

    if showing_limits {
        content = content.child(render_limits_section(s, dark, k));
    } else if showing_activity {
        content = content.child(activity::view(s, stage_w, dark, k));
    } else if let UsageLoad::Failed(error) = load {
        content = content.child(load_failed(
            "usage-error",
            format!("Couldn’t load usage for {}", window_name(s.usage_window)),
            error,
            AppState::refresh_usage_summary_fresh,
            k,
        ));
    } else if load == UsageLoad::Loading {
        content = content.child(
            centered_status(
                Some(loading_spinner(15.0, c.text_muted)),
                "Loading usage…",
                Some("Reading token and cost totals from the connected server."),
                None,
                k,
            )
            .key("usage-loading")
            .py(56.0),
        );
    } else if s.usage_summary.buckets.is_empty() && is_current {
        content = content.children(refresh_error.map(|error| refresh_failed(error, k)));
        content = content.child(
            centered_status(
                None,
                "Nothing used in this period",
                Some("Refresh to look for new sessions on the server."),
                Some(row().pt(4.0).child(refresh_text_button(
                    "usage-empty-refresh",
                    "Refresh usage",
                    "Refreshing usage…",
                    s.is_refresh_spinning(RefreshTarget::Usage),
                    false,
                    true,
                    |s: &mut AppState| s.refresh_usage_summary_fresh(),
                    k,
                ))),
                k,
            )
            .py(56.0),
        );
    } else {
        content = content.children(refresh_error.map(|error| refresh_failed(error, k)));
        // 1. Hero 2-column section: Left total + ranked providers | Right GPU stacked bar chart.
        let priced_only = merged.priced_only();
        let left_col = crate::ui::custom::memo(
            "usage-hero-left",
            (dark, is_tokens, narrow, merged_key),
            || {
                let hero_font = TextStyle {
                    size: 36.0,
                    weight: 600.0,
                    line_height: 42.0,
                    tracking: -0.5,
                    ..k.ty.body_medium
                };
                let hero_value = if is_tokens {
                    format_tokens(merged.total_tokens)
                } else {
                    format_known_usd(merged.known_cost(None, merged.total_cost))
                };
                let session_word = if merged.sessions == 1 {
                    "session"
                } else {
                    "sessions"
                };
                let hero_sub = if is_tokens {
                    format!("{} {session_word}", group_digits(merged.sessions))
                } else {
                    format!(
                        "{} {session_word} · estimated at API prices",
                        group_digits(merged.sessions)
                    )
                };
                let t3_cost_note = (!is_tokens
                    && merged.t3_cost_usd > 0.005
                    && merged.total_cost > merged.t3_cost_usd + 0.005)
                    .then(|| format!("{} in T3 Code", format_usd(merged.t3_cost_usd)));

                let left_col = if narrow {
                    col().w_full().min_w(0.0)
                } else {
                    col().w(HERO_SUMMARY_W)
                };
                let mut left_col = left_col.shrink_by(0.0).gap(18.0).child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(num(hero_value, hero_font, c.text_strong))
                        .child(
                            text(hero_sub)
                                .w_full()
                                .font(small_prose(k))
                                .color(c.text_muted)
                                .font_features([(*b"tnum", 1)])
                                .wrap(),
                        )
                        .children(t3_cost_note.map(|note| {
                            text(note)
                                .w_full()
                                .font(small_prose(k))
                                .color(c.text_muted)
                                .font_features([(*b"tnum", 1)])
                                .wrap()
                        }))
                        .children(priced_only.clone().filter(|_| !is_tokens).map(|note| {
                            text(note)
                                .key("usage-priced-only")
                                .w_full()
                                .font(meta_medium_font(k))
                                .color(c.text_base)
                                .wrap()
                        })),
                );

                let mut prov_list = col().w_full().min_w(0.0).gap(14.0);
                for p in &merged.providers {
                    let p_sessions = if p.sessions == 1 {
                        "1 session".to_owned()
                    } else {
                        format!("{} sessions", group_digits(p.sessions))
                    };
                    let cost = merged.known_cost(Some(&p.provider), p.cost_usd);
                    let right_val = if is_tokens {
                        format_tokens(p.total_tokens)
                    } else {
                        format_known_usd(cost)
                    };
                    let mut subline = Vec::new();
                    if is_tokens {
                        subline.push(format!("{} of tokens", format_percent(p.token_share)));
                        subline.extend(cost.map(format_usd));
                    } else {
                        subline.extend(
                            cost.map(|_| format!("{} of cost", format_percent(p.cost_share))),
                        );
                        subline.push(format!("{} tokens", format_tokens(p.total_tokens)));
                    }
                    subline.extend(match merged.unpriced_models_of(&p.provider) {
                        0 => None,
                        n => Some(format!("{n} unpriced")),
                    });
                    let subline = subline.join(" · ");
                    prov_list = prov_list.child(
                        col()
                            .key(format!("usage-prov/{}", p.provider))
                            .w_full()
                            .min_w(0.0)
                            .gap(3.0)
                            .child(
                                row()
                                    .w_full()
                                    .gap(7.0)
                                    .center_y()
                                    .child(provider_badge_mark(&p.provider, 15.0, dark, k).shrink_by(0.0))
                                    .child(
                                        text(provider_display_name(&p.provider))
                                            .font(k.ty.ui)
                                            .color(c.text_base)
                                            .truncate(),
                                    )
                                    .child(faint_meta(p_sessions, k))
                                    .child(el().grow(1.0))
                                    .child(num(right_val, k.ty.ui_medium, c.text_strong)),
                            )
                            .child(
                                col().w_full().min_w(0.0).pl(22.0).child(
                                    text(subline)
                                        .w_full()
                                        .font(small_prose(k))
                                        .color(c.text_muted)
                                        .font_features([(*b"tnum", 1)])
                                        .wrap(),
                                ),
                            ),
                    );
                }
                left_col = left_col.child(prov_list);
                left_col
            },
        );

        let hero_section = if narrow { col() } else { row() }
            .key("usage-hero")
            .w_full()
            .gap(HERO_GAP)
            .child(left_col)
            .child(render_provider_chart(s, &merged, hero_chart_w(stage_w), dark, k));
        content = content.child(hero_section);

        // 2. Totals 5-column strip matching Electron `UsagePage.tsx`.
        let compact_totals = content_w < 560.0;
        let totals_section = crate::ui::custom::memo(
            "usage-totals",
            (dark, is_tokens, compact_totals, merged_key),
            || {
                col()
                    .w_full()
                    .gap(10.0)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(text("Totals").font(k.ty.ui_medium).color(c.text_base))
                            .child(el().grow(1.0))
                            // The other totals are tokens, which every model has.
                            .children(
                                priced_only
                                    .as_ref()
                                    .map(|note| meta_text(format!("Cache savings: {note}"), k)),
                            ),
                    )
                    .children({
                        let cells = [
                            ("Processed tokens", format_tokens(merged.total_tokens)),
                            ("Cached input", format_tokens(merged.tokens.cached_input_tokens)),
                            ("Uncached input", format_tokens(merged.tokens.uncached_input_tokens)),
                            ("Output", format_tokens(merged.tokens.output_tokens)),
                            (
                                "Cache savings",
                                format_known_usd(merged.known_cost(None, merged.cache_savings_usd)),
                            ),
                        ];
                        let per_line = if compact_totals { 3 } else { cells.len() };
                        let line = |cells: &[(&'static str, String)]| {
                            let blanks = per_line - cells.len();
                            row()
                                .w_full()
                                .gap(20.0)
                                .children(cells.iter().map(|(label, value)| {
                                    minimal_metric(label, value.clone(), k).flex_basis(0.0)
                                }))
                                // Keeps the columns of a short last line under the ones above.
                                .children((0..blanks).map(|_| el().grow(1.0).flex_basis(0.0)))
                        };
                        cells.chunks(per_line).map(line).collect::<Vec<_>>()
                    })
            },
        );
        content = content.child(totals_section);

        // 3. Proportional Share Bars (`Tokens by type` OR `Cost by type` + `Cost by speed`).
        if merged.total_tokens > 0 {
            let has_share = if is_tokens {
                merged.total_tokens > 0
            } else {
                merged.category_cost.input
                    + merged.category_cost.cache_read
                    + merged.category_cost.cache_write
                    + merged.category_cost.output
                    + if merged.category_cost.unsplit >= 0.005 {
                        merged.category_cost.unsplit
                    } else {
                        0.0
                    }
                    > 0.0
                    || merged.speed_cost.fast + merged.speed_cost.ultrafast > 0.0
            };
            if has_share {
                let shares = crate::ui::custom::memo(
                    "usage-shares",
                    (dark, is_tokens, narrow, merged_key),
                    || {
                        let ink = |alpha: f32| c.text_base.alpha(alpha);
                        let types = usage_colors(dark);
                        let mut shares = if narrow { col().gap(22.0) } else { row().gap(36.0) }
                            .w_full();
                        if is_tokens {
                            let thinking = merged
                                .tokens
                                .output_tokens
                                .min(merged.tokens.reasoning_tokens);
                            let other_out = merged.tokens.output_tokens.saturating_sub(thinking);
                            if let Some(bar) = render_share_bar(
                                "Tokens by type",
                                &[
                                    (
                                        "Input",
                                        merged.tokens.uncached_input_tokens as f64,
                                        types.input,
                                    ),
                                    (
                                        "Cache read",
                                        merged.tokens.cached_input_tokens as f64,
                                        types.cache_read,
                                    ),
                                    (
                                        "Cache write",
                                        merged.tokens.cache_creation_tokens as f64,
                                        types.cache_write,
                                    ),
                                    ("Thinking", thinking as f64, types.thinking),
                                    (
                                        if thinking > 0 { "Other output" } else { "Output" },
                                        other_out as f64,
                                        types.output,
                                    ),
                                ],
                                format_tokens_f64,
                                None,
                                k,
                            ) {
                                shares = shares.child(bar);
                            }
                        } else {
                            let unsplit = if merged.category_cost.unsplit >= 0.005 {
                                merged.category_cost.unsplit
                            } else {
                                0.0
                            };
                            if let Some(bar) = render_share_bar(
                                "Cost by type",
                                &[
                                    ("Input", merged.category_cost.input, types.input),
                                    ("Cache read", merged.category_cost.cache_read, types.cache_read),
                                    (
                                        "Cache write",
                                        merged.category_cost.cache_write,
                                        types.cache_write,
                                    ),
                                    ("Output", merged.category_cost.output, types.output),
                                    ("Other", unsplit, ink(0.45)),
                                ],
                                format_usd,
                                priced_only.clone(),
                                k,
                            ) {
                                shares = shares.child(bar);
                            }
                            if merged.speed_cost.fast + merged.speed_cost.ultrafast > 0.0 {
                                let (standard_col, fast_col, ultrafast_col) = if dark {
                                    (
                                        Color::srgb(0x5b76c8),
                                        Color::srgb(0x14b8a6),
                                        Color::srgb(0xa78bfa),
                                    )
                                } else {
                                    (
                                        Color::srgb(0x4b63b8),
                                        Color::srgb(0x0d9488),
                                        Color::srgb(0x7c3aed),
                                    )
                                };
                                if let Some(speed_bar) = render_share_bar(
                                    "Cost by speed",
                                    &[
                                        ("Standard", merged.speed_cost.standard, standard_col),
                                        ("Fast", merged.speed_cost.fast, fast_col),
                                        ("Ultrafast", merged.speed_cost.ultrafast, ultrafast_col),
                                    ],
                                    format_usd,
                                    (merged.speed_cost.premium > 0.005).then(|| {
                                        format!(
                                            "+{} speed premium",
                                            format_usd(merged.speed_cost.premium)
                                        )
                                    }),
                                    k,
                                ) {
                                    shares = shares.child(speed_bar);
                                }
                            }
                        }
                        shares
                    },
                );
                content = content.child(shares);
            }
        }

        // 4. Breakdown Table (`Model` | `Day` or `Hour`) matching Electron lines 917-1055.
        let time_label = if merged.hourly { "Hour" } else { "Day" };
        let breakdown_hdr = row()
            .w_full()
            .center_y()
            .child(text("Breakdown").font(k.ty.ui_medium).color(c.text_base))
            .child(el().grow(1.0))
            .child(segmented(
                "usage-breakdown-toggle",
                &[
                    ("usage-bd-model", "Model", UsageBreakdownMode::Model),
                    ("usage-bd-time", time_label, UsageBreakdownMode::Time),
                ],
                s.usage_breakdown,
                |s: &mut AppState, v, _| s.set_usage_breakdown(v),
                k,
            ));

        let roomy = content_w >= 560.0;
        let time_columns = (((content_w - 330.0) / 108.0).floor().max(1.0) as usize)
            .min(TIME_COLUMNS)
            .min(merged.providers.len());
        let model_names_hash = if s.usage_breakdown == UsageBreakdownMode::Model {
            let mut mh = FastHasher::new();
            for m in &merged.models {
                s.model_name_for_slug(&m.model).hash(&mut mh);
            }
            mh.finish()
        } else {
            0
        };
        let table = crate::ui::custom::memo(
            "usage-breakdown-table",
            (
                dark,
                is_tokens,
                s.usage_breakdown,
                roomy,
                time_columns,
                offset_secs,
                model_names_hash,
                merged_key,
            ),
            || {
                let mut table = col().w_full();
                let hdr_font = meta_font(k);
                let num_font = k.ty.ui;
                if s.usage_breakdown == UsageBreakdownMode::Model {
                    // A narrow page leaves the ranks and shares to the bars.
                    table = table
                        .child(
                            row()
                                .w_full()
                                .px(8.0)
                                .py(8.0)
                                .gap(12.0)
                                .center_y()
                                .children(
                                    roomy.then(|| {
                                        text("#").w(24.0).font(hdr_font).color(c.text_faint)
                                    }),
                                )
                                .child(text("Model").grow(1.0).font(hdr_font).color(c.text_faint))
                                .child(num_cell(88.0, "Cost", c.text_faint, hdr_font))
                                .children(
                                    roomy.then(|| num_cell(68.0, "Share", c.text_faint, hdr_font)),
                                )
                                .child(num_cell(88.0, "Tokens", c.text_faint, hdr_font)),
                        )
                        .child(table_divider(true, k));

                    let peak_val = merged
                        .models
                        .iter()
                        .map(|m| if is_tokens { m.total_tokens as f64 } else { m.cost_usd })
                        .fold(0.0f64, f64::max);

                    for (idx, m) in merged.models.iter().enumerate() {
                        let metric_val = if is_tokens {
                            m.total_tokens as f64
                        } else {
                            m.cost_usd
                        };
                        let bar = if peak_val > 0.0 {
                            (metric_val / peak_val) as f32
                        } else {
                            0.0
                        };
                        let share = if is_tokens {
                            Some(m.token_share)
                        } else if m.is_cost_unknown() {
                            None
                        } else {
                            Some(m.cost_share)
                        };
                        let pcolor = provider_chart_color(&m.provider, dark);
                        let mut model_cell = col().grow(1.0).shrink().min_w(0.0).gap(5.0).child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .center_y()
                                .child(provider_badge_mark(&m.provider, 15.0, dark, k))
                                .child(
                                    text(s.model_name_for_slug(&m.model))
                                        .font(k.ty.ui)
                                        .color(c.text_base)
                                        .truncate(),
                                ),
                        );
                        let fill_frac = share.map_or(bar, |s| s as f32).clamp(0.0, 1.0);
                        if fill_frac > 0.0 {
                            // Scale bars to actual share of total against a full-width track so 37% reads
                            // honestly as 37% rather than a full bar.
                            model_cell = model_cell.child(
                                row()
                                    .w_full()
                                    .max_w(192.0)
                                    .h(4.0)
                                    .radius(2.0)
                                    .fill(c.layer_02)
                                    .clip_rounded(2.0)
                                    .child(
                                        el().w_frac(fill_frac)
                                            .min_w(4.0)
                                            .h(4.0)
                                            .radius(2.0)
                                            .fill(pcolor),
                                    ),
                            );
                        }

                        let (cost_txt, cost_color) = if m.is_cost_unknown() {
                            ("Unpriced".to_owned(), c.text_faint)
                        } else {
                            (format_usd(m.cost_usd), c.text_base)
                        };
                        table = table
                            .child(
                                row()
                                    .key(format!("usage-row-{idx}"))
                                    .w_full()
                                    .px(8.0)
                                    .py(10.0)
                                    .gap(12.0)
                                    .center_y()
                                    .children(roomy.then(|| {
                                        num((idx + 1).to_string(), meta_font(k), c.text_faint)
                                            .w(24.0)
                                    }))
                                    .child(model_cell)
                                    .child(num_cell(88.0, cost_txt, cost_color, num_font))
                                    .children(roomy.then(|| {
                                        num_cell(
                                            68.0,
                                            share.map(format_percent).unwrap_or_default(),
                                            c.text_muted,
                                            num_font,
                                        )
                                    }))
                                    .child(num_cell(
                                        88.0,
                                        format_tokens(m.total_tokens),
                                        c.text_muted,
                                        num_font,
                                    )),
                            )
                            .child(table_divider(false, k));
                    }
                } else {
                    // Day / Hour breakdown table (reverse-chronological).
                    // The date and the two totals keep their columns; providers share what is left.
                    let has_more = merged.providers.len() > time_columns;
                    let hdr_row = row()
                        .w_full()
                        .px(8.0)
                        .py(8.0)
                        .gap(12.0)
                        .center_y()
                        .child(text(time_label).grow(1.0).font(hdr_font).color(c.text_faint))
                        .children(merged.providers.iter().take(time_columns).map(|p| {
                            num_cell(
                                96.0,
                                provider_display_name(&p.provider),
                                c.text_faint,
                                hdr_font,
                            )
                        }))
                        .children(
                            has_more.then(|| num_cell(96.0, "Others", c.text_faint, hdr_font)),
                        )
                        .child(num_cell(88.0, "Total", c.text_faint, hdr_font))
                        .child(num_cell(
                            88.0,
                            if is_tokens { "Cost" } else { "Tokens" },
                            c.text_faint,
                            hdr_font,
                        ));
                    table = table.child(hdr_row).child(table_divider(true, k));

                    for (idx, pcol) in merged.periods.iter().rev().enumerate() {
                        if pcol.total_tokens == 0 && pcol.total_cost <= 0.0 {
                            continue;
                        }
                        let p_label = if merged.hourly {
                            format_hour_short(&pcol.key, offset_secs)
                        } else {
                            format_day_short(&pcol.key)
                        };
                        let (primary_total, secondary_total) = if is_tokens {
                            (format_tokens(pcol.total_tokens), format_usd(pcol.total_cost))
                        } else {
                            (format_usd(pcol.total_cost), format_tokens(pcol.total_tokens))
                        };
                        let mut r = row()
                            .key(format!("usage-time-row-{idx}"))
                            .w_full()
                            .px(8.0)
                            .py(9.0)
                            .gap(12.0)
                            .center_y()
                            .child(text(p_label).grow(1.0).font(k.ty.ui).color(c.text_base));
                        for p in merged.providers.iter().take(time_columns) {
                            let cell_txt = pcol.by_provider.get(&p.provider).map_or_else(
                                || "—".to_owned(),
                                |&(cost, toks)| {
                                    if is_tokens {
                                        format_tokens(toks)
                                    } else {
                                        format_usd(cost)
                                    }
                                },
                            );
                            r = r.child(num_cell(96.0, cell_txt, c.text_muted, num_font));
                        }
                        if has_more {
                            let (cost, tokens) = merged
                                .providers
                                .iter()
                                .skip(time_columns)
                                .filter_map(|p| pcol.by_provider.get(&p.provider))
                                .fold((0.0, 0), |(cost, tokens), p| (cost + p.0, tokens + p.1));
                            let others = match (tokens, is_tokens) {
                                (0, _) => "—".to_owned(),
                                (_, true) => format_tokens(tokens),
                                (_, false) => format_usd(cost),
                            };
                            r = r.child(num_cell(96.0, others, c.text_muted, num_font));
                        }
                        r = r
                            .child(num_cell(88.0, primary_total, c.text_base, num_font))
                            .child(num_cell(88.0, secondary_total, c.text_muted, num_font));
                        table = table.child(r).child(table_divider(false, k));
                    }
                }
                table
            },
        );

        content = content.child(
            col()
                .w_full()
                .gap(10.0)
                .child(breakdown_hdr)
                .child(table),
        );
    }

    let stale_pill = (!showing_limits && !showing_activity)
        .then(|| match load {
            UsageLoad::Stale(shown) => Some(
                row()
                    .pin(Some(0.0), None, Some(0.0), Some(16.0))
                    .justify_center()
                    .child(elevate_floating(
                        row()
                            .key("usage-stale")
                            .px(12.0)
                            .py(6.0)
                            .gap(6.0)
                            .radius(999.0)
                            .center_y()
                            .fill(c.layer_01)
                            .border(1.0, c.warning.border.alpha(0.65))
                            .child(loading_spinner(12.0, c.warning.fg))
                            .child(
                                text(format!(
                                    "Showing {} until {} loads…",
                                    window_name(shown),
                                    window_name(s.usage_window)
                                ))
                                .font(k.ty.small)
                                .color(c.warning.fg)
                                .nowrap(),
                            ),
                        k,
                    )),
            ),
            _ => None,
        })
        .flatten();

    let scroll = scroll_pane(
        "usage-area",
        "usage-scroll",
        col()
            .px(PAGE_PAD_X)
            .py(22.0)
            .items_center()
            .scroll(ScrollSpec::default())
            .child(content),
        k,
    );
    let stage = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll)
        .children(stale_pill);

    col()
        .key("usage-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(c.bg_deep)
        .children(crate::ui::environments_map::hub_env_bar(s, k))
        .child(header)
        .child(Divider::horizontal().build(k))
        .child(stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3600;

    #[test]
    fn a_narrow_page_gives_its_chart_the_whole_width() {
        assert_eq!(hero_chart_w(700.0), page_w(700.0));
        assert!(hero_chart_w(NARROW_STAGE_W) < page_w(NARROW_STAGE_W));
        assert!(hero_chart_w(NARROW_STAGE_W) > 400.0, "beside the summary it is still a chart");
    }

    /// A summary with one bucket of $1 in each of `hours`, dated the way servers write it.
    fn summary(hours: impl IntoIterator<Item = i64>) -> UsageSummary {
        let bucket = |secs: i64| {
            let time = iso8601_utc_from_epoch_secs(secs);
            let time = time.strip_suffix('Z').expect("a UTC time");
            assert!(!time.contains('.'), "the app's own times have no milliseconds");
            UsageBucket {
                day: time[..10].to_owned(),
                hour_start: Some(format!("{time}.000Z")),
                provider: "codex".to_owned(),
                cost_usd: 1.0,
                ..UsageBucket::default()
            }
        };
        UsageSummary { buckets: hours.into_iter().map(bucket).collect(), ..UsageSummary::default() }
    }

    fn costs(summary: &UsageSummary, times: Option<(&str, &str)>) -> Vec<f64> {
        merge_summary(summary, &HashSet::new(), false, true, times)
            .periods
            .iter()
            .map(|p| p.total_cost)
            .collect()
    }

    #[test]
    fn past_24h_has_one_bar_an_hour() {
        let since = parse_iso8601_utc_secs("2026-12-21T10:17:00Z").expect("a time");
        let times = ("2026-12-21T10:17:00Z", "2026-12-22T10:17:00Z");
        let busy = summary((0..24).map(|n| since + n * HOUR));
        assert_eq!(costs(&busy, Some(times)), [1.0; 24], "no empty bar beside a full one");

        let quiet = summary([since + HOUR, since + 5 * HOUR]);
        let bars = costs(&quiet, Some(times));
        assert_eq!(bars.len(), 24);
        let full: Vec<usize> = (0..24).filter(|n| bars[*n] > 0.0).collect();
        assert_eq!(full, [1, 5]);
    }

    #[test]
    fn past_24h_read_a_few_minutes_ago_still_has_one_bar_an_hour() {
        let read_from = parse_iso8601_utc_secs("2026-12-21T10:17:00Z").expect("a time");
        let cached = summary((0..24).map(|n| read_from + n * HOUR));
        let now = ("2026-12-21T10:42:00Z", "2026-12-22T10:42:00Z");
        assert_eq!(costs(&cached, Some(now)), [1.0; 24]);
        assert_eq!(costs(&cached, None), [1.0; 24], "also while another range loads");
    }
}

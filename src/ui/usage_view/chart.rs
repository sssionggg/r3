#![forbid(unsafe_code)]

use rune::{Color, El, LineCap, Shape, canvas_with, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::ui::theme::{is_dark, meta_font, meta_medium_font, meta_text, num};

pub(super) const PLOT_H: f32 = 216.0;
/// Room above the highest gridline for half of its label.
const PLOT_TOP: f32 = 10.0;

/// One line, or one part of each bar, in a chart.
pub(super) struct ChartSeries {
    pub(super) name: String,
    pub(super) color: Color,
    pub(super) values: Vec<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BarLayout {
    /// Series stacked vertically in each slot with 1px gaps.
    Stacked,
    /// Series drawn side-by-side in each slot, rounded on all corners (Activity).
    Grouped,
    /// Series drawn side-by-side in each slot, flat bottom corners, no hover dim (Weekly recap).
    Clustered,
}

#[derive(Clone, Copy)]
pub(super) enum XAxisMode {
    /// Start, middle, and end labels under their bar slots, with fixed element keys.
    /// When `show_all` is true, intermediate slots are also labelled while keeping the fixed
    /// endpoint keys intact.
    Endpoints {
        first_key: &'static str,
        mid_key: &'static str,
        last_key: &'static str,
        show_all: bool,
    },
    /// One label per bar slot, highlighting the hovered slot.
    Every,
}

#[derive(Clone, Copy)]
pub(super) enum ReadoutStyle {
    /// Rounded pill with capped named series + optional "Other" + optional "Total".
    Pill {
        max_named: usize,
        always_all: bool,
        show_total: bool,
    },
    /// Flat inline readout showing every series.
    Inline,
}

pub(super) struct BarChart {
    pub(super) title: &'static str,
    pub(super) x_labels: Vec<String>,
    pub(super) readout_labels: Option<Vec<String>>,
    pub(super) series: Vec<ChartSeries>,
    pub(super) layout: BarLayout,
    pub(super) plot_h: f32,
    pub(super) tick_count: usize,
    pub(super) min_step: f64,
    pub(super) format_value: fn(f64) -> String,
    pub(super) format_axis: fn(f64) -> String,
    pub(super) hover_idx: Option<usize>,
    pub(super) on_hover: fn(&mut AppState, Option<usize>) -> bool,
    pub(super) canvas_key: &'static str,
    pub(super) readout_key: &'static str,
    pub(super) y_tick_key_prefix: Option<&'static str>,
    pub(super) a11y_label: Option<String>,
    pub(super) axis_w: f32,
    pub(super) axis_gap: f32,
    pub(super) x_axis: XAxisMode,
    pub(super) readout: ReadoutStyle,
}

/// Where `value` is in a plot `h` tall, from its top. Gridlines, marks and axis labels all use
/// this, so they line up. A chart with nothing in it has only a zero line, at the bottom.
fn plot_y(value: f64, scale_max: f64, h: f32) -> f32 {
    plot_y_in(value, scale_max, h, PLOT_TOP, 1.0)
}

fn plot_y_in(value: f64, scale_max: f64, h: f32, top: f32, bottom: f32) -> f32 {
    let baseline = h - bottom;
    if scale_max <= 0.0 {
        return baseline;
    }
    baseline - ((value / scale_max) as f32).clamp(0.0, 1.0) * (baseline - top).max(1.0)
}

/// Exact port of `niceScale` from `apps/web/src/components/usage/UsageProviderChart.tsx`.
fn nice_scale(peak: f64, count: usize, min_step: f64) -> (f64, Vec<f64>) {
    if !peak.is_finite() || peak <= 0.0 {
        return (0.0, vec![0.0]);
    }
    let raw_step = peak / count.max(1) as f64;
    let magnitude = 10f64.powf(raw_step.log10().floor());
    let normalized = raw_step / magnitude;
    let mult = if normalized > 5.0 {
        10.0
    } else if normalized > 2.0 {
        5.0
    } else if normalized > 1.0 {
        2.0
    } else {
        1.0
    };
    let step = (mult * magnitude).max(min_step);
    let max = (peak / step).ceil() * step;
    let mut ticks = Vec::new();
    let mut v = 0.0;
    while v <= max + step * 1e-6 {
        ticks.push(v);
        v += step;
    }
    (max, ticks)
}

/// What a chart says about the period under the pointer: the `named` largest series by name and
/// what the rest add up to. The named ones keep the chart's order.
fn chart_readout(series: &[ChartSeries], idx: usize, named: usize) -> (Vec<usize>, f64) {
    let value = |i: usize| series[i].values.get(idx).copied().unwrap_or(0.0);
    let mut order: Vec<usize> = (0..series.len()).filter(|i| value(*i) > 0.0).collect();
    if order.len() <= named {
        return (order, 0.0);
    }
    order.sort_by(|a, b| value(*b).total_cmp(&value(*a)));
    let rest = order.split_off(named).into_iter().map(value).sum();
    order.sort_unstable();
    (order, rest)
}

pub(super) fn render_bar_chart(chart: BarChart, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let period_count = chart.x_labels.len();
    let hover_idx = chart.hover_idx.filter(|&idx| idx < period_count);
    let layout = chart.layout;
    let clustered = layout == BarLayout::Clustered;
    let plot_h = chart.plot_h;

    let peak = if layout == BarLayout::Stacked {
        (0..period_count)
            .map(|i| {
                chart
                    .series
                    .iter()
                    .map(|one| one.values.get(i).copied().unwrap_or(0.0))
                    .sum::<f64>()
            })
            .fold(0.0, f64::max)
    } else {
        chart
            .series
            .iter()
            .flat_map(|one| one.values.iter().copied())
            .fold(0.0, f64::max)
    };
    let (scale_max, ticks) = nice_scale(peak, chart.tick_count, chart.min_step);

    let header = build_header(&chart, hover_idx, k);
    let y_axis = build_y_axis(&chart, &ticks, scale_max, clustered, k);
    let x_axis = build_x_axis(&chart, hover_idx, k);

    let grid_color = c.border_muted.alpha(if dark { 0.65 } else { 0.75 });
    let baseline_color = c.border_weak;
    let hover_band_color = c.text_base.alpha(if clustered || dark { 0.06 } else { 0.045 });
    let bar_series: Vec<(Color, Vec<f64>)> = chart
        .series
        .into_iter()
        .map(|one| (one.color, one.values))
        .collect();
    let on_hover = chart.on_hover;

    let mut plot_canvas = canvas_with(move |[w, h], _scale| {
        let mut shape = Shape::new();
        if w <= 2.0 || h <= 2.0 {
            return shape;
        }
        let slot_w = if period_count >= 1 {
            w / period_count as f32
        } else {
            0.0
        };
        let (top_inset, bottom_inset) = if clustered { (0.5, 0.5) } else { (PLOT_TOP, 1.0) };
        let to_y = |v: f64| plot_y_in(v, scale_max, h, top_inset, bottom_inset);

        if clustered
            && period_count >= 1
            && let Some(hi) = hover_idx
        {
            shape = shape.rounded_rect([hi as f32 * slot_w, 0.0, slot_w, h], 6.0, hover_band_color);
        }
        for &tick in &ticks {
            let y = to_y(tick);
            let stroke = if tick <= 0.0 { baseline_color } else { grid_color };
            shape = shape.segment([0.0, y], [w, y], 1.0, LineCap::Butt, stroke);
        }
        if period_count == 0 || scale_max <= 0.0 {
            return shape;
        }

        let baseline_y = h - 1.0;
        let usable_h = (baseline_y - PLOT_TOP).max(1.0);
        if !clustered
            && let Some(hi) = hover_idx
        {
            let hx = hi as f32 * slot_w;
            shape = shape.rounded_rect(
                [hx + 1.0, PLOT_TOP, (slot_w - 2.0).max(2.0), usable_h],
                4.0,
                hover_band_color,
            );
        }

        match layout {
            BarLayout::Clustered if !bar_series.is_empty() => {
                let gap = 2.0;
                let n = bar_series.len() as f32;
                let bar = ((slot_w * 0.56 - gap * (n - 1.0)) / n).clamp(3.0, 22.0);
                let cluster = bar * n + gap * (n - 1.0);
                for (s_idx, (color, values)) in bar_series.iter().enumerate() {
                    for (i, &value) in values.iter().take(period_count).enumerate() {
                        if value <= 0.0 {
                            continue;
                        }
                        let height = ((value / scale_max) as f32 * baseline_y).max(2.0);
                        let x = i as f32 * slot_w
                            + (slot_w - cluster) * 0.5
                            + s_idx as f32 * (bar + gap);
                        let r = (height * 0.5).min(4.0).min(bar * 0.4);
                        shape = shape.rounded_rect_corners(
                            [x, baseline_y - height, bar, height],
                            [r, r, 0.0, 0.0],
                            *color,
                        );
                    }
                }
            }
            BarLayout::Clustered => {}
            BarLayout::Grouped | BarLayout::Stacked => {
                let bar_w = (slot_w * 0.62).clamp(3.0, 32.0);
                let pad_x = (slot_w - bar_w) * 0.5;
                let radius = (bar_w * 0.18).clamp(1.5, 4.0);
                let dim = |color: Color, hovered: bool| {
                    if hover_idx.is_some() && !hovered {
                        color.alpha(0.68)
                    } else {
                        color
                    }
                };
                let mut active: Vec<(Color, f64)> = Vec::with_capacity(bar_series.len());
                let mut visible: Vec<(f32, f32, Color)> = Vec::with_capacity(bar_series.len());
                for i in 0..period_count {
                    let x = i as f32 * slot_w + pad_x;
                    let is_hovered = hover_idx == Some(i);
                    if layout == BarLayout::Grouped {
                        if bar_series.is_empty() {
                            continue;
                        }
                        let width = bar_w / bar_series.len() as f32;
                        let bw = (width - 1.0).max(width * 0.8);
                        for (idx, (color, values)) in bar_series.iter().enumerate() {
                            let val = values.get(i).copied().unwrap_or(0.0);
                            let height = baseline_y - to_y(val);
                            if height > 0.0 {
                                let r = radius.min(bw * 0.4).min(height * 0.5);
                                shape = shape.rounded_rect_corners(
                                    [x + idx as f32 * width, baseline_y - height, bw, height],
                                    [r, r, 0.0, 0.0],
                                    dim(*color, is_hovered),
                                );
                            }
                        }
                        continue;
                    }
                    active.clear();
                    for (color, vals) in &bar_series {
                        let v = vals.get(i).copied().unwrap_or(0.0);
                        if v > 0.0 {
                            active.push((*color, v));
                        }
                    }
                    visible.clear();
                    let mut cum_val = 0.0f64;
                    for (seg_idx, &(color, val)) in active.iter().enumerate() {
                        let y_bottom = to_y(cum_val);
                        cum_val += val;
                        let y_top = to_y(cum_val);
                        let raw_h = (y_bottom - y_top).max(0.0);
                        if raw_h < 0.5 {
                            continue;
                        }
                        let gap = if seg_idx > 0 && raw_h > 3.5 { 1.0 } else { 0.0 };
                        let seg_h = (raw_h - gap).max(1.5);
                        let seg_y = (y_bottom - gap - seg_h).max(PLOT_TOP);
                        visible.push((seg_y, seg_h, color));
                    }
                    let visible_len = visible.len();
                    for (idx, &(seg_y, seg_h, color)) in visible.iter().enumerate() {
                        let corners = if idx + 1 == visible_len {
                            let r = radius.min(seg_h * 0.5).min(bar_w * 0.45);
                            [r, r, 0.0, 0.0]
                        } else {
                            [0.0; 4]
                        };
                        shape = shape.rounded_rect_corners(
                            [x, seg_y, bar_w, seg_h],
                            corners,
                            dim(color, is_hovered),
                        );
                    }
                }
            }
        }
        shape
    })
    .key(chart.canvas_key)
    .w_full()
    .h(plot_h)
    .on_pointer_move_local(move |s: &mut AppState, ev, tx| {
        if period_count == 0 {
            tx.live_only();
            return;
        }
        let frac = (ev.x / ev.w.max(1.0)).clamp(0.0, 1.0);
        let idx = if period_count <= 1 {
            0
        } else {
            ((frac * period_count as f32).floor() as usize).min(period_count - 1)
        };
        if on_hover(s, Some(idx)) {
            tx.local_only();
        } else {
            tx.live_only();
        }
    })
    .on_hover_change(move |s: &mut AppState, hovered, tx| {
        if !hovered && on_hover(s, None) {
            tx.local_only();
        } else {
            tx.live_only();
        }
    });
    if let Some(a11y) = chart.a11y_label {
        plot_canvas = plot_canvas.role("img").label(a11y);
    }

    let mut plot_col = col()
        .w(0.0)
        .grow(1.0)
        .min_w(0.0)
        .gap(if clustered { 8.0 } else { 12.0 });
    if clustered {
        plot_col = plot_col.pt(7.0);
    }
    plot_col = plot_col.child(plot_canvas).child(x_axis);

    let mut outer = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(if clustered { 12.0 } else { 8.0 })
        .child(header)
        .child(
            row()
                .w_full()
                .items_start()
                .gap(chart.axis_gap)
                .child(y_axis)
                .child(plot_col),
        );
    if clustered {
        outer = outer.w(0.0);
    }
    outer
}

fn build_header(chart: &BarChart, hover_idx: Option<usize>, k: &Kit) -> El {
    let c = &k.c;
    let inline = matches!(chart.readout, ReadoutStyle::Inline);
    let mut title = text(chart.title).font(k.ty.ui_medium).color(c.text_base);
    let mut header = row().w_full().center_y();
    if inline {
        header = header.h(20.0).gap(12.0);
    } else {
        // The toggle beside it is this tall; the row keeps its height while a readout is up.
        header = header.min_h(28.0).gap(10.0);
        // Makes way for the readout before that is cut.
        title = title.shrink_by(100.0).min_w(0.0).truncate();
    }
    header = header.child(title).child(el().grow(1.0));

    let Some(hi) = hover_idx else {
        return header;
    };
    let date_label = chart
        .readout_labels
        .as_deref()
        .and_then(|ls| ls.get(hi))
        .unwrap_or(&chart.x_labels[hi])
        .clone();

    let part = |dot: Color, name: String, val: f64| {
        let (gap, dot_size, val_font) = if inline {
            (5.0, 7.0, meta_medium_font(k))
        } else {
            (4.0, 6.0, meta_medium_font(k))
        };
        let label = if inline {
            meta_text(name, k)
        } else {
            text(name).font(meta_font(k)).color(c.text_muted).nowrap()
        };
        row()
            .gap(gap)
            .center_y()
            .child(el().size(dot_size, dot_size).radius(dot_size * 0.5).fill(dot))
            .child(label)
            .child(num((chart.format_value)(val), val_font, c.text_base).nowrap())
    };

    let (indices, rest, show_total, mut readout) = match chart.readout {
        ReadoutStyle::Pill {
            max_named,
            always_all,
            show_total,
        } => {
            let (indices, rest) = if always_all {
                ((0..chart.series.len()).collect(), 0.0)
            } else {
                chart_readout(&chart.series, hi, max_named)
            };
            let pill = row()
                .key(chart.readout_key)
                .px(10.0)
                .py(3.5)
                .gap(10.0)
                .radius(999.0)
                .fill(c.layer_01)
                .border(1.0, c.border_base)
                .center_y()
                .shrink()
                .min_w(0.0)
                .clip_rounded(999.0)
                .child(
                    text(date_label)
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .nowrap(),
                );
            (indices, rest, show_total, pill)
        }
        ReadoutStyle::Inline => {
            let strip = row()
                .key(chart.readout_key)
                .gap(12.0)
                .center_y()
                .child(meta_text(date_label, k));
            ((0..chart.series.len()).collect(), 0.0, false, strip)
        }
    };

    for i in indices {
        let s = &chart.series[i];
        let v = s.values.get(hi).copied().unwrap_or(0.0);
        readout = readout.child(part(s.color, s.name.clone(), v));
    }
    if rest > 0.0 {
        readout = readout.child(part(c.text_faint, "Other".to_owned(), rest));
    }
    if show_total {
        let total: f64 = chart
            .series
            .iter()
            .map(|one| one.values.get(hi).copied().unwrap_or(0.0))
            .sum();
        readout = readout.child(
            row()
                .gap(4.0)
                .center_y()
                .child(text("Total").font(meta_font(k)).color(c.text_muted))
                .child(num((chart.format_value)(total), meta_medium_font(k), c.text_strong).nowrap()),
        );
    }
    header.child(readout)
}

fn build_y_axis(
    chart: &BarChart,
    ticks: &[f64],
    scale_max: f64,
    clustered: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let tick_label = |tick: f64| {
        if tick <= 0.0 {
            "0".to_owned()
        } else {
            (chart.format_axis)(tick)
        }
    };
    if clustered {
        let mut axis = col()
            .w(chart.axis_w)
            .h(chart.plot_h + 14.0)
            .shrink_by(0.0)
            .justify_between();
        for &tick in ticks.iter().rev() {
            axis = axis.child(
                row()
                    .h(14.0)
                    .center_y()
                    .child(num(tick_label(tick), meta_font(k), c.text_faint)),
            );
        }
        return axis;
    }
    let tick_font = meta_font(k);
    let tick_h = tick_font.line_height;
    let key_prefix = chart.y_tick_key_prefix;
    el().w(chart.axis_w)
        .h(chart.plot_h)
        .shrink_by(0.0)
        .children(ticks.iter().enumerate().map(|(i, &tick)| {
            let top = plot_y(tick, scale_max, chart.plot_h) - tick_h * 0.5;
            let mut lbl = num(tick_label(tick), tick_font, c.text_faint)
                .nowrap()
                .pin(None, Some(top), Some(6.0), None);
            if let Some(prefix) = key_prefix {
                lbl = lbl.key(format!("{prefix}/{i}"));
            }
            lbl
        }))
}

fn build_x_axis(chart: &BarChart, hover_idx: Option<usize>, k: &Kit) -> El {
    let c = &k.c;
    let period_count = chart.x_labels.len();
    let mut x_axis = row().w_full();
    for (i, label) in chart.x_labels.iter().enumerate() {
        let mut cell = row().grow(1.0).flex_basis(0.0).min_w(0.0).justify_center();
        match chart.x_axis {
            XAxisMode::Endpoints {
                first_key,
                mid_key,
                last_key,
                show_all,
            } => {
                let key = match i {
                    0 => Some(first_key),
                    _ if i + 1 == period_count => Some(last_key),
                    _ if i == period_count / 2 => Some(mid_key),
                    _ => None,
                };
                if key.is_some() || show_all {
                    let mut lbl = text(label.clone())
                        .font(meta_font(k))
                        .color(if hover_idx == Some(i) {
                            c.text_base
                        } else {
                            c.text_faint
                        })
                        .nowrap()
                        .shrink_by(0.0);
                    if let Some(key) = key {
                        lbl = lbl.key(key);
                    }
                    cell = cell.child(lbl);
                }
            }
            XAxisMode::Every => {
                cell = cell.child(
                    text(label.clone())
                        .font(meta_font(k))
                        .color(if hover_idx == Some(i) {
                            c.text_base
                        } else {
                            c.text_faint
                        }),
                );
            }
        }
        x_axis = x_axis.child(cell);
    }
    x_axis
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(name: &str, values: &[f64]) -> ChartSeries {
        ChartSeries {
            name: name.to_owned(),
            color: Color::BLACK,
            values: values.to_vec(),
        }
    }

    #[test]
    fn labels_and_lines_share_one_scale() {
        for h in [120.0, PLOT_H] {
            assert_eq!(plot_y(0.0, 40.0, h), h - 1.0, "zero is the baseline");
            assert_eq!(
                plot_y(40.0, 40.0, h),
                PLOT_TOP,
                "the top tick has room for its label"
            );
            let middle = (h - 1.0 + PLOT_TOP) / 2.0;
            assert!((plot_y(20.0, 40.0, h) - middle).abs() < 0.01);
            // With nothing to show, the one tick is at the bottom.
            assert_eq!(plot_y(0.0, 0.0, h), h - 1.0);
        }
    }

    #[test]
    fn the_hover_readout_names_the_largest_and_sums_the_rest() {
        let all = [
            series("Claude", &[1.0, 0.0]),
            series("Codex", &[8.0, 2.0]),
            series("Cursor", &[0.5, 0.0]),
            series("Antigravity", &[4.0, 0.0]),
            series("Grok", &[0.0, 0.0]),
        ];
        assert_eq!(
            chart_readout(&all, 0, 2),
            (vec![1, 3], 1.5),
            "in the legend's order"
        );
        assert_eq!(
            chart_readout(&all, 0, 4),
            (vec![0, 1, 2, 3], 0.0),
            "none left over"
        );
        assert_eq!(
            chart_readout(&all, 1, 2),
            (vec![1], 0.0),
            "without the ones at zero"
        );
        assert_eq!(chart_readout(&all, 9, 2), (vec![], 0.0));
    }
}

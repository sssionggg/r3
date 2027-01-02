#![forbid(unsafe_code)]

//! GPU-rendered quota burndown curves for `Usage -> Limits`: remaining quota over the window's
//! lifetime against a dashed "Even pace" diagonal, with shaded area fill, live dot, and dotted
//! burn-rate projection to reset.

use std::f32::consts::TAU;

use rune::{
    Color, Cursor, El, LineCap, LineJoin, Path, Shape, ShapeGradient, StrokeStyle, TextStyle,
    canvas_with, col, el, icon, row, text,
};
use rune_kit::{Kit, Placement};

use crate::app::usage_bar::{format_countdown_short, short_window_label};
use crate::app::{AppState, LimitsViewMode};
use crate::protocol::{
    ServerProvider, ServerProviderUsageWindow, civil_from_days, local_utc_offset_secs,
    parse_iso8601_utc_secs,
};
use crate::storage::UsageLimitSample;
use crate::ui::theme::{
    ICON_GAUGE, ICON_TREND_DOWN, TabStop as _, faint_meta, icon_tooltip, meta_font,
    meta_medium_font, neutral_selection_fill, num, provider_badge_mark, provider_display_name,
};

const BURNDOWN_PLOT_H: f32 = 176.0;
const PLOT_TOP: f32 = 10.0;
const PLOT_BOT: f32 = 6.0;

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

fn weekday_short_from_days(days_since_epoch: i64) -> &'static str {
    WEEKDAYS[days_since_epoch.rem_euclid(7) as usize]
}

fn format_local_hour_short(utc_secs: i64, offset_secs: i64) -> String {
    let local = utc_secs + offset_secs;
    let rem = local.rem_euclid(86_400);
    let h24 = rem / 3600;
    let (h12, suffix) = match h24 {
        0 => (12, "a"),
        1..=11 => (h24, "a"),
        12 => (12, "p"),
        _ => (h24 - 12, "p"),
    };
    format!("{h12}{suffix}")
}

/// Compact 2-icon segmented toggle `[ Gauge | Burndown ]` for switching `Usage -> Limits` layout.
pub(super) fn render_limits_mode_toggle(mode: LimitsViewMode, k: &Kit) -> El {
    let c = &k.c;
    let selection = neutral_selection_fill(k);
    let btn = |key: &'static str,
               ic: &'static rune::Icon,
               tip: &'static str,
               target: LimitsViewMode| {
        let active = mode == target;
        icon_tooltip(
            row()
                .role("button")
                .label(tip)
                .a11y_selected(active)
                .tab_stop(k)
                .size(26.0, 24.0)
                .radius(k.radius.sm)
                .center()
                .cursor(Cursor::Pointer)
                .fill(if active { selection } else { Color::TRANSPARENT })
                .hover_fill(if active { selection } else { c.layer_03 })
                .on_press(move |s: &mut AppState| s.set_limits_view_mode(target))
                .child(icon(ic, 14.0).color(if active {
                    c.text_strong
                } else {
                    c.icon_muted
                })),
            key,
            tip,
            None,
            Placement::Bottom,
        )
    };
    row()
        .key("limits-mode-toggle")
        .px(2.0)
        .py(2.0)
        .gap(2.0)
        .radius(k.radius.md)
        .center_y()
        .shrink_by(0.0)
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(btn("limits-mode-bars", &ICON_GAUGE, "Quota bars", LimitsViewMode::Bars))
        .child(btn(
            "limits-mode-burndown",
            &ICON_TREND_DOWN,
            "Burndown chart",
            LimitsViewMode::Burndown,
        ))
}

#[derive(Clone, Debug)]
struct AxisColumn {
    /// Fractional x position (`0.0..=1.0`) of the column's left divider line.
    divider_frac: Option<f32>,
    label: String,
}

fn build_axis_columns(start_secs: i64, reset_secs: i64, dur_secs: i64) -> Vec<AxisColumn> {
    let offset = local_utc_offset_secs();
    if dur_secs >= 2 * 86_400 {
        // Multi-day window (e.g. 7-day weekly): one column per local day spanning [start, reset).
        let start_local_day = (start_secs + offset).div_euclid(86_400);
        let end_local_day = ((reset_secs - 1).max(start_secs) + offset).div_euclid(86_400);
        let span_days = (end_local_day - start_local_day + 1).clamp(2, 10);
        let mut cols = Vec::with_capacity(span_days as usize);
        for idx in 0..span_days {
            let day = start_local_day + idx;
            let midnight_utc = day * 86_400 - offset;
            let div = if idx == 0 {
                None
            } else {
                let f = ((midnight_utc - start_secs) as f32 / dur_secs as f32).clamp(0.0, 1.0);
                (f > 0.02 && f < 0.98).then_some(f)
            };
            let label = if span_days <= 8 {
                weekday_short_from_days(day).to_owned()
            } else {
                let (_, m, d) = civil_from_days(day);
                format!("{m}/{d}")
            };
            cols.push(AxisColumn {
                divider_frac: div,
                label,
            });
        }
        return cols;
    }

    // Short window (e.g. 5-hour session or 24h daily): 5 evenly spaced time slots.
    let slots = 5usize;
    let step = dur_secs as f64 / slots as f64;
    let mut cols = Vec::with_capacity(slots);
    for idx in 0..slots {
        let t = start_secs + (idx as f64 * step).round() as i64;
        let div = (idx > 0).then_some(idx as f32 / slots as f32);
        cols.push(AxisColumn {
            divider_frac: div,
            label: format_local_hour_short(t, offset),
        });
    }
    cols
}

/// Computes normalized `(x_frac, rem_pct)` history points within `[start_secs, now_secs]`,
/// always anchored cleanly at the window start (`100%`) and the live current reading.
pub(super) fn build_curve_points(
    samples: &[UsageLimitSample],
    start_secs: i64,
    reset_secs: i64,
    now_secs: i64,
    current_remaining_pct: f64,
) -> Vec<(f32, f32)> {
    let dur = (reset_secs - start_secs).max(1) as f64;
    let clamped_now = now_secs.clamp(start_secs, reset_secs);
    let now_x = ((clamped_now - start_secs) as f64 / dur).clamp(0.0, 1.0) as f32;
    let cur_rem = current_remaining_pct.clamp(0.0, 100.0) as f32;

    let mut filtered: Vec<(i64, f32)> = samples
        .iter()
        .filter(|s| s.at_secs >= start_secs && s.at_secs <= clamped_now)
        .map(|s| (s.at_secs, s.remaining_pct.clamp(0.0, 100.0)))
        .collect();
    filtered.sort_by_key(|(t, _)| *t);

    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(filtered.len() + 2);
    // Anchor at window start (100%) if we don't already have a reading right at window start.
    if filtered
        .first()
        .is_none_or(|(t, _)| *t > start_secs + (dur * 0.02) as i64)
    {
        pts.push((0.0, 100.0));
    }
    for (t, rem) in filtered {
        let x = ((t - start_secs) as f64 / dur).clamp(0.0, 1.0) as f32;
        if let Some(last) = pts.last_mut()
            && (x - last.0).abs() < 0.002
        {
            last.1 = rem;
        } else {
            pts.push((x, rem));
        }
    }
    if let Some(last) = pts.last_mut()
        && (now_x - last.0).abs() < 0.003
    {
        last.0 = now_x;
        last.1 = cur_rem;
    } else {
        pts.push((now_x, cur_rem));
    }
    pts
}

/// Computes the dotted projection endpoint `(end_x_frac, end_rem_pct)` and optional early run-out
/// ETA in seconds when burning faster than even pace.
pub(super) fn project_burn(
    start_secs: i64,
    reset_secs: i64,
    now_secs: i64,
    current_remaining_pct: f64,
) -> ((f32, f32), Option<i64>) {
    let dur = (reset_secs - start_secs).max(1) as f64;
    let clamped_now = now_secs.clamp(start_secs, reset_secs);
    let elapsed = (clamped_now - start_secs).max(0) as f64;
    let left = (reset_secs - clamped_now).max(0) as f64;
    let cur = current_remaining_pct.clamp(0.0, 100.0);

    if left <= 1.0 || cur <= 0.0 {
        let now_x = (elapsed / dur).clamp(0.0, 1.0) as f32;
        return ((now_x, cur as f32), None);
    }

    // Before 5% of the window has elapsed, project at even pace so brief bursts don't wildly skew.
    let burn_rate_per_sec = if elapsed >= (dur * 0.05).max(300.0) {
        (100.0 - cur) / elapsed
    } else {
        100.0 / dur
    };

    if burn_rate_per_sec <= 1e-9 {
        return ((1.0, cur as f32), None);
    }

    let projected_at_reset = cur - burn_rate_per_sec * left;
    if projected_at_reset >= 0.0 {
        ((1.0, projected_at_reset.clamp(0.0, 100.0) as f32), None)
    } else {
        let secs_to_zero = (cur / burn_rate_per_sec).clamp(0.0, left);
        let zero_x = ((elapsed + secs_to_zero) / dur).clamp(0.0, 1.0) as f32;
        ((zero_x, 0.0), Some(secs_to_zero.round() as i64))
    }
}

fn is_antigravity_provider(prov: &ServerProvider) -> bool {
    let driver_key = if prov.driver.is_empty() {
        prov.instance_id.as_str()
    } else {
        prov.driver.as_str()
    };
    driver_key.to_ascii_lowercase().contains("antigravity")
}

fn is_weekly_window(win: &ServerProviderUsageWindow) -> bool {
    if win.window_duration_mins == Some(10_080) || win.kind.eq_ignore_ascii_case("weekly") {
        return true;
    }
    if win.window_duration_mins.is_some() {
        return false;
    }
    let label = win.label.to_ascii_lowercase();
    let id = win.id.to_ascii_lowercase();
    label.contains("weekly")
        || label.contains("7-day")
        || label.contains("7 day")
        || id.contains("weekly")
        || id.contains("seven_day")
}

/// Ranks a provider's windows so primary / account-wide pools win over scoped or third-party
/// pools:
/// - `0`: primary pool (Antigravity's `gemini-*` / `"Weekly"`, Claude's `seven_day`, or an
///   unscoped `"Weekly"` / `"Weekly limit"` window)
/// - `1`: neutral / unrecognized pool
/// - `2`: scoped or secondary pool (Antigravity's `3p-*` / Claude & GPT, Claude's `seven_day_*`
///   model-scoped weekly limits)
fn window_pool_rank(prov: &ServerProvider, win: &ServerProviderUsageWindow) -> u8 {
    let id = win.id.trim().to_ascii_lowercase();
    let label = win.label.trim().to_ascii_lowercase();
    if is_antigravity_provider(prov) {
        if id == "gemini"
            || id.starts_with("gemini-")
            || label == "session"
            || label == "weekly"
            || label.starts_with("gemini ")
            || label.starts_with("gemini·")
            || label.starts_with("gemini ·")
        {
            return 0;
        }
        if id == "3p"
            || id.starts_with("3p-")
            || label.starts_with("claude and gpt")
            || label.contains("claude")
            || label.contains("gpt")
            || label.contains("third-party")
            || label.contains("third party")
        {
            return 2;
        }
        return 1;
    }
    if id == "seven_day" || id == "weekly" || label == "weekly" || label == "weekly limit" {
        return 0;
    }
    if id.starts_with("seven_day_") {
        return 2;
    }
    1
}

fn default_active_window<'a>(
    prov: &ServerProvider,
    windows: &'a [ServerProviderUsageWindow],
) -> &'a ServerProviderUsageWindow {
    // Default every provider to its primary weekly (7d) window when available, preferring
    // account-wide / primary pools over model-scoped or third-party weekly windows.
    if let Some(win) = windows
        .iter()
        .enumerate()
        .filter(|(_, w)| is_weekly_window(w))
        .min_by_key(|(idx, w)| {
            (
                window_pool_rank(prov, w),
                w.window_duration_mins != Some(10_080),
                *idx,
            )
        })
        .map(|(_, w)| w)
    {
        return win;
    }
    // Providers without a weekly window (e.g. monthly-only or session-only plans) fall back to
    // their longest primary window, breaking ties in favor of the first window rather than last.
    windows
        .iter()
        .enumerate()
        .max_by_key(|(idx, w)| {
            (
                std::cmp::Reverse(window_pool_rank(prov, w)),
                w.window_duration_mins.unwrap_or(0),
                std::cmp::Reverse(*idx),
            )
        })
        .map_or(&windows[0], |(_, w)| w)
}

fn pick_active_window<'a>(
    s: &AppState,
    prov: &'a ServerProvider,
    windows: &'a [ServerProviderUsageWindow],
) -> &'a ServerProviderUsageWindow {
    if let Some(selected_id) = s.limits_selected_window.get(&prov.instance_id)
        && let Some(found) = windows.iter().find(|w| &w.id == selected_id)
    {
        return found;
    }
    default_active_window(prov, windows)
}

fn burndown_title_label(win: &ServerProviderUsageWindow, provider_name: &str) -> String {
    let lower = win.label.to_ascii_lowercase();
    let short_prov = crate::app::usage_bar::short_provider_name(provider_name, provider_name);
    if lower.contains("weekly") || win.window_duration_mins == Some(10_080) {
        format!("Weekly {short_prov} left")
    } else if lower.contains("5-hour") || win.window_duration_mins == Some(300) {
        format!("5-hour {short_prov} left")
    } else if lower.contains("daily") || win.window_duration_mins == Some(1440) {
        format!("Daily {short_prov} left")
    } else {
        format!("{} · {short_prov} left", win.label)
    }
}

/// Renders one provider card in Burndown mode with hero %, reserve/pace status, window switcher,
/// GPU gradient-filled burndown plot, dashed `Even pace` line, live glowing dot, and dotted
/// projection to reset.
pub(super) fn render_burndown_card(
    s: &AppState,
    prov: &ServerProvider,
    windows: &[ServerProviderUsageWindow],
    now_secs: i64,
    show_mode_toggle: bool,
    dark: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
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
    let win = pick_active_window(s, prov, windows);
    let remaining_pct = (100.0 - win.used_percent).clamp(0.0, 100.0);

    let timing = win
        .resets_at
        .as_deref()
        .and_then(parse_iso8601_utc_secs)
        .and_then(|reset_secs| {
            let dur_secs = (win.window_duration_mins? as i64) * 60;
            (dur_secs > 0).then_some((reset_secs - dur_secs, reset_secs, dur_secs))
        });

    let (reserve_pct, eta_runout, resets_short, daily_slice_hint) =
        if let Some((start_secs, reset_secs, dur_secs)) = timing {
            let left_secs = (reset_secs - now_secs).clamp(0, dur_secs);
            let expected_rem = (left_secs as f64 / dur_secs as f64) * 100.0;
            let reserve = remaining_pct - expected_rem;
            let (_, eta) = project_burn(start_secs, reset_secs, now_secs, remaining_pct);
            let resets_str = format_countdown_short(left_secs);
            let daily_hint = if dur_secs > 86_400 && left_secs > 0 {
                let days_left = (left_secs as f64 / 86_400.0).max(1.0);
                let per_day = remaining_pct / days_left;
                Some(format!("~{per_day:.0}%/day to clear before reset"))
            } else {
                None
            };
            (Some(reserve), eta, resets_str, daily_hint)
        } else {
            (None, None, String::new(), None)
        };

    let curve_color = if remaining_pct <= 10.0 {
        c.danger.fg
    } else if reserve_pct.is_some_and(|r| r <= -2.0) {
        c.warning.fg
    } else {
        c.success.fg
    };

    let (status_lead, status_color, status_tail) = match (reserve_pct, eta_runout) {
        (Some(r), None) if r >= 2.0 => {
            let tail = match daily_slice_hint {
                Some(hint) => format!("Lasts until reset · {hint}"),
                None if !resets_short.is_empty() => {
                    format!("Lasts until reset · resets in {resets_short}")
                }
                None => "Lasts until reset".to_owned(),
            };
            (format!("{r:.0}% in reserve"), c.success.fg, tail)
        }
        (Some(r), Some(eta)) if r <= -2.0 => (
            format!("{:.0}% ahead of pace", r.abs()),
            curve_color,
            format!("Runs out in ~{} (resets in {resets_short})", format_countdown_short(eta)),
        ),
        (Some(r), None) if r <= -2.0 => (
            format!("{:.0}% ahead of pace", r.abs()),
            curve_color,
            format!("Tight finish · resets in {resets_short}"),
        ),
        (Some(_), _) => (
            "Right on pace".to_owned(),
            c.success.fg,
            if resets_short.is_empty() {
                "Finishes right at reset".to_owned()
            } else {
                format!("Finishes right at reset ({resets_short})")
            },
        ),
        (None, _) => (
            format!("{remaining_pct:.0}% remaining"),
            c.text_base,
            "Reset time not reported".to_owned(),
        ),
    };

    let hero_num_font = TextStyle {
        size: 34.0,
        weight: 700.0,
        line_height: 38.0,
        tracking: -0.6,
        ..k.ty.body_medium
    };
    let hero_pct_font = TextStyle {
        size: 20.0,
        weight: 500.0,
        line_height: 28.0,
        ..k.ty.body_medium
    };
    let hero_title_font = TextStyle {
        size: 15.0,
        weight: 500.0,
        line_height: 22.0,
        ..k.ty.body_medium
    };
    let status_font = TextStyle {
        size: 13.0,
        weight: 500.0,
        line_height: 18.0,
        ..k.ty.body_medium
    };

    let title_row = row()
        .gap(8.0)
        .center_y()
        .child(
            row()
                .gap(1.0)
                .items_end()
                .child(num(format!("{remaining_pct:.0}"), hero_num_font, c.text_strong))
                .child(text("%").font(hero_pct_font).color(c.text_muted).pb(2.0)),
        )
        .child(provider_badge_mark(driver_key, 16.0, dark, k))
        .child(
            text(burndown_title_label(win, &provider_name))
                .font(hero_title_font)
                .color(c.text_muted)
                .truncate(),
        )
        .children((win.overage_allowed == Some(true)).then(|| {
            row()
                .key(format!("limit-overage/{}", win.id))
                .h(18.0)
                .px(6.0)
                .radius(999.0)
                .center_y()
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .child(text("Overage allowed").font(meta_font(k)).color(c.text_muted))
        }));

    let status_row = row()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(num(status_lead, status_font, status_color))
        .child(text(status_tail).font(status_font).color(c.text_muted));

    let mut right_controls = row().gap(8.0).center_y().shrink_by(0.0);
    if windows.len() > 1 {
        let mut picker = row()
            .px(2.0)
            .py(2.0)
            .gap(2.0)
            .radius(k.radius.md)
            .center_y()
            .fill(c.layer_02)
            .border(1.0, c.border_weak);
        let selection = neutral_selection_fill(k);
        for w in windows {
            let active = w.id == win.id;
            let inst_id = prov.instance_id.clone();
            let win_id = w.id.clone();
            picker = picker.child(
                row()
                    .key(format!("limit-win-pick/{}/{}", prov.instance_id, w.id))
                    .role("button")
                    .label(format!("Show {} burndown", w.label))
                    .a11y_selected(active)
                    .tab_stop(k)
                    .h(22.0)
                    .px(8.0)
                    .radius(k.radius.sm)
                    .center()
                    .cursor(Cursor::Pointer)
                    .fill(if active { selection } else { Color::TRANSPARENT })
                    .hover_fill(if active { selection } else { c.layer_03 })
                    .on_press(move |s: &mut AppState| {
                        s.select_limit_window(inst_id.clone(), win_id.clone());
                    })
                    .child(
                        text(short_window_label(w))
                            .font(if active {
                                meta_medium_font(k)
                            } else {
                                meta_font(k)
                            })
                            .color(if active { c.text_strong } else { c.text_muted })
                            .nowrap(),
                    ),
            );
        }
        right_controls = right_controls.child(picker);
    }
    if show_mode_toggle {
        right_controls = right_controls.child(render_limits_mode_toggle(s.limits_view_mode, k));
    }

    let hdr = row()
        .w_full()
        .items_start()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(title_row)
                .child(status_row),
        )
        .child(right_controls);

    let plot_section = if let Some((start_secs, reset_secs, dur_secs)) = timing {
        let hist_key = format!("{}/{}", prov.instance_id, win.id);
        let samples = s
            .persisted
            .usage_limit_history
            .get(&hist_key)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let curve_pts = build_curve_points(samples, start_secs, reset_secs, now_secs, remaining_pct);
        let (proj_end, _) = project_burn(start_secs, reset_secs, now_secs, remaining_pct);
        let columns = build_axis_columns(start_secs, reset_secs, dur_secs);
        let dividers: Vec<f32> = columns.iter().filter_map(|col| col.divider_frac).collect();

        let grid_col = c.border_weak.alpha(if dark { 0.50 } else { 0.65 });
        let pace_col = c.text_faint.alpha(if dark { 0.65 } else { 0.72 });
        let area_top = curve_color.alpha(if dark { 0.28 } else { 0.19 });
        let area_bot = curve_color.alpha(0.01);
        let halo_col = curve_color.alpha(0.24);
        let proj_col = curve_color.alpha(0.78);

        let canvas = canvas_with(move |[w, h], _| {
            let mut shape = Shape::new();
            if w <= 8.0 || h <= 16.0 {
                return shape;
            }
            let top = PLOT_TOP;
            let bot = (h - PLOT_BOT).max(top + 8.0);
            let span_y = bot - top;
            let y_of = |pct: f32| bot - (pct.clamp(0.0, 100.0) / 100.0) * span_y;

            // 1. Subtle vertical day/hour gridlines.
            for &frac in &dividers {
                let gx = (w * frac).round();
                shape = shape.segment([gx, top], [gx, bot], 1.0, LineCap::Butt, grid_col);
            }
            // Subtle bottom baseline.
            shape = shape.segment([0.0, bot], [w, bot], 1.0, LineCap::Butt, grid_col);

            // 2. Dashed "Even pace" diagonal from (0, 100%) to (w, 0%).
            let even_dash = StrokeStyle::new()
                .with_cap(LineCap::Round)
                .with_dash_array([3.0, 5.5]);
            shape = shape.stroke_styled(
                vec![[0.0, top], [w, bot]],
                false,
                1.35,
                even_dash,
                pace_col,
            );

            // 3. GPU vertical gradient shaded area fill + crisp burndown curve.
            let px_pts: Vec<[f32; 2]> = curve_pts
                .iter()
                .map(|&(xf, rem)| [(w * xf).clamp(0.0, w), y_of(rem)])
                .collect();
            if px_pts.len() >= 2 {
                let first_x = px_pts[0][0];
                let last_pt = *px_pts.last().unwrap();
                let mut poly = Vec::with_capacity(px_pts.len() + 2);
                poly.extend_from_slice(&px_pts);
                poly.push([last_pt[0], bot]);
                poly.push([first_x, bot]);
                shape = shape.fill_gradient(poly, ShapeGradient::vertical(area_top, area_bot));

                let curve_style = StrokeStyle::new()
                    .with_cap(LineCap::Round)
                    .with_join(LineJoin::Round);
                shape = shape.stroke_styled(px_pts.clone(), false, 2.25, curve_style, curve_color);
            }

            // 4. Dotted burn-rate projection from current point forward.
            if let Some(&now_pt) = px_pts.last() {
                let end_pt = [(w * proj_end.0).clamp(0.0, w), y_of(proj_end.1)];
                if (end_pt[0] - now_pt[0]).abs() >= 3.0 || (end_pt[1] - now_pt[1]).abs() >= 2.0 {
                    let proj_dash = StrokeStyle::new()
                        .with_cap(LineCap::Round)
                        .with_dash_array([2.0, 6.5]);
                    shape = shape.stroke_styled(vec![now_pt, end_pt], false, 2.0, proj_dash, proj_col);
                }

                // 5. Live glowing current point dot.
                let halo = Path::arc(now_pt, 7.5, 0.0, TAU).close();
                let dot = Path::arc(now_pt, 4.3, 0.0, TAU).close();
                shape = shape.fill_path(&halo, halo_col);
                shape = shape.fill_path(&dot, curve_color);
            }

            shape
        })
        .key(format!("limit-burndown-canvas/{}", win.id))
        .w_full()
        .h(BURNDOWN_PLOT_H);

        // Overlay canvas + subtle "Even pace" annotation sitting cleanly beside the diagonal.
        let stage = el()
            .w_full()
            .h(BURNDOWN_PLOT_H)
            .child(canvas)
            .child(
                row()
                    .pin(None, None, Some(108.0), Some(10.0))
                    .px(4.0)
                    .radius(3.0)
                    .fill(c.layer_01.alpha(0.85))
                    .child(
                        text("Even pace")
                            .font(meta_font(k))
                            .color(c.text_muted)
                            .nowrap(),
                    ),
            );

        let x_axis = row().w_full().children(columns.into_iter().map(|col_item| {
            row()
                .grow(1.0)
                .flex_basis(0.0)
                .min_w(0.0)
                .justify_center()
                .child(
                    text(col_item.label)
                        .font(meta_font(k))
                        .color(c.text_muted)
                        .nowrap(),
                )
        }));

        col()
            .key(format!("limit-win/{}", win.id))
            .w_full()
            .gap(6.0)
            .child(stage)
            .child(x_axis)
    } else {
        // Fallback when provider omitted `resets_at` or `window_duration_mins`.
        super::render_limit_window_row(win, curve_color, now_secs, k)
    };

    // Compact clickable footer for sibling windows (e.g. 5-hour session alongside Weekly).
    let sibling_windows: Vec<&ServerProviderUsageWindow> =
        windows.iter().filter(|w| w.id != win.id).collect();
    let siblings_strip = (!sibling_windows.is_empty()).then(|| {
        let mut strip = row().w_full().gap(8.0).flex_wrap().pt(2.0);
        for sw in sibling_windows {
            let rem = (100.0 - sw.used_percent).clamp(0.0, 100.0);
            let reset_txt = sw
                .resets_at
                .as_deref()
                .and_then(parse_iso8601_utc_secs)
                .map(|r| format!(" · resets {}", format_countdown_short((r - now_secs).max(0))))
                .unwrap_or_default();
            let inst_id = prov.instance_id.clone();
            let win_id = sw.id.clone();
            strip = strip.child(
                row()
                    .key(format!("limit-sibling/{}/{}", prov.instance_id, sw.id))
                    .role("button")
                    .label(format!("Inspect {}", sw.label))
                    .tab_stop(k)
                    .px(9.0)
                    .py(5.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .fill(c.layer_02.alpha(0.6))
                    .border(1.0, c.border_weak)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState| {
                        s.select_limit_window(inst_id.clone(), win_id.clone());
                    })
                    .child(text(sw.label.clone()).font(meta_font(k)).color(c.text_muted))
                    .child(num(format!("{rem:.0}% left"), meta_medium_font(k), c.text_strong))
                    .children((!reset_txt.is_empty()).then(|| faint_meta(reset_txt, k))),
            );
        }
        strip
    });

    col()
        .key(format!("limit-provider/{}", prov.instance_id))
        .w_full()
        .px(18.0)
        .py(18.0)
        .gap(14.0)
        .radius(12.0)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(hdr)
        .child(plot_section)
        .children(siblings_strip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burndown_curve_anchors_window_start_and_live_tip() {
        let start = 1_000_000;
        let reset = start + 7 * 86_400;
        let now = start + 4 * 86_400;
        let samples = vec![
            UsageLimitSample {
                at_secs: start + 86_400,
                remaining_pct: 88.0,
                resets_at_secs: Some(reset),
            },
            UsageLimitSample {
                at_secs: start + 2 * 86_400,
                remaining_pct: 70.0,
                resets_at_secs: Some(reset),
            },
        ];
        let pts = build_curve_points(&samples, start, reset, now, 46.0);
        assert_eq!(pts.first().copied(), Some((0.0, 100.0)));
        assert!((pts.last().unwrap().0 - (4.0 / 7.0)).abs() < 0.005);
        assert_eq!(pts.last().unwrap().1, 46.0);
    }

    #[test]
    fn projection_distinguishes_reserve_from_early_runout() {
        let start = 1_000_000;
        let reset = start + 100_000;
        let now = start + 50_000; // 50% elapsed

        // 70% remaining at 50% elapsed -> burning 30% per half -> projects 40% left at reset.
        let ((end_x, end_rem), eta) = project_burn(start, reset, now, 70.0);
        assert!((end_x - 1.0).abs() < 0.001);
        assert!((end_rem - 40.0).abs() < 0.1);
        assert!(eta.is_none());

        // 20% remaining at 50% elapsed -> burning 80% per 50_000s -> runs out in 12_500s (at x=0.625).
        let ((end_x2, end_rem2), eta2) = project_burn(start, reset, now, 20.0);
        assert!((end_x2 - 0.625).abs() < 0.005);
        assert_eq!(end_rem2, 0.0);
        assert_eq!(eta2, Some(12_500));
    }

    fn mk_win(
        id: &str,
        kind: &str,
        label: &str,
        mins: Option<u64>,
    ) -> ServerProviderUsageWindow {
        ServerProviderUsageWindow {
            id: id.to_owned(),
            kind: kind.to_owned(),
            label: label.to_owned(),
            used_percent: 25.0,
            resets_at: None,
            overage_allowed: None,
            window_duration_mins: mins,
        }
    }

    fn mk_prov(instance_id: &str, driver: &str) -> ServerProvider {
        ServerProvider {
            instance_id: instance_id.to_owned(),
            driver: driver.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn antigravity_defaults_to_primary_weekly_7d_window() {
        let prov = mk_prov("antigravity-default", "antigravity");
        let windows = vec![
            mk_win("gemini-5h", "session", "Session", Some(300)),
            mk_win("gemini-weekly", "weekly", "Weekly", Some(10_080)),
            mk_win("3p-5h", "session", "Claude and GPT session", Some(300)),
            mk_win("3p-weekly", "weekly", "Claude and GPT weekly", Some(10_080)),
        ];
        assert_eq!(default_active_window(&prov, &windows).id, "gemini-weekly");

        // Still picks primary Gemini 7d weekly even if third-party windows arrive first.
        let unsorted = vec![
            mk_win("3p-weekly", "weekly", "Claude and GPT weekly", Some(10_080)),
            mk_win("3p-5h", "session", "Claude and GPT session", Some(300)),
            mk_win("gemini-5h", "session", "Session", Some(300)),
            mk_win("gemini-weekly", "weekly", "Weekly", Some(10_080)),
        ];
        assert_eq!(default_active_window(&prov, &unsorted).id, "gemini-weekly");

        // Works when server omits `window_duration_mins` and uses legacy dotted labels.
        let legacy = vec![
            mk_win("gemini-5h", "session", "Gemini · 5-hour", None),
            mk_win("gemini-weekly", "weekly", "Gemini · Weekly", None),
            mk_win("3p-weekly", "weekly", "Claude and GPT · Weekly", None),
        ];
        assert_eq!(default_active_window(&prov, &legacy).id, "gemini-weekly");
    }

    #[test]
    fn all_providers_default_to_primary_weekly_window() {
        // Claude: primary `seven_day` wins over model-scoped `seven_day_*` and `monthly_spend`,
        // regardless of order or missing `window_duration_mins`.
        let claude = mk_prov("claude-code", "claudeAgent");
        let claude_wins = vec![
            mk_win("five_hour", "session", "Session", Some(300)),
            mk_win("seven_day_sonnet", "weekly", "Sonnet", Some(10_080)),
            mk_win("seven_day", "weekly", "Weekly", Some(10_080)),
            mk_win("monthly_spend", "monthly", "Monthly spend", Some(43_200)),
        ];
        assert_eq!(default_active_window(&claude, &claude_wins).id, "seven_day");

        let claude_sparse = vec![
            mk_win("five_hour", "session", "Session", None),
            mk_win("seven_day", "weekly", "Weekly", None),
        ];
        assert_eq!(default_active_window(&claude, &claude_sparse).id, "seven_day");

        // Codex: weekly `secondary` wins over 5h `primary` and monthly `individual`.
        let codex = mk_prov("codex", "codex");
        let codex_wins = vec![
            mk_win("primary", "session", "Session", Some(300)),
            mk_win("secondary", "weekly", "Weekly", Some(10_080)),
            mk_win("individual", "monthly", "Monthly credit limit", Some(43_200)),
        ];
        assert_eq!(default_active_window(&codex, &codex_wins).id, "secondary");

        // OpenCode: `go_weekly` wins over `go_rolling` and `go_monthly`.
        let opencode = mk_prov("opencode", "opencode");
        let opencode_wins = vec![
            mk_win("go_rolling", "session", "Go session", Some(300)),
            mk_win("go_weekly", "weekly", "Go weekly", Some(10_080)),
            mk_win("go_monthly", "monthly", "Go monthly", Some(43_200)),
        ];
        assert_eq!(default_active_window(&opencode, &opencode_wins).id, "go_weekly");

        // Muse: `weekly` wins over `session`.
        let muse = mk_prov("muse", "muse");
        let muse_wins = vec![
            mk_win("session", "session", "Session", Some(300)),
            mk_win("weekly", "weekly", "Weekly", Some(10_080)),
        ];
        assert_eq!(default_active_window(&muse, &muse_wins).id, "weekly");

        // Monthly-only provider (e.g. Cursor / Copilot) falls back to its first longest window.
        let cursor = mk_prov("cursor", "cursor");
        let cursor_wins = vec![
            mk_win("totalPercentUsed", "monthly", "Overall", Some(43_200)),
            mk_win("autoPercentUsed", "monthly", "Cursor Models", Some(43_200)),
            mk_win("apiPercentUsed", "monthly", "Other Models", Some(43_200)),
        ];
        assert_eq!(default_active_window(&cursor, &cursor_wins).id, "totalPercentUsed");
    }
}

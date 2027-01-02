#![forbid(unsafe_code)]

//! Compact top-bar usage indicator next to `Usage` and its click-to-peek usage & limits popover.

use rune::{
    Color, Cursor, El, LineCap, ScrollSpec, Shape, TextStyle, Tx, canvas_with, col, el, icon, row,
    text,
};
use rune_kit::{ButtonVariant, Kit, Placement, Popover};

use crate::app::usage_bar::{QuotaTone, QuotaWindowKind, QuotaWindowTarget};
use crate::app::{AppState, WorkspaceTab};
use crate::protocol::epoch_secs_now;
use crate::ui::theme::{
    ICON_REFRESH, TabStop as _, faint_meta, icon_tooltip, is_dark, meta_font, meta_medium_font,
    neutral_selection_fill, num, provider_badge_mark, provider_chart_color, small_button,
};
use crate::ui::usage_view::{format_tokens, format_usd};

/// Lightweight readout displayed in the compact pill beside the top-bar `Usage` tab.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UsagePillData {
    pub label: String,
    pub tone: QuotaTone,
    pub tooltip: String,
}

fn format_delta_compact(pct: f64) -> (String, bool) {
    let rounded = pct.round();
    let up = rounded >= 0.0;
    let sign = if up { "+" } else { "" };
    (format!("{sign}{rounded:.0}%"), up)
}

fn popover_bar_fracs(win: &QuotaWindowTarget) -> (f32, Option<f32>) {
    (
        (win.remaining_pct / 100.0).clamp(0.0, 1.0) as f32,
        win.time_left_pct
            .map(|rem| (rem / 100.0).clamp(0.0, 1.0) as f32),
    )
}

fn pace_progress_bar(
    remaining_frac: f32,
    time_left_frac: Option<f32>,
    fill_color: Color,
    track_color: Color,
    cutout_bg: Color,
    tick_color: Color,
) -> El {
    let frac = remaining_frac.clamp(0.0, 1.0);
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        if w <= 2.0 || h <= 1.0 {
            return shape;
        }
        let r = h * 0.5;
        shape = shape.rounded_rect([0.0, 0.0, w, h], r, track_color);
        let fw = (w * frac).clamp(0.0, w);
        if fw >= 1.5 {
            shape = shape.rounded_rect([0.0, 0.0, fw, h], r, fill_color);
        }
        if let Some(pace) = time_left_frac {
            let margin = 3.0_f32.min(w * 0.5);
            let px = (w * pace.clamp(0.0, 1.0)).clamp(margin, w - margin);
            shape = shape.rect([px - 2.0, 0.0, 4.0, h], cutout_bg);
            shape = shape.segment([px, 0.0], [px, h], 1.75, LineCap::Round, tick_color);
        }
        shape
    })
    .w_full()
    .h(5.0)
}

/// Resolves the compact pill readout beside `Usage`, or `None` when disconnected or nothing has
/// loaded yet.
pub fn usage_pill_data(s: &AppState, now_secs: i64) -> Option<UsagePillData> {
    if s.needs_connection() {
        return None;
    }
    let snap = s.usage_bar_snapshot(now_secs);
    let (label, spend_summary) = if snap.daily.has_data {
        if let Some(cost) = snap.daily.today_cost {
            let formatted = format_usd(cost);
            (formatted.clone(), Some(format!("Today {formatted}")))
        } else if snap.daily.today_tokens > 0 {
            let formatted = format_tokens(snap.daily.today_tokens);
            (formatted.clone(), Some(format!("Today {formatted} tok")))
        } else if !snap.windows.is_empty() {
            ("Limits".to_owned(), None)
        } else {
            return None;
        }
    } else if !snap.windows.is_empty() && !s.usage_bar.loading {
        ("Limits".to_owned(), None)
    } else {
        return None;
    };

    let tooltip = match (spend_summary, snap.top_hint) {
        (Some(spend), Some(hint)) => format!("{spend} · {hint}"),
        (Some(spend), None) => spend,
        (None, Some(hint)) => hint,
        (None, None) => "Today’s usage & limits".to_owned(),
    };

    Some(UsagePillData {
        label,
        tone: snap.next_pill_tone,
        tooltip,
    })
}

/// Compact pill beside `Usage` in the top navigation bar; clicking opens the quick-peek popover.
pub fn usage_pill(data: &UsagePillData, popover_open: bool, k: &Kit) -> El {
    let c = &k.c;
    let selection = neutral_selection_fill(k);
    let dot_color = match data.tone {
        QuotaTone::Warning => Some(c.warning.fg),
        QuotaTone::Success => Some(c.success.fg),
        QuotaTone::Neutral => None,
    };
    let pill = row()
        .role("button")
        .label(format!(
            "Today’s usage: {}. Toggle usage and limits breakdown",
            data.label
        ))
        .expanded(popover_open)
        .tab_stop(k)
        .h(20.0)
        .px(7.0)
        .gap(5.0)
        .radius(10.0)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(if popover_open { selection } else { c.layer_02 })
        .hover_fill(if popover_open { selection } else { c.layer_03 })
        .on_press(|s: &mut AppState| s.toggle_usage_bar_popover())
        .children(dot_color.map(|col| {
            el().size(5.0, 5.0)
                .radius(2.5)
                .shrink_by(0.0)
                .fill(col)
                .a11y_hidden()
        }))
        .child(num(
            data.label.clone(),
            TextStyle::new(11.0, 500.0).lh(14.0),
            if popover_open {
                c.text_strong
            } else {
                c.text_muted
            },
        ));

    icon_tooltip(pill, "nav-usage-pill", data.tooltip.clone(), None, Placement::Bottom)
}

fn render_popover_window_row(win: &QuotaWindowTarget, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let bar_col = provider_chart_color(&win.provider_key, dark);
    let target_col = if win.is_cleared {
        c.success.fg
    } else if win.is_behind_pace {
        c.warning.fg
    } else {
        c.text_strong
    };
    let name_line = if win.short_window.is_empty() {
        win.short_provider.clone()
    } else {
        format!("{} {}", win.short_provider, win.short_window)
    };
    let reset_line = if win.resets_short.is_empty() {
        String::new()
    } else {
        format!("· resets {}", win.resets_short)
    };

    let (remaining_frac, time_left_frac) = popover_bar_fracs(win);

    col()
        .key(format!("quota-win/{}", win.window_id))
        .w_full()
        .px(9.0)
        .py(7.0)
        .gap(5.0)
        .radius(k.radius.sm)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(provider_badge_mark(&win.provider_key, 14.0, dark, k))
                .child(
                    text(name_line)
                        .font(meta_medium_font(k))
                        .color(c.text_strong)
                        .nowrap(),
                )
                .children((!reset_line.is_empty()).then(|| {
                    text(reset_line)
                        .font(meta_font(k))
                        .color(c.text_faint)
                        .shrink()
                        .min_w(0.0)
                        .truncate()
                }))
                .child(el().grow(1.0))
                .child(num(win.target_label.clone(), meta_medium_font(k), target_col)),
        )
        .child(pace_progress_bar(
            remaining_frac,
            time_left_frac,
            bar_col,
            c.layer_03,
            c.layer_01,
            c.text_muted,
        ))
}

/// Mounts the click-to-peek usage & limits popover below `nav-usage-pill`.
pub fn mount_usage_bar_popover(s: &AppState, show_pill: bool, k: &Kit, layer: &mut Vec<El>) {
    if !show_pill || !s.usage_bar.popover_open {
        return;
    }
    let c = &k.c;
    let dark = is_dark(k);
    let now_secs = epoch_secs_now().div_euclid(60) * 60;
    let snap = s.usage_bar_snapshot(now_secs);

    let eyebrow_font = TextStyle::new(10.0, 600.0).lh(13.0);
    let stat_font = TextStyle::new(15.0, 650.0).lh(20.0);

    let refresh_btn = row()
        .key("quota-refresh")
        .role("button")
        .tab_stop(k)
        .label("Refresh usage and limits")
        .size(22.0, 22.0)
        .radius(k.radius.sm)
        .center()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState| s.refresh_usage_bar_now())
        .child(icon(&ICON_REFRESH, 12.0).color(c.icon_muted));

    let open_usage_btn = row()
        .key("quota-open-usage")
        .role("button")
        .tab_stop(k)
        .label("Open Usage page")
        .h(22.0)
        .px(7.0)
        .radius(k.radius.sm)
        .center()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.close_usage_bar_popover();
            s.switch_tab(WorkspaceTab::Usage);
            s.apply_pending_layout_effects(tx);
        })
        .child(text("Usage").font(meta_medium_font(k)).color(c.text_base).nowrap());

    let header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text("Today’s usage")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(el().grow(1.0))
        .child(refresh_btn)
        .child(open_usage_btn);

    let cost_val = if snap.daily.has_data {
        snap.daily
            .today_cost
            .map_or_else(|| "—".to_owned(), format_usd)
    } else {
        "—".to_owned()
    };
    let yest_cost_sub = if snap.daily.has_data {
        snap.daily
            .yesterday_cost
            .map_or_else(|| "Yesterday: —".to_owned(), |v| format!("Yesterday: {}", format_usd(v)))
    } else if s.usage_bar.loading {
        "Loading daily summary…".to_owned()
    } else {
        "Yesterday: —".to_owned()
    };
    let tok_val = if snap.daily.has_data {
        format_tokens(snap.daily.today_tokens)
    } else {
        "—".to_owned()
    };
    let yest_tok_sub = if snap.daily.has_data {
        format!("Yesterday: {}", format_tokens(snap.daily.yesterday_tokens))
    } else {
        "Yesterday: —".to_owned()
    };

    let stat_card = |key: &'static str,
                     eyebrow: &'static str,
                     val: String,
                     delta: Option<f64>,
                     sub: String| {
        let mut val_row = row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(num(val, stat_font, c.text_strong));
        if let Some(pct) = delta {
            let (txt, up) = format_delta_compact(pct);
            val_row = val_row.child(num(
                txt,
                meta_medium_font(k),
                if up { c.success.fg } else { c.warning.fg },
            ));
        }
        col()
            .key(key)
            .grow(1.0)
            .flex_basis(0.0)
            .min_w(0.0)
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .radius(k.radius.sm)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(text(eyebrow).font(eyebrow_font).color(c.text_faint))
            .child(val_row)
            .child(text(sub).font(meta_font(k)).color(c.text_muted).truncate())
    };

    let stats_row = row()
        .w_full()
        .gap(8.0)
        .child(stat_card(
            "quota-card-cost",
            "TODAY",
            cost_val,
            snap.daily.cost_delta_pct,
            yest_cost_sub,
        ))
        .child(stat_card(
            "quota-card-tokens",
            "TOKENS",
            tok_val,
            snap.daily.tokens_delta_pct,
            yest_tok_sub,
        ));

    let mut limits_hdr = row()
        .w_full()
        .center_y()
        .child(text("LIMITS").font(eyebrow_font).color(c.text_faint))
        .child(el().grow(1.0));
    if snap.goal_cleared {
        limits_hdr = limits_hdr.child(
            text("Cleared ✓")
                .font(meta_medium_font(k))
                .color(c.success.fg)
                .nowrap(),
        );
    }

    let limits_body = if snap.windows.is_empty() {
        row()
            .key("quota-limits-empty")
            .w_full()
            .px(10.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .child(
                text("No provider quota limits loaded yet.")
                    .font(meta_font(k))
                    .color(c.text_muted)
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            )
            .child(
                small_button("quota-limits-refresh", "Refresh", ButtonVariant::Outline)
                    .on_press(|s: &mut AppState| s.refresh_provider_limits())
                    .build(k),
            )
    } else {
        let mut list = col().w_full().gap(6.0);
        for win in &snap.windows {
            list = list.child(render_popover_window_row(win, dark, k));
        }
        if snap.windows.len() > 5 {
            list.h(240.0).scroll(ScrollSpec { stick_bottom: false })
        } else {
            list
        }
    };

    let has_multi_day = snap
        .windows
        .iter()
        .any(|w| w.kind == QuotaWindowKind::MultiDay);
    let footnote = (!snap.windows.is_empty()).then(|| {
        faint_meta(
            if has_multi_day {
                "Tick marks time left · weekly targets pace remaining % to reset."
            } else {
                "Tick marks time left."
            },
            k,
        )
        .wrap()
    });

    let body = col()
        .key("quota-popover")
        .w_full()
        .gap(10.0)
        .child(header)
        .child(stats_row)
        .child(col().w_full().gap(6.0).child(limits_hdr).child(limits_body))
        .children(footnote);

    Popover::new("quota-popover-shell")
        .anchor_key("nav-usage-pill")
        .placement(Placement::BottomStart)
        .gutter(6.0)
        .padding(12.0)
        .width(368.0)
        .label("Today’s usage and limits")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| s.close_usage_bar_popover())
        .child(body)
        .build_overlay(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::usage_bar::compute_window_target;
    use crate::protocol::{
        ServerProvider, ServerProviderUsageWindow, iso8601_utc_from_epoch_secs,
    };
    use crate::ui::usage_view::limit_bar_fracs;

    #[test]
    fn popover_bar_matches_usage_limits_bar_orientation() {
        let now = 1_700_000_000;
        let prov = ServerProvider {
            instance_id: "claude-code".to_owned(),
            driver: "claude".to_owned(),
            display_name: Some("Claude".to_owned()),
            ..Default::default()
        };

        let cases = [
            // 5h window: 2% used (98% left), 3h 54m left (78% time left).
            (2.0, Some(3 * 3600 + 54 * 60), Some(300)),
            // 7d window: 15% used (85% left), 1d 14h left (~22.6% time left).
            (15.0, Some(38 * 3600), Some(10_080)),
            // Expired window: 100% used (0% left), reset already passed.
            (100.0, Some(-60), Some(300)),
            // Missing reset timestamp: fill still tracks remaining %, tick omitted.
            (40.0, None, Some(300)),
        ];

        for (used_percent, reset_offset, duration_mins) in cases {
            let win = ServerProviderUsageWindow {
                id: "w".to_owned(),
                kind: "session".to_owned(),
                label: "Window".to_owned(),
                used_percent,
                resets_at: reset_offset.map(|dt| iso8601_utc_from_epoch_secs(now + dt)),
                overage_allowed: None,
                window_duration_mins: duration_mins,
            };
            let target = compute_window_target(&prov, &win, now, 12 * 3600);
            let (pop_fill, pop_tick) = popover_bar_fracs(&target);
            let (lim_fill, lim_tick) = limit_bar_fracs(&win, now);

            assert!(
                (pop_fill - lim_fill).abs() < 1e-5,
                "fill mismatch for used={used_percent}: popover={pop_fill}, limits={lim_fill}"
            );
            match (pop_tick, lim_tick) {
                (Some(pt), Some(lt)) => assert!(
                    (pt - lt).abs() < 1e-5,
                    "tick mismatch for offset={reset_offset:?}: popover={pt}, limits={lt}"
                ),
                (None, None) => {}
                other => panic!("tick presence mismatch: {other:?}"),
            }
        }
    }
}

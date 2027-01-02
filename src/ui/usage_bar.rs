#![forbid(unsafe_code)]

//! Slim 26px bottom usage status bar (daily spend/tokens vs. yesterday + daily quota target +
//! streak), fallback compact top-bar Usage pill when the status bar is hidden, and their
//! click-to-peek quota breakdown popover.

use std::hash::{Hash, Hasher};

use rune::{
    Color, Cursor, El, LineCap, ScrollSpec, Shape, TextStyle, Tx, canvas_with, col, el, icon, row,
    text,
};
use rune_kit::{ButtonVariant, Kit, Placement, Popover};

use crate::app::usage_bar::{QuotaTone, QuotaWindowKind, QuotaWindowTarget};
use crate::app::{AppState, WorkspaceTab};
use crate::protocol::epoch_secs_now;
use crate::ui::custom;
use crate::ui::theme::{
    FastHasher, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, ICON_FLAME, ICON_REFRESH, TabStop as _,
    faint_meta, h_hairline, icon_tooltip, is_dark, meta_font, meta_medium_font,
    neutral_selection_fill, num, provider_badge_mark, provider_chart_color, small_button,
    v_hairline,
};
use crate::ui::usage_view::{format_tokens, format_usd};

pub const USAGE_STATUS_BAR_H: f32 = 26.0;

/// Lightweight readout displayed in the compact pill beside the top-bar `Usage` tab when the
/// bottom usage status bar is hidden.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UsagePillData {
    pub label: String,
    pub tone: QuotaTone,
    pub tooltip: String,
}

fn format_delta(pct: f64, verbose: bool) -> (String, bool) {
    let rounded = pct.round();
    let up = rounded >= 0.0;
    let arrow = if up { "▲" } else { "▼" };
    let sign = if up { "+" } else { "" };
    let suffix = if verbose { " vs yest" } else { "" };
    (format!("{arrow} {sign}{rounded:.0}%{suffix}"), up)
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

fn micro_progress_bar(
    width: f32,
    height: f32,
    fill_frac: f32,
    fill_color: Color,
    track_color: Color,
) -> El {
    let frac = fill_frac.clamp(0.0, 1.0);
    canvas_with(move |[w, h], _| {
        let mut shape = Shape::new();
        if w <= 1.0 || h <= 1.0 {
            return shape;
        }
        let r = h * 0.5;
        shape = shape.rounded_rect([0.0, 0.0, w, h], r, track_color);
        let fw = (w * frac).clamp(0.0, w);
        if fw >= 1.5 {
            shape = shape.rounded_rect([0.0, 0.0, fw, h], r, fill_color);
        }
        shape
    })
    .size(width, height)
    .shrink_by(0.0)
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

/// Height reserved by the built-in usage status bar (`0.0` when hidden or disconnected).
pub fn height(s: &AppState) -> f32 {
    if s.shows_usage_status_bar() {
        USAGE_STATUS_BAR_H
    } else {
        0.0
    }
}

/// Resolves the compact pill readout beside `Usage` when the bottom usage status bar is hidden,
/// or `None` when the bottom bar is shown, disconnected, or nothing has loaded yet.
pub fn usage_pill_data(s: &AppState, now_secs: i64) -> Option<UsagePillData> {
    if s.needs_connection() || s.shows_usage_status_bar() {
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

/// Compact pill beside `Usage` in the top navigation bar (shown when the bottom status bar is
/// hidden); clicking opens the quick-peek popover.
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

/// Slim 26px bottom bar showing streak, today's spend/tokens vs. yesterday, daily quota target,
/// and a clickable quota nudge pill that opens the quick-peek breakdown popover.
pub fn usage_status_bar(s: &AppState, bar_w: f32, k: &Kit) -> Option<El> {
    if !s.shows_usage_status_bar() {
        return None;
    }
    let dark = is_dark(k);
    // Bucket to whole minutes outside `memo(...)` so `RUNE_VERIFY_MEMO=panic` sees identical
    // geometry across back-to-back renders within the same frame.
    let now_min = epoch_secs_now().div_euclid(60);
    let now_secs = now_min * 60;
    let snap = s.usage_bar_snapshot(now_secs);

    let tier = if bar_w >= 960.0 {
        2u8
    } else if bar_w >= 760.0 {
        1u8
    } else {
        0u8
    };
    let popover_open = s.usage_bar.popover_open;
    let loading = s.usage_bar.loading;

    let mut vh = FastHasher::new();
    (dark, tier, popover_open, loading, now_min).hash(&mut vh);
    (
        snap.daily.has_data,
        snap.daily.today_cost.map(f64::to_bits),
        snap.daily.yesterday_cost.map(f64::to_bits),
        snap.daily.today_tokens,
        snap.daily.yesterday_tokens,
        snap.daily.cost_delta_pct.map(f64::to_bits),
        snap.daily.tokens_delta_pct.map(f64::to_bits),
    )
        .hash(&mut vh);
    (
        snap.daily_target_pct,
        snap.goal_cleared,
        snap.streak_days,
        &snap.next_pill_text,
        &snap.next_pill_short,
        snap.next_pill_tone as u8,
    )
        .hash(&mut vh);
    let ver = vh.finish();

    Some(custom::memo("quota-bar", ver, || {
        let c = &k.c;
        let label_font = TextStyle::new(11.0, 450.0).lh(14.0);
        let strong_font = TextStyle::new(11.0, 600.0).lh(14.0);
        let pill_font = TextStyle::new(10.5, 600.0).lh(13.0);

        let mut left = row().gap(7.0).center_y().shrink_by(0.0);

        if snap.streak_days > 0 && tier >= 1 {
            let (flame_col, pill_bg, pill_border) = if snap.goal_cleared {
                (c.success.fg, c.success.fg.alpha(0.14), c.success.fg.alpha(0.28))
            } else {
                (c.warning.fg, c.layer_02, c.border_weak)
            };
            left = left.child(
                row()
                    .key("quota-streak")
                    .h(18.0)
                    .px(6.0)
                    .gap(3.0)
                    .radius(999.0)
                    .center_y()
                    .shrink_by(0.0)
                    .fill(pill_bg)
                    .border(1.0, pill_border)
                    .child(icon(&ICON_FLAME, 11.0).color(flame_col))
                    .child(num(format!("{}d", snap.streak_days), pill_font, c.text_strong)),
            );
        }

        let mut today_btn = row()
            .role("button")
            .label("Today's usage. Open Usage page")
            .tab_stop(k)
            .h(20.0)
            .px(5.0)
            .gap(5.0)
            .radius(4.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_usage_bar_popover();
                s.switch_tab(WorkspaceTab::Usage);
                s.apply_pending_layout_effects(tx);
            });

        if snap.daily.has_data {
            today_btn = today_btn.child(text("Today").font(label_font).color(c.text_muted).nowrap());
            match snap.daily.today_cost {
                Some(cost) => {
                    today_btn = today_btn.child(num(format_usd(cost), strong_font, c.text_strong));
                    if tier >= 2 && snap.daily.today_tokens > 0 {
                        today_btn = today_btn.child(num(
                            format!("· {}", format_tokens(snap.daily.today_tokens)),
                            label_font,
                            c.text_muted,
                        ));
                    }
                }
                None => {
                    today_btn = today_btn.child(num(
                        format!("{} tok", format_tokens(snap.daily.today_tokens)),
                        strong_font,
                        c.text_strong,
                    ));
                }
            }
            let delta = if snap.daily.today_cost.is_some() {
                snap.daily.cost_delta_pct.or(snap.daily.tokens_delta_pct)
            } else {
                snap.daily.tokens_delta_pct
            };
            if let Some(pct) = delta
                && tier >= 1
            {
                let (txt, up) = format_delta(pct, tier >= 2);
                let col = if up { c.success.fg } else { c.warning.fg };
                today_btn = today_btn.child(
                    num(txt, strong_font, col)
                        .key("quota-delta"),
                );
            }
        } else if loading {
            today_btn = today_btn.child(
                text("Loading usage…")
                    .font(label_font)
                    .color(c.text_faint)
                    .nowrap(),
            );
        } else {
            today_btn = today_btn
                .child(text("Today").font(label_font).color(c.text_muted).nowrap())
                .child(num("—", strong_font, c.text_muted));
        }

        left = left.child(icon_tooltip(
            today_btn,
            "quota-today",
            "Open Usage",
            Some("⌘4"),
            Placement::Top,
        ));

        let mut right = row().gap(8.0).center_y().shrink_by(0.0);

        if let Some(pct) = snap.daily_target_pct
            && tier >= 1
        {
            let bar_col = if snap.goal_cleared {
                c.success.fg
            } else if pct < 70 {
                c.warning.fg
            } else {
                c.text_accent
            };
            let track_col = c.layer_03;
            let mut goal_group = row().key("quota-goal").gap(6.0).center_y().shrink_by(0.0);
            if tier >= 2 {
                goal_group = goal_group.child(
                    text("Daily target")
                        .font(label_font)
                        .color(c.text_muted)
                        .nowrap(),
                );
            }
            goal_group = goal_group
                .child(micro_progress_bar(52.0, 5.0, pct as f32 / 100.0, bar_col, track_col))
                .child(num(format!("{pct}%"), strong_font, c.text_strong));
            right = right
                .child(goal_group)
                .child(v_hairline(k).key("quota-div").h(11.0).shrink_by(0.0));
        }

        let (pill_bg, pill_border, pill_fg, pill_hover) = match snap.next_pill_tone {
            QuotaTone::Warning => (
                c.warning.fg.alpha(0.14),
                c.warning.fg.alpha(0.32),
                c.warning.fg,
                c.warning.fg.alpha(0.22),
            ),
            QuotaTone::Success => (
                c.success.fg.alpha(0.14),
                c.success.fg.alpha(0.30),
                c.success.fg,
                c.success.fg.alpha(0.22),
            ),
            QuotaTone::Neutral => (c.layer_02, c.border_weak, c.text_base, c.layer_03),
        };
        let pill_text = if tier >= 2 {
            snap.next_pill_text.clone()
        } else {
            snap.next_pill_short.clone()
        };
        let chevron = if popover_open {
            &ICON_CHEVRON_DOWN
        } else {
            &ICON_CHEVRON_UP
        };
        let trigger = row()
            .role("button")
            .label("Toggle daily usage and quota reset breakdown")
            .expanded(popover_open)
            .tab_stop(k)
            .h(19.0)
            .px(8.0)
            .gap(5.0)
            .radius(999.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(pill_bg)
            .border(1.0, pill_border)
            .hover_fill(pill_hover)
            .on_press(|s: &mut AppState| s.toggle_usage_bar_popover())
            .child(num(pill_text, pill_font, pill_fg))
            .child(icon(chevron, 9.0).color(pill_fg));

        right = right.child(icon_tooltip(
            trigger,
            "quota-trigger",
            "Today’s usage & quota targets",
            None,
            Placement::Top,
        ));

        col()
            .label("Usage status bar")
            .w_full()
            .h(USAGE_STATUS_BAR_H)
            .shrink_by(0.0)
            .fill(c.bg_base)
            .child(h_hairline(k).key("quota-bar-div"))
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .px(12.0)
                    .gap(8.0)
                    .center_y()
                    .child(left)
                    .child(el().grow(1.0).min_w(8.0))
                    .child(right),
            )
    }))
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

/// Mounts the click-to-peek daily usage & quota reset popover anchored above `quota-trigger`
/// when the bottom status bar is shown, or below `nav-usage-pill` when the status bar is hidden.
pub fn mount_usage_bar_popover(s: &AppState, show_pill: bool, k: &Kit, layer: &mut Vec<El>) {
    if !s.usage_bar.popover_open {
        return;
    }
    let (anchor_key, placement) = if s.shows_usage_status_bar() {
        ("quota-trigger", Placement::TopEnd)
    } else if show_pill {
        ("nav-usage-pill", Placement::BottomStart)
    } else {
        return;
    };
    let c = &k.c;
    let dark = is_dark(k);
    let now_secs = epoch_secs_now().div_euclid(60) * 60;
    let snap = s.usage_bar_snapshot(now_secs);

    let eyebrow_font = TextStyle::new(10.0, 600.0).lh(13.0);
    let stat_font = TextStyle::new(15.0, 650.0).lh(20.0);

    let mut header = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(
            text("Today’s usage & reset targets")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(el().grow(1.0));

    if snap.streak_days > 0 {
        let (flame_col, bg, border) = if snap.goal_cleared {
            (c.success.fg, c.success.fg.alpha(0.14), c.success.fg.alpha(0.28))
        } else {
            (c.warning.fg, c.layer_02, c.border_weak)
        };
        header = header.child(
            row()
                .key("quota-pop-streak")
                .h(20.0)
                .px(7.0)
                .gap(4.0)
                .radius(999.0)
                .center_y()
                .shrink_by(0.0)
                .fill(bg)
                .border(1.0, border)
                .child(icon(&ICON_FLAME, 11.0).color(flame_col))
                .child(num(
                    format!("{}d streak", snap.streak_days),
                    TextStyle::new(10.5, 600.0).lh(13.0),
                    c.text_strong,
                )),
        );
    }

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

    header = header.child(refresh_btn).child(open_usage_btn);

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
            "TODAY VS YESTERDAY",
            cost_val,
            snap.daily.cost_delta_pct,
            yest_cost_sub,
        ))
        .child(stat_card(
            "quota-card-tokens",
            "TOKENS TODAY",
            tok_val,
            snap.daily.tokens_delta_pct,
            yest_tok_sub,
        ));

    let mut targets_hdr = row()
        .w_full()
        .center_y()
        .child(text("TO USE BEFORE RESET").font(eyebrow_font).color(c.text_faint))
        .child(el().grow(1.0));
    if let Some(pct) = snap.daily_target_pct {
        targets_hdr = targets_hdr.child(num(
            if snap.goal_cleared {
                "100% daily target ✓".to_owned()
            } else {
                format!("{pct}% daily target")
            },
            meta_medium_font(k),
            if snap.goal_cleared {
                c.success.fg
            } else {
                c.text_muted
            },
        ));
    }

    let targets_body = if snap.windows.is_empty() {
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
        .child(col().w_full().gap(6.0).child(targets_hdr).child(targets_body))
        .children(footnote);

    Popover::new("quota-popover-shell")
        .anchor_key(anchor_key)
        .placement(placement)
        .gutter(6.0)
        .padding(12.0)
        .width(384.0)
        .label("Today’s usage and reset targets")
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

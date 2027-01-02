#![forbid(unsafe_code)]

//! Toolbar Activity Bell + Peek Tray notification system:
//! - Calm bell trigger in the top-right toolbar (left of host pressure / server menu).
//! - Quiet solo micro-confirmations (`Copied…`, `Marked read`, `Draft stashed`) morph inline
//!   inside the toolbar bell slot so they never overlay workspace content.
//! - Actionable / live notices, warnings, and errors peek cleanly beneath the bell (clearing
//!   the Hub status ribbon, thread find bar, and browser address bar) and pause on hover.
//! - Clicking the bell opens a retrievable history tray so faded actions (`Open ↗`, `Undo`,
//!   `Show`) remain accessible.

use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, El, ScrollSpec, TextStyle, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit, Placement, Popover};

use crate::app::{
    AppState, NotificationHistoryItem, ToastAction, ToastItem, ToastTone,
};
use crate::ui::custom;
use crate::ui::theme::{
    self, Button, CONTROL_H_TOOLBAR, FastHasher, ICON_ALERT_TRIANGLE, ICON_ARROW_UP_RIGHT,
    ICON_BELL, ICON_WIFI_OFF, TabStop as _, h_hairline, icon_tooltip, is_dark, loading_spinner,
    meta_font, meta_medium_font, neutral_selection_fill, num, status_dot,
};

/// Host window for the floating notification peek cards and history tray.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ToastHost<'a> {
    Main {
        /// Width of the top toolbar (matches the width passed to `toolbar_bell_button`).
        toolbar_w: f32,
        /// Height of the top chrome (toolbar + optional Hub status ribbon).
        top_chrome_h: f32,
    },
    ThreadPopout {
        thread_id: &'a str,
    },
}

enum ToastPlacement {
    /// Anchored beneath an element, right-aligned to its trailing edge.
    BelowEndAnchor { key: String, gap: f32 },
    /// Pinned at top-right of a popout window (below the popout header).
    TopRight { top: f32, right: f32 },
    /// Pinned centered at window bottom (only over blocking modals or popout dialogs).
    BottomCenter { bottom: f32 },
}

fn resolve_toast_placement(s: &AppState, host: ToastHost<'_>) -> ToastPlacement {
    match host {
        ToastHost::ThreadPopout { thread_id } => {
            if s.pending_rollback
                .as_ref()
                .is_some_and(|p| p.in_popout && p.target.thread_id == thread_id)
                || s.runtime_requests.popout_reviews.contains_key(thread_id)
            {
                return ToastPlacement::BottomCenter { bottom: 16.0 };
            }
            ToastPlacement::TopRight {
                top: 48.0,
                right: 14.0,
            }
        }
        ToastHost::Main { top_chrome_h, .. } => {
            // Over blocking modals or the centered New Work popup, pin at window bottom-center so
            // dialog close buttons and headers stay unobstructed.
            if s.has_blocking_modal() || s.is_master_new_work_popup_visible() {
                return ToastPlacement::BottomCenter { bottom: 16.0 };
            }

            // Clear trusted browser address bar in the right panel while staying above the
            // bottom browser control banner.
            if s.on_threads_page() && s.is_browser_visible() {
                return ToastPlacement::BelowEndAnchor {
                    key: "browser-chrome".to_owned(),
                    gap: 8.0,
                };
            }

            // Clear the top-right in-thread find bar when open.
            if s.on_threads_page() && s.thread_find_open && !s.is_right_panel_maximized() {
                return ToastPlacement::BelowEndAnchor {
                    key: "thread-find-bar".to_owned(),
                    gap: 8.0,
                };
            }

            // Anchor right below the toolbar bell; when the Hub status ribbon sits below the
            // toolbar, clear it so `+ New work` and status pills remain clickable.
            let ribbon_extra = if s.shows_hub_status_ribbon() {
                crate::ui::master_home::MASTER_RIBBON_TOTAL_H
            } else {
                0.0
            };
            // The bell button is 26pt tall vertically centered in the toolbar (~38-42pt), so add
            // the remaining toolbar clearance plus 6pt breathing room below the hairline.
            let toolbar_h = (top_chrome_h - ribbon_extra).max(CONTROL_H_TOOLBAR);
            let below_bell_to_seam = ((toolbar_h - CONTROL_H_TOOLBAR) * 0.5).max(4.0);
            ToastPlacement::BelowEndAnchor {
                key: "notifications-bell".to_owned(),
                gap: below_bell_to_seam + ribbon_extra + 6.0,
            }
        }
    }
}

/// Top-right toolbar notification bell trigger. Morphs inline into a compact confirmation pill
/// for solo micro-confirmations (`Copied…`, `Marked read`, `Draft stashed`), highlights with an
/// active count badge when notices or alerts are live, and opens the history tray on press.
pub(crate) fn toolbar_bell_button(s: &AppState, toolbar_w: f32, k: &Kit) -> El {
    let dark = is_dark(k);
    let inline_micro = s.inline_micro_toast(toolbar_w);
    let tray_open = s.toasts.tray_open;
    let has_error = s.error_banner.is_some();
    let has_freeze = s.host_freeze_toast.is_some();
    let has_offline = !s.shows_composer_offline_banner() && s.offline_banner_copy().is_some();
    let has_warning = has_freeze || has_offline;
    let visible = s.visible_toasts();
    let active_count = visible.len()
        + usize::from(has_error)
        + usize::from(has_freeze)
        + usize::from(has_offline);
    let unread_count = s.unread_notification_count();
    let hovered = s.toasts.hovered;
    let micro_key = inline_micro
        .as_ref()
        .map(|m| (m.id, m.title.as_str(), hovered));

    let mut vh = FastHasher::new();
    (
        dark,
        tray_open,
        has_error,
        has_warning,
        active_count,
        unread_count,
    )
        .hash(&mut vh);
    micro_key.hash(&mut vh);
    let ver = vh.finish();

    custom::memo("notifications-bell", ver, || {
        let c = &k.c;
        if let Some(micro) = inline_micro {
            let id = micro.id;
            let pill = row()
                .key("banner-notice")
                .role("button")
                .tab_stop(k)
                .label(format!("{} — open notifications", micro.title))
                .h(CONTROL_H_TOOLBAR)
                .max_w(220.0)
                .pl(9.0)
                .pr(4.0)
                .gap(6.0)
                .radius(999.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.success.fg.alpha(if hovered { 0.16 } else { 0.11 }))
                .hover_fill(c.success.fg.alpha(0.18))
                .border(
                    1.0,
                    c.success.fg.alpha(if hovered { 0.52 } else { 0.34 }),
                )
                .cursor(Cursor::Pointer)
                .on_hover_change(|s: &mut AppState, over: bool, _: &mut Tx| {
                    s.set_toast_stack_hovered(over);
                })
                .on_press(|s: &mut AppState| s.toggle_notifications_tray())
                .child(status_dot(c.success.fg).shrink_by(0.0))
                .child(
                    text(micro.title)
                        .shrink()
                        .min_w(0.0)
                        .font(meta_medium_font(k))
                        .color(c.text_strong)
                        .truncate(),
                )
                .child(
                    theme::close_icon_btn(18.0, "Dismiss notice", k)
                        .key("banner-notice-dismiss")
                        .tab_stop(k)
                        .on_press(move |s: &mut AppState| s.dismiss_toast(id)),
                );
            return row()
                .key("notifications-bell")
                .shrink_by(0.0)
                .center_y()
                .child(pill);
        }

        let count_font = TextStyle::new(10.0, 600.0).lh(12.0);
        let label = if has_error {
            "Notifications (error active)".to_owned()
        } else if active_count > 0 {
            format!("Notifications ({active_count} active)")
        } else if unread_count > 0 {
            format!("Notifications ({unread_count} unread)")
        } else {
            "Notifications".to_owned()
        };

        let mut btn = row()
            .role("button")
            .tab_stop(k)
            .label(label.clone())
            .expanded(tray_open)
            .h(CONTROL_H_TOOLBAR)
            .radius(k.radius.sm)
            .center()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .on_press(|s: &mut AppState| s.toggle_notifications_tray());

        if has_error || has_warning || active_count > 0 {
            let tint = if has_error {
                c.danger.fg
            } else if has_warning {
                c.warning.fg
            } else {
                c.info.fg
            };
            let bg_base = if has_error {
                c.danger.fg
            } else if has_warning {
                c.warning.fg
            } else {
                c.bg_accent
            };
            let badge_txt = if active_count > 9 {
                "9+".to_owned()
            } else {
                active_count.to_string()
            };
            btn = btn
                .px(7.0)
                .gap(5.0)
                .fill(bg_base.alpha(if tray_open { 0.24 } else { 0.14 }))
                .hover_fill(bg_base.alpha(0.24))
                .border(1.0, tint.alpha(0.38))
                .child(icon(&ICON_BELL, 13.5).color(tint).shrink_by(0.0))
                .child(
                    row()
                        .key("notifications-bell-count")
                        .h(15.0)
                        .min_w(15.0)
                        .px(4.0)
                        .radius(7.5)
                        .center()
                        .shrink_by(0.0)
                        .fill(tint.alpha(0.18))
                        .child(num(badge_txt, count_font, tint)),
                );
        } else {
            let active_fill = neutral_selection_fill(k);
            btn = btn
                .size(CONTROL_H_TOOLBAR, CONTROL_H_TOOLBAR)
                .fill(if tray_open {
                    active_fill
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(if tray_open { active_fill } else { c.layer_02 })
                .child(icon(&ICON_BELL, 14.0).color(if tray_open {
                    c.text_base
                } else {
                    c.icon_muted
                }))
                .children((unread_count > 0 && !tray_open).then(|| {
                    el().key("notifications-bell-dot")
                        .pin(None, Some(4.0), Some(4.0), None)
                        .size(5.5, 5.5)
                        .radius(3.0)
                        .fill(c.info.fg)
                        .a11y_hidden()
                }));
        }

        icon_tooltip(
            btn,
            "notifications-bell",
            label,
            None,
            Placement::Bottom,
        )
    })
}

fn action_button(
    s: &AppState,
    id: u64,
    action: Option<&ToastAction>,
    is_front: bool,
    in_tray: bool,
    k: &Kit,
) -> Option<El> {
    let c = &k.c;
    match action? {
        ToastAction::OpenThread { .. } => {
            let key = if in_tray {
                format!("notifications-tray-open/{id}")
            } else if is_front {
                "banner-notice-open".to_owned()
            } else {
                format!("banner-notice-open/{id}")
            };
            Some(
                row()
                    .key(key)
                    .role("button")
                    .tab_stop(k)
                    .label("Open thread")
                    .h(22.0)
                    .px(8.0)
                    .gap(4.0)
                    .radius(5.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(c.bg_accent.alpha(0.18))
                    .hover_fill(c.bg_accent.alpha(0.28))
                    .border(1.0, c.info.fg.alpha(0.42))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.trigger_toast_action(id, tx);
                    })
                    .child(text("Open").font(k.ty.small_medium).color(c.info.fg))
                    .child(icon(&ICON_ARROW_UP_RIGHT, 11.0).color(c.info.fg)),
            )
        }
        ToastAction::UndoSidebar(undo_id) => {
            let undo_id = *undo_id;
            if !s.can_undo_sidebar_entry(undo_id) {
                return None;
            }
            let key = if in_tray {
                format!("notifications-tray-undo/{id}")
            } else if is_front {
                "banner-notice-undo".to_owned()
            } else {
                format!("banner-notice-undo/{id}")
            };
            Some(
                row()
                    .key(key)
                    .role("button")
                    .tab_stop(k)
                    .label("Undo sidebar change (⌘Z)")
                    .h(22.0)
                    .px(8.0)
                    .radius(5.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(c.layer_02)
                    .hover_fill(c.layer_03)
                    .border(1.0, c.border_base)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.trigger_toast_action(id, tx);
                    })
                    .child(text("Undo").font(k.ty.small_medium).color(c.text_strong)),
            )
        }
        ToastAction::OpenBrowser => {
            let key = if in_tray {
                format!("notifications-tray-show-page/{id}")
            } else if is_front {
                "banner-notice-show-page".to_owned()
            } else {
                format!("banner-notice-show-page/{id}")
            };
            Some(
                theme::small_button(key, "Show", ButtonVariant::Outline)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.trigger_toast_action(id, tx);
                    })
                    .build(k),
            )
        }
    }
}

fn leading_indicator(tone: ToastTone, active: bool, k: &Kit) -> El {
    let c = &k.c;
    match tone {
        ToastTone::Live if active => loading_spinner(13.0, c.info.fg).shrink_by(0.0),
        ToastTone::Live | ToastTone::Info => status_dot(c.info.fg).shrink_by(0.0),
        ToastTone::Micro | ToastTone::Success => status_dot(c.success.fg).shrink_by(0.0),
    }
}

fn format_relative_age(recorded_ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - recorded_ms).max(0) / 1000;
    if secs < 10 {
        "Just now".to_owned()
    } else if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

fn build_notice_island(
    s: &AppState,
    item: &ToastItem,
    is_front: bool,
    extra_count: usize,
    max_toast_w: f32,
    force_wide: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let id = item.id;
    let paused = s.toasts.hovered;
    let action_el = action_button(s, id, item.action.as_ref(), is_front, false, k);
    let compact = !force_wide
        && item.tone == ToastTone::Micro
        && item.subtitle.is_none()
        && action_el.is_none()
        && extra_count == 0;

    let toast_key = if is_front {
        "banner-notice".to_owned()
    } else {
        format!("banner-notice-stacked/{id}")
    };
    let dismiss_key = if is_front {
        "banner-notice-dismiss".to_owned()
    } else {
        format!("banner-notice-dismiss/{id}")
    };

    if compact {
        let pill = row()
            .key(toast_key)
            .on_press(|_: &mut AppState| {})
            .max_w(max_toast_w.min(340.0))
            .pl(12.0)
            .pr(7.0)
            .py(6.0)
            .gap(7.0)
            .radius(999.0)
            .center_y()
            .fill(c.layer_01)
            .border(1.0, if paused { c.border_base } else { c.border_weak })
            .child(leading_indicator(item.tone, true, k))
            .child(
                text(item.title.clone())
                    .shrink()
                    .min_w(0.0)
                    .font(meta_medium_font(k))
                    .color(c.text_strong)
                    .wrap(),
            )
            .child(
                theme::close_icon_btn(20.0, "Dismiss notice", k)
                    .key(dismiss_key)
                    .tab_stop(k)
                    .on_press(move |s: &mut AppState| s.dismiss_toast(id)),
            );
        return theme::elevate_floating(pill, k);
    }

    let needs_wide = force_wide
        || item.subtitle.is_some()
        || item.title.chars().count() > 38
        || item.action.is_some()
        || extra_count > 0;

    // Only set `.grow(1.0)` when the card has a definite width (`needs_wide`). In Rune,
    // `.grow(1.0)` sets `flex-basis: 0`, which with `.min_w(0.0)` collapses an auto-width
    // card to 0pt of text width and wraps every word onto its own line over the close button.
    let mut copy_col = col().shrink().min_w(0.0).gap(1.0);
    if needs_wide {
        copy_col = copy_col.grow(1.0);
    }
    copy_col = copy_col.child(
        text(item.title.clone())
            .shrink()
            .min_w(0.0)
            .font(k.ty.small_medium)
            .color(c.text_strong)
            .wrap(),
    );

    let sub_text = match (&item.subtitle, extra_count > 0 && !paused, paused && is_front) {
        (Some(sub), true, _) => Some(format!("{sub} · +{extra_count} more")),
        (Some(sub), false, true) => Some(format!("{sub} · Paused")),
        (Some(sub), false, false) => Some(sub.clone()),
        (None, true, _) => Some(format!("+{extra_count} more · Hover to expand")),
        (None, false, true) => Some("Paused".to_owned()),
        (None, false, false) => None,
    };
    if let Some(sub) = sub_text {
        copy_col = copy_col.child(
            text(sub)
                .shrink()
                .min_w(0.0)
                .font(meta_font(k))
                .color(c.text_faint)
                .truncate(),
        );
    }

    let accent_color = match item.tone {
        ToastTone::Live | ToastTone::Info => c.info.fg,
        ToastTone::Micro | ToastTone::Success => c.success.fg,
    };
    let hairline_alpha = if paused { 0.72 } else { 0.42 };

    let top_row = row()
        .w_full()
        .px(11.0)
        .pt(8.0)
        .pb(7.0)
        .gap(9.0)
        .center_y()
        .child(leading_indicator(item.tone, true, k))
        .child(copy_col)
        .children(action_el)
        .child(
            theme::close_icon_btn(22.0, "Dismiss notice", k)
                .key(dismiss_key)
                .tab_stop(k)
                .on_press(move |s: &mut AppState| s.dismiss_toast(id)),
        );

    let decay_line = row().w_full().px(10.0).pb(1.0).child(
        el().w_full()
            .h(2.0)
            .radius(1.0)
            .fill(accent_color.alpha(hairline_alpha)),
    );

    let mut card = col()
        .key(toast_key)
        .on_press(|_: &mut AppState| {})
        .radius(11.0)
        .fill(c.layer_01)
        .border(1.0, if paused { c.border_base } else { c.border_weak })
        .clip_rounded(11.0)
        .child(top_row)
        .child(decay_line);
    card = if needs_wide {
        card.w(max_toast_w)
    } else {
        card.max_w(max_toast_w)
    };
    theme::elevate_floating(card, k)
}

fn depth_peek_sliver(key: String, width: f32, opacity: f32, below: bool, k: &Kit) -> El {
    let c = &k.c;
    let borders = if below {
        [0.0, 1.0, 1.0, 1.0]
    } else {
        [1.0, 1.0, 0.0, 1.0]
    };
    el().key(key)
        .w(width)
        .h(7.0)
        .radius(8.0)
        .fill(c.layer_01)
        .border_sides(borders, c.border_weak)
        .opacity(opacity)
        .a11y_hidden()
}

fn build_alert_cards(s: &AppState, k: &Kit, in_tray: bool) -> Vec<El> {
    let c = &k.c;
    let mut alerts = Vec::new();
    let card_shell = |key: &'static str, border: Color| {
        let base = row()
            .key(key)
            .on_press(|_: &mut AppState| {})
            .w_full()
            .px(11.0)
            .py(8.0)
            .gap(8.0)
            .radius(if in_tray { k.radius.md } else { 11.0 })
            .center_y()
            .fill(if in_tray { c.layer_02 } else { c.layer_01 })
            .border(1.0, border);
        if in_tray {
            base
        } else {
            theme::elevate_floating(base, k)
        }
    };

    // 1. Persistent error card (highest priority).
    if let Some(err) = s.error_banner.as_ref() {
        let stop_tid = s
            .error_banner_stop_thread
            .as_ref()
            .filter(|_| s.can("orchestration:operate"))
            .cloned();
        alerts.push(
            card_shell("banner-error", c.danger.border.alpha(0.8))
                .child(status_dot(c.danger.fg).shrink_by(0.0))
                .child(
                    col()
                        .key("banner-error-message")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .max_h(120.0)
                        .scroll(ScrollSpec::default())
                        .child(
                            text(err.clone())
                                .w_full()
                                .font(k.ty.small_medium)
                                .color(c.text_strong)
                                .wrap(),
                        ),
                )
                .children(stop_tid.map(|tid| {
                    theme::small_button("banner-error-stop", "Stop", ButtonVariant::Danger)
                        .on_press(move |s: &mut AppState| s.stop_thread_by_id(&tid))
                        .build(k)
                }))
                .child(
                    theme::small_button("banner-error-copy", "Copy", ButtonVariant::Outline)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(error) = &s.error_banner {
                                tx.copy(error.clone());
                            }
                        })
                        .build(k),
                )
                .child(
                    theme::close_icon_btn(22.0, "Dismiss error", k)
                        .key("banner-error-dismiss")
                        .tab_stop(k)
                        .on_press(|s: &mut AppState| s.clear_error_banner()),
                ),
        );
    }

    // 2. Host freeze warning (recent server event-loop stall).
    if let Some(freeze) = s.host_freeze_toast.as_ref() {
        alerts.push(
            card_shell("banner-host-freeze", c.warning.border.alpha(0.75))
                .child(
                    icon(&ICON_ALERT_TRIANGLE, 14.0)
                        .color(c.warning.fg)
                        .shrink_by(0.0),
                )
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(freeze.title.clone())
                                .shrink()
                                .min_w(0.0)
                                .font(meta_medium_font(k))
                                .color(c.text_strong)
                                .wrap(),
                        )
                        .child(
                            text(freeze.description.clone())
                                .shrink()
                                .min_w(0.0)
                                .font(meta_font(k))
                                .color(c.text_muted)
                                .wrap(),
                        ),
                )
                .child(
                    theme::close_icon_btn(22.0, "Dismiss host freeze notice", k)
                        .key("banner-host-freeze-dismiss")
                        .tab_stop(k)
                        .on_press(|s: &mut AppState| s.clear_host_freeze_toast()),
                ),
        );
    }

    // 3. Persistent offline banner (when not docked onto a chat composer).
    if !s.shows_composer_offline_banner()
        && let Some(copy) = s.offline_banner_copy()
    {
        let retry_label = if copy.reconnecting {
            "Retry now"
        } else {
            "Reconnect"
        };
        let mut copy_col = col()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(1.0)
            .child(
                text(copy.title)
                    .shrink()
                    .min_w(0.0)
                    .font(meta_medium_font(k))
                    .color(c.text_strong)
                    .truncate(),
            );
        if let Some(desc) = copy.description {
            copy_col = copy_col.child(
                text(desc)
                    .shrink()
                    .min_w(0.0)
                    .font(meta_font(k))
                    .color(c.text_muted)
                    .truncate(),
            );
        }
        alerts.push(
            card_shell("banner-offline", c.warning.border.alpha(0.75))
                .child(
                    icon(&ICON_WIFI_OFF, 14.0)
                        .color(c.warning.fg)
                        .shrink_by(0.0),
                )
                .child(copy_col)
                .child(
                    Button::new(retry_label)
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Outline)
                        .on_press(|s: &mut AppState| s.reconnect_now())
                        .build(k)
                        .key("banner-offline-retry"),
                )
                .child(
                    Button::new("Switch")
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState| {
                            s.close_notifications_tray();
                            s.open_modal(crate::app::ActiveModal::Connect);
                        })
                        .build(k)
                        .key("banner-offline-connect"),
                ),
        );
    }

    alerts
}

fn build_tray_history_row(
    s: &AppState,
    entry: &NotificationHistoryItem,
    active: bool,
    now_ms: i64,
    k: &Kit,
) -> El {
    let c = &k.c;
    let id = entry.id;
    let age = format_relative_age(entry.recorded_at_epoch_ms, now_ms);
    let sub_line = match &entry.subtitle {
        Some(sub) => format!("{sub} · {age}"),
        None => age,
    };
    let action_el = action_button(s, id, entry.action.as_ref(), false, true, k);
    row()
        .key(format!("notifications-tray-item/{id}"))
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .radius(k.radius.sm)
        .center_y()
        .fill(if active {
            c.layer_02.alpha(0.7)
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(c.layer_02)
        .child(leading_indicator(entry.tone, active, k))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(entry.title.clone())
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_strong)
                        .wrap(),
                )
                .child(
                    text(sub_line)
                        .shrink()
                        .min_w(0.0)
                        .font(meta_font(k))
                        .color(c.text_faint)
                        .truncate(),
                ),
        )
        .children(action_el)
        .child(
            theme::close_icon_btn(20.0, "Remove notification", k)
                .key(format!("notifications-tray-dismiss/{id}"))
                .tab_stop(k)
                .on_press(move |s: &mut AppState| s.dismiss_history_notification(id)),
        )
}

fn mount_notifications_tray(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let c = &k.c;
    let now_ms = s.adjusted_epoch_ms();
    let active_ids: Vec<u64> = s.toasts.items.iter().map(|t| t.id).collect();
    let alerts = build_alert_cards(s, k, true);
    let history = s.notification_history();
    let total_count = alerts.len() + history.len();
    let can_clear = !history.is_empty() || !s.toasts.items.is_empty();

    let mut header = row()
        .key("notifications-tray-header")
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(6.0)
        .center_y()
        .child(
            text("Notifications")
                .font(k.ty.small_medium)
                .color(c.text_strong),
        );
    if total_count > 0 {
        header = header.child(
            row()
                .h(16.0)
                .min_w(16.0)
                .px(5.0)
                .radius(8.0)
                .center()
                .fill(c.layer_02)
                .child(num(
                    total_count.to_string(),
                    TextStyle::new(10.0, 500.0).lh(12.0),
                    c.text_muted,
                )),
        );
    }
    header = header.child(el().grow(1.0));
    if can_clear {
        header = header.child(
            theme::small_button(
                "notifications-tray-clear-all",
                "Clear all",
                ButtonVariant::Ghost,
            )
            .on_press(|s: &mut AppState| s.clear_notification_history())
            .build(k),
        );
    }

    let mut body = col()
        .key("notifications-tray")
        .w_full()
        .child(header)
        .child(h_hairline(k).key("notifications-tray-div"));

    if total_count == 0 {
        body = body.child(
            col()
                .key("notifications-tray-empty")
                .w_full()
                .py(24.0)
                .px(16.0)
                .gap(6.0)
                .items_center()
                .child(icon(&ICON_BELL, 18.0).color(c.text_faint))
                .child(
                    text("No recent notifications")
                        .font(meta_font(k))
                        .color(c.text_faint),
                ),
        );
    } else {
        let mut list = col().w_full().px(6.0).py(6.0).gap(4.0);
        for alert in alerts {
            list = list.child(alert);
        }
        for entry in history {
            let is_active = active_ids.contains(&entry.id);
            list = list.child(build_tray_history_row(s, entry, is_active, now_ms, k));
        }
        body = body.child(
            col()
                .key("notifications-tray-list")
                .w_full()
                .max_h(360.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list),
        );
    }

    Popover::new("notifications-tray-popover")
        .anchor_key("notifications-bell")
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(0.0)
        .width(368.0)
        .label("Notifications")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| s.close_notifications_tray())
        .child(body)
        .build_overlay(k, layer);
}

pub(crate) fn mount_floating_toasts(
    s: &AppState,
    win_w: f32,
    host: ToastHost<'_>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let modal_open = s.has_blocking_modal() || s.is_master_new_work_popup_visible();

    // When the user explicitly opens the toolbar bell tray on the main window (outside a blocking
    // modal), present active alerts and recent history inside the anchored tray popover.
    if matches!(host, ToastHost::Main { .. }) && s.toasts.tray_open && !modal_open {
        mount_notifications_tray(s, k, layer);
        return;
    }

    let placement = resolve_toast_placement(s, host);
    let top_down = !matches!(placement, ToastPlacement::BottomCenter { .. });
    let max_toast_w = (win_w - 28.0).clamp(200.0, 390.0);

    let inline_micro_in_toolbar = match host {
        ToastHost::Main { toolbar_w, .. } => s.inline_micro_toast(toolbar_w).is_some(),
        ToastHost::ThreadPopout { .. } => false,
    };

    let mut stack_children: Vec<El> = Vec::new();
    let mut needs_full_stack_w = false;

    let alerts = build_alert_cards(s, k, false);
    if !alerts.is_empty() {
        needs_full_stack_w = true;
    }

    let visible = if inline_micro_in_toolbar {
        Vec::new()
    } else {
        s.visible_toasts()
    };

    let mut notice_children: Vec<El> = Vec::new();
    if !visible.is_empty() {
        let count = visible.len();
        let paused = s.toasts.hovered;
        if count > 1 && paused {
            needs_full_stack_w = true;
            notice_children.push(
                row()
                    .key("banner-notice-stack-header")
                    .w_full()
                    .px(4.0)
                    .center_y()
                    .child(
                        text(format!("{count} notifications"))
                            .font(meta_font(k))
                            .color(k.c.text_faint),
                    )
                    .child(el().grow(1.0))
                    .child(
                        theme::small_button(
                            "banner-notice-clear-all",
                            "Clear all",
                            ButtonVariant::Ghost,
                        )
                        .on_press(|s: &mut AppState| s.clear_all_toasts())
                        .build(k),
                    ),
            );
            // Top-down peek stacks show newest/front closest to the bell; bottom-center stacks
            // keep newest/front at the bottom edge.
            if top_down {
                for (idx, item) in visible.iter().enumerate().rev() {
                    let is_front = idx + 1 == count;
                    notice_children.push(build_notice_island(
                        s,
                        item,
                        is_front,
                        0,
                        max_toast_w,
                        true,
                        k,
                    ));
                }
            } else {
                for (idx, item) in visible.iter().enumerate() {
                    let is_front = idx + 1 == count;
                    notice_children.push(build_notice_island(
                        s,
                        item,
                        is_front,
                        0,
                        max_toast_w,
                        true,
                        k,
                    ));
                }
            }
        } else if let Some(front) = visible.last() {
            let extra = count.saturating_sub(1);
            let mut notice_group = col()
                .key("banner-notice-depth-group")
                .items_center()
                .gap(0.0);
            if extra > 0 {
                needs_full_stack_w = true;
            }
            if top_down {
                notice_group = notice_group.child(build_notice_island(
                    s,
                    front,
                    true,
                    extra,
                    max_toast_w,
                    false,
                    k,
                ));
                if extra > 0 {
                    notice_group = notice_group.child(depth_peek_sliver(
                        "banner-notice-peek-1".to_owned(),
                        (max_toast_w * 0.94).round(),
                        0.74,
                        true,
                        k,
                    ));
                    if extra >= 2 {
                        notice_group = notice_group.child(depth_peek_sliver(
                            "banner-notice-peek-2".to_owned(),
                            (max_toast_w * 0.88).round(),
                            0.48,
                            true,
                            k,
                        ));
                    }
                }
            } else {
                if extra > 0 {
                    if extra >= 2 {
                        notice_group = notice_group.child(depth_peek_sliver(
                            "banner-notice-peek-2".to_owned(),
                            (max_toast_w * 0.88).round(),
                            0.48,
                            false,
                            k,
                        ));
                    }
                    notice_group = notice_group.child(depth_peek_sliver(
                        "banner-notice-peek-1".to_owned(),
                        (max_toast_w * 0.94).round(),
                        0.74,
                        false,
                        k,
                    ));
                }
                notice_group = notice_group.child(build_notice_island(
                    s,
                    front,
                    true,
                    extra,
                    max_toast_w,
                    false,
                    k,
                ));
            }
            notice_children.push(notice_group);
        }
    }

    if top_down {
        // Persistent alerts sit closest to the bell; transient notices stack beneath them.
        stack_children.extend(alerts);
        stack_children.extend(notice_children);
    } else {
        // Over bottom-anchored modals, keep transient notices above persistent alerts.
        stack_children.extend(notice_children);
        stack_children.extend(alerts);
    }

    if stack_children.is_empty() {
        return;
    }

    let mut stack = col()
        .key("floating-toast-stack")
        .motion(rune::Spring::NONE)
        .gap(6.0)
        .on_hover_change(|s: &mut AppState, hovered: bool, _: &mut Tx| {
            s.set_toast_stack_hovered(hovered);
        });
    stack = if top_down {
        stack.items_end()
    } else {
        stack.items_center()
    };
    if needs_full_stack_w {
        stack = stack.w(max_toast_w);
    } else {
        stack = stack.max_w(max_toast_w);
    }

    match placement {
        ToastPlacement::BelowEndAnchor { key, gap } => {
            stack = stack
                .anchored(key, rune::Side::Bottom, rune::Align::End, gap)
                .anchored_margin(12.0);
        }
        ToastPlacement::TopRight { top, right } => {
            stack = stack.pin(None, Some(top), Some(right), None);
        }
        ToastPlacement::BottomCenter { bottom } => {
            let stack_w = max_toast_w;
            stack = stack.w(stack_w);
            let left = ((win_w - stack_w) * 0.5)
                .clamp(12.0, (win_w - stack_w - 12.0).max(12.0))
                .round();
            stack = stack.pin(Some(left), None, None, Some(bottom));
        }
    }

    for child in stack_children {
        stack = stack.child(child);
    }

    // A sibling painted on top of a Rune modal is still inert. Give the stack
    // to the innermost modal and paint it in a window-sized portal above it.
    fn top_modal(node: &mut El) -> Option<&mut El> {
        if node.handlers.modal.is_some() {
            return Some(node);
        }
        node.children.iter_mut().rev().find_map(top_modal)
    }
    if let Some(dialog) = layer.iter_mut().rev().find_map(top_modal) {
        const TARGET: &str = "floating-toast-overlay";
        *dialog = std::mem::replace(dialog, el()).portal(TARGET, stack);
        layer.push(
            el().key("banner-overlay")
                .overlay_target(TARGET)
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)),
        );
    } else {
        layer.push(stack);
    }
}

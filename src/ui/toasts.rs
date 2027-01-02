#![forbid(unsafe_code)]

//! Centered floating island notification stack (Option 1):
//! - Anchors directly above the active bottom input bar (`composer-shell`, `master-home-composer-col`,
//!   `pr-thread-bar`, `master-sheet-reply-composer`, `popout-composer/{id}`) and falls back to
//!   bottom-center of the active workspace stage or window over modals.
//! - Scales density automatically from compact micro-pills (`Copied…`, `Marked read`) to structured
//!   two-line live islands (`Started “…”` / `Running in background · <env>` + `Open ↗`).
//! - Pauses expiry timers and fans out stacked notices on hover.

use rune::{Color, Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Kit};

use crate::app::{
    AppState, MasterSheetKind, RightPanelSurfaceKind, ToastAction, ToastItem, ToastTone,
    WorkspaceTab,
};
use crate::ui::{pr_page, theme};
use crate::ui::theme::{
    Button, ICON_ALERT_TRIANGLE, ICON_ARROW_UP_RIGHT, ICON_WIFI_OFF, TabStop as _,
    loading_spinner, status_dot,
};

/// Host window for the floating toast island stack.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ToastHost<'a> {
    Main {
        /// Horizontal bounds `(left, width)` of the primary workspace stage (excluding left rail/sidebar).
        stage_left: f32,
        stage_w: f32,
        /// Bottom clearance already occupied by custom status bars / bottom dock panels.
        bottom_inset: f32,
    },
    ThreadPopout {
        thread_id: &'a str,
    },
}

enum ToastPlacement {
    /// Anchored directly above a mounted bottom composer/editor element, horizontally centered.
    AboveAnchor { key: String, gap: f32 },
    /// Anchored directly below a mounted top lip element (e.g. Hub's bottom-anchored stream so
    /// toasts never cover the newest Hub rows right above the composer).
    BelowAnchor { key: String, gap: f32 },
    /// Pinned centered horizontally inside `[region_left, region_left + region_w]` at `bottom` pt.
    BottomCenter {
        region_left: f32,
        region_w: f32,
        bottom: f32,
    },
}

fn resolve_toast_placement(s: &AppState, win_w: f32, host: ToastHost<'_>) -> ToastPlacement {
    match host {
        ToastHost::ThreadPopout { thread_id } => {
            if s.pending_rollback
                .as_ref()
                .is_some_and(|p| p.in_popout && p.target.thread_id == thread_id)
                || s.runtime_requests.popout_reviews.contains_key(thread_id)
            {
                return ToastPlacement::BottomCenter {
                    region_left: 0.0,
                    region_w: win_w,
                    bottom: 16.0,
                };
            }
            ToastPlacement::AboveAnchor {
                key: format!("popout-composer/{thread_id}"),
                gap: 10.0,
            }
        }
        ToastHost::Main {
            stage_left,
            stage_w,
            bottom_inset,
        } => {
            let base_bottom = 16.0 + bottom_inset;

            // Over blocking modals or the centered New Work popup, pin cleanly at window bottom-center.
            if s.has_blocking_modal() || s.is_master_new_work_popup_visible() {
                return ToastPlacement::BottomCenter {
                    region_left: 0.0,
                    region_w: win_w,
                    bottom: 16.0,
                };
            }

            let right_panel_kind = s
                .is_right_panel_open()
                .then(|| s.active_right_panel_surface().map(|surf| surf.kind.clone()))
                .flatten();

            match s.active_tab {
                WorkspaceTab::Master => {
                    if let Some(sheet) = s.master_feed.sheet_stack.last() {
                        let (sheet_left, sheet_w, sheet_margin) =
                            crate::ui::master_home::master_sheet_bounds(s, stage_left, stage_w);
                        match &sheet.kind {
                            MasterSheetKind::PullRequest { .. } if s.active_pr_view.is_some() => {
                                return ToastPlacement::AboveAnchor {
                                    key: "pr-thread-bar".to_owned(),
                                    gap: 10.0,
                                };
                            }
                            MasterSheetKind::Thread {
                                show_diff: false, ..
                            } => {
                                if s.is_master_focused_thread_chat_sheet_open() {
                                    let mounts_composer = !s.needs_connection()
                                        && (!s.threads.is_empty()
                                            || s.active_thread().is_some()
                                            || s.has_active_project())
                                        && !(s.is_active_thread_draft_hero()
                                            && s.can_draft_composer());
                                    if mounts_composer {
                                        return ToastPlacement::AboveAnchor {
                                            key: "composer-shell".to_owned(),
                                            gap: 10.0,
                                        };
                                    }
                                } else {
                                    return ToastPlacement::AboveAnchor {
                                        key: "master-sheet-reply-composer".to_owned(),
                                        gap: 10.0,
                                    };
                                }
                            }
                            _ => {}
                        }
                        return ToastPlacement::BottomCenter {
                            region_left: sheet_left,
                            region_w: sheet_w,
                            bottom: base_bottom + sheet_margin,
                        };
                    }
                    // Hub's chronological feed anchors newest rows to the bottom right above the
                    // composer; float centered at the top lip of the scroll stream (strictly below
                    // the ribbon, filter bar, and Needs-you deck) so the newest row stays clickable.
                    ToastPlacement::BelowAnchor {
                        key: "hub-toast-anchor".to_owned(),
                        gap: 8.0,
                    }
                }
                WorkspaceTab::PullRequests => {
                    if s.pr_issues_subtab == 0
                        && pr_page::has_page_pr(s)
                        && !s.pr_page_shows_only_list()
                        && s.active_pr_view.is_some()
                    {
                        return ToastPlacement::AboveAnchor {
                            key: "pr-thread-bar".to_owned(),
                            gap: 10.0,
                        };
                    }
                    // Split PR/Issues list on the left (~31%) when wide; center inside the detail pane
                    // when a detail view is open so the toast doesn't straddle the pane divider.
                    let detail_open = if s.pr_issues_subtab == 0 {
                        s.pr_page_detail_open && pr_page::has_page_pr(s)
                    } else {
                        s.issue_view.is_some()
                    };
                    if detail_open && !s.pr_page_shows_only_list() {
                        let list_w = (stage_w * 0.31).clamp(330.0, 420.0);
                        let detail_w = (stage_w - list_w).max(240.0);
                        return ToastPlacement::BottomCenter {
                            region_left: stage_left + list_w,
                            region_w: detail_w,
                            bottom: base_bottom,
                        };
                    }
                    ToastPlacement::BottomCenter {
                        region_left: stage_left,
                        region_w: stage_w,
                        bottom: base_bottom,
                    }
                }
                WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                    if s.is_right_panel_maximized() {
                        match right_panel_kind {
                            Some(RightPanelSurfaceKind::PullRequest(_))
                                if s.active_pr_view.is_some() =>
                            {
                                return ToastPlacement::AboveAnchor {
                                    key: "pr-thread-bar".to_owned(),
                                    gap: 10.0,
                                };
                            }
                            Some(RightPanelSurfaceKind::SideChat { thread_id, .. }) => {
                                return ToastPlacement::AboveAnchor {
                                    key: format!("side-chat-composer-shell/{thread_id}"),
                                    gap: 10.0,
                                };
                            }
                            Some(RightPanelSurfaceKind::Browser) => {
                                return ToastPlacement::BottomCenter {
                                    region_left: stage_left,
                                    region_w: stage_w,
                                    bottom: base_bottom + 54.0,
                                };
                            }
                            _ => {
                                return ToastPlacement::BottomCenter {
                                    region_left: stage_left,
                                    region_w: stage_w,
                                    bottom: base_bottom,
                                };
                            }
                        }
                    }

                    // Draft Hero centers its composer vertically in the middle of the canvas;
                    // pinning at bottom-center keeps the heading and project picker unobstructed.
                    if s.is_active_thread_draft_hero() && s.can_draft_composer() {
                        return ToastPlacement::BottomCenter {
                            region_left: stage_left,
                            region_w: stage_w,
                            bottom: base_bottom,
                        };
                    }

                    if s.selected_thread.is_some() && !s.needs_connection() {
                        return ToastPlacement::AboveAnchor {
                            key: "composer-shell".to_owned(),
                            gap: 10.0,
                        };
                    }

                    ToastPlacement::BottomCenter {
                        region_left: stage_left,
                        region_w: stage_w,
                        bottom: base_bottom,
                    }
                }
                WorkspaceTab::Automations | WorkspaceTab::Usage | WorkspaceTab::Panel => {
                    ToastPlacement::BottomCenter {
                        region_left: stage_left,
                        region_w: stage_w,
                        bottom: base_bottom,
                    }
                }
            }
        }
    }
}

fn action_button(s: &AppState, item: &ToastItem, is_front: bool, k: &Kit) -> Option<El> {
    let c = &k.c;
    let id = item.id;
    match item.action.as_ref()? {
        ToastAction::OpenThread { .. } => {
            let key = if is_front {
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
                    .child(
                        text("Open")
                            .font(k.ty.small_medium)
                            .color(c.info.fg),
                    )
                    .child(icon(&ICON_ARROW_UP_RIGHT, 11.0).color(c.info.fg)),
            )
        }
        ToastAction::UndoSidebar(undo_id) => {
            let undo_id = *undo_id;
            if !s.can_undo_sidebar_entry(undo_id) {
                return None;
            }
            let key = if is_front {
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
                    .child(
                        text("Undo")
                            .font(k.ty.small_medium)
                            .color(c.text_strong),
                    ),
            )
        }
        ToastAction::OpenBrowser => {
            let key = if is_front {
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

fn leading_indicator(tone: ToastTone, k: &Kit) -> El {
    let c = &k.c;
    match tone {
        ToastTone::Live => loading_spinner(13.0, c.info.fg).shrink_by(0.0),
        ToastTone::Micro | ToastTone::Success => status_dot(c.success.fg).shrink_by(0.0),
        ToastTone::Info => status_dot(c.info.fg).shrink_by(0.0),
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
    let action_el = action_button(s, item, is_front, k);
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
            .max_w(max_toast_w.min(360.0))
            .pl(12.0)
            .pr(7.0)
            .py(6.0)
            .gap(7.0)
            .radius(999.0)
            .center_y()
            .fill(c.layer_01)
            .border(1.0, if paused { c.border_base } else { c.border_weak })
            .child(leading_indicator(item.tone, k))
            .child(
                text(item.title.clone())
                    .shrink()
                    .min_w(0.0)
                    .font(theme::meta_medium_font(k))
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
        || item.title.chars().count() > 42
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
                .font(theme::meta_font(k))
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
        .child(leading_indicator(item.tone, k))
        .child(copy_col)
        .children(action_el)
        .child(
            theme::close_icon_btn(22.0, "Dismiss notice", k)
                .key(dismiss_key)
                .tab_stop(k)
                .on_press(move |s: &mut AppState| s.dismiss_toast(id)),
        );

    let decay_line = row()
        .w_full()
        .px(10.0)
        .pb(1.0)
        .child(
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

fn depth_peek_sliver(key: String, width: f32, opacity: f32, k: &Kit) -> El {
    let c = &k.c;
    el().key(key)
        .w(width)
        .h(7.0)
        .radius(8.0)
        .fill(c.layer_01)
        .border_sides([1.0, 1.0, 0.0, 1.0], c.border_weak)
        .opacity(opacity)
        .a11y_hidden()
}

pub(crate) fn mount_floating_toasts(
    s: &AppState,
    win_w: f32,
    host: ToastHost<'_>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = &k.c;
    let placement = resolve_toast_placement(s, win_w, host);
    let avail_w = match (&placement, host) {
        (ToastPlacement::BottomCenter { region_w, .. }, _) => (*region_w).min(win_w),
        (_, ToastHost::Main { stage_left, stage_w, .. })
            if !s.has_blocking_modal() && !s.is_master_new_work_popup_visible() =>
        {
            if s.active_tab == WorkspaceTab::Master && !s.master_feed.sheet_stack.is_empty() {
                let (_, sheet_w, _) =
                    crate::ui::master_home::master_sheet_bounds(s, stage_left, stage_w);
                sheet_w.min(win_w)
            } else {
                stage_w.min(win_w)
            }
        }
        _ => win_w,
    };
    let max_toast_w = (avail_w - 32.0).clamp(200.0, 460.0);

    let floating_card = |key: &'static str, border: Color| {
        let card = row()
            .key(key)
            .on_press(|_: &mut AppState| {})
            .px(12.0)
            .py(9.0)
            .gap(9.0)
            .radius(11.0)
            .center_y()
            .fill(c.layer_01)
            .border(1.0, border);
        theme::elevate_floating(card, k)
    };

    let mut stack_children: Vec<El> = Vec::new();
    let mut needs_full_stack_w = false;

    // 1. Queued notices (rendered above persistent errors/offline banners, or solo).
    let visible = s.visible_toasts();
    if !visible.is_empty() {
        let count = visible.len();
        let paused = s.toasts.hovered;
        if count > 1 && paused {
            needs_full_stack_w = true;
            stack_children.push(
                row()
                    .key("banner-notice-stack-header")
                    .w_full()
                    .px(4.0)
                    .center_y()
                    .child(
                        text(format!("{count} notifications"))
                            .font(theme::meta_font(k))
                            .color(c.text_faint),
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
            for (idx, item) in visible.iter().enumerate() {
                let is_front = idx + 1 == count;
                stack_children.push(build_notice_island(
                    s,
                    item,
                    is_front,
                    0,
                    max_toast_w,
                    true,
                    k,
                ));
            }
        } else if let Some(front) = visible.last() {
            let extra = count.saturating_sub(1);
            let mut notice_group = col()
                .key("banner-notice-depth-group")
                .items_center()
                .gap(0.0);
            if extra > 0 {
                needs_full_stack_w = true;
                if extra >= 2 {
                    notice_group = notice_group.child(depth_peek_sliver(
                        "banner-notice-peek-2".to_owned(),
                        (max_toast_w * 0.88).round(),
                        0.48,
                        k,
                    ));
                }
                notice_group = notice_group.child(depth_peek_sliver(
                    "banner-notice-peek-1".to_owned(),
                    (max_toast_w * 0.94).round(),
                    0.74,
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
            stack_children.push(notice_group);
        }
    }

    // 2. Persistent offline banner (when not docked onto a chat composer).
    if !s.shows_composer_offline_banner()
        && let Some(copy) = s.offline_banner_copy()
    {
        needs_full_stack_w = true;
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
                    .font(theme::meta_medium_font(k))
                    .color(c.text_strong)
                    .truncate(),
            );
        if let Some(desc) = copy.description {
            copy_col = copy_col.child(
                text(desc)
                    .shrink()
                    .min_w(0.0)
                    .font(theme::meta_font(k))
                    .color(c.text_muted)
                    .truncate(),
            );
        }
        stack_children.push(
            floating_card("banner-offline", c.warning.border.alpha(0.75))
                .w_full()
                .gap(8.0)
                .child(icon(&ICON_WIFI_OFF, 14.0).color(c.warning.fg).shrink_by(0.0))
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
                        .on_press(|s: &mut AppState| s.open_modal(crate::app::ActiveModal::Connect))
                        .build(k)
                        .key("banner-offline-connect"),
                ),
        );
    }

    // 2.5. Host freeze warning island (recent server event-loop stall).
    if let Some(freeze) = s.host_freeze_toast.as_ref() {
        needs_full_stack_w = true;
        stack_children.push(
            floating_card("banner-host-freeze", c.warning.border.alpha(0.75))
                .w_full()
                .gap(8.0)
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
                                .font(theme::meta_medium_font(k))
                                .color(c.text_strong)
                                .wrap(),
                        )
                        .child(
                            text(freeze.description.clone())
                                .shrink()
                                .min_w(0.0)
                                .font(theme::meta_font(k))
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

    // 3. Persistent error island (pinned at bottom/front of the stack until dismissed).
    if let Some(err) = s.error_banner.as_ref() {
        needs_full_stack_w = true;
        let stop_tid = s
            .error_banner_stop_thread
            .as_ref()
            .filter(|_| s.can("orchestration:operate"))
            .cloned();
        stack_children.push(
            floating_card("banner-error", c.danger.border.alpha(0.8))
                .w_full()
                .child(status_dot(c.danger.fg).shrink_by(0.0))
                .child(
                    col()
                        .key("banner-error-message")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .max_h(120.0)
                        .scroll(rune::ScrollSpec::default())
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

    if stack_children.is_empty() {
        return;
    }

    let mut stack = col()
        .key("floating-toast-stack")
        .motion(rune::Spring::NONE)
        .gap(6.0)
        .items_center()
        .on_hover_change(|s: &mut AppState, hovered: bool, _: &mut Tx| {
            s.set_toast_stack_hovered(hovered);
        });
    if needs_full_stack_w {
        stack = stack.w(max_toast_w);
    } else {
        stack = stack.max_w(max_toast_w);
    }

    match placement {
        ToastPlacement::AboveAnchor { key, gap } => {
            stack = stack
                .anchored(key, rune::Side::Top, rune::Align::Center, gap)
                .anchored_margin(16.0);
        }
        ToastPlacement::BelowAnchor { key, gap } => {
            stack = stack
                .anchored(key, rune::Side::Bottom, rune::Align::Center, gap)
                .anchored_margin(16.0);
        }
        ToastPlacement::BottomCenter {
            region_left,
            region_w,
            bottom,
        } => {
            let stack_w = max_toast_w;
            stack = stack.w(stack_w);
            let left = (region_left + (region_w - stack_w) * 0.5)
                .clamp(16.0, (win_w - stack_w - 16.0).max(16.0))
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

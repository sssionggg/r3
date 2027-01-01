#![forbid(unsafe_code)]


use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use rune::{Color, Cursor, DragPayload, El, Key, Tx, col, el, icon, row, text};
use rune_kit::shell::{RowStatus, SidebarRow};
use rune_kit::{
    Kit, Placement, TextInput,
};

use crate::app::{
    AppState, SidebarDragKind, SidebarDropEdge, SidebarDropTarget, SidebarIndex,
    SidebarListSection, SidebarReorderUnit, SidebarThreadDrag, ThreadFilter,
};
use crate::protocol::{
    ThreadShell,
    format_relative_time_at, format_snooze_wake_label_at,
};
use crate::ui::custom::memo;
use crate::ui::theme::{
    ICON_ALARM_CLOCK, ICON_ALARM_OFF, ICON_CHECK, ICON_CHECK_CIRCLE_FILLED, ICON_CHEVRON_DOWN,
    ICON_CHEVRON_RIGHT, ICON_CIRCLE_DOT_DASHED, ICON_COMPOSE, ICON_LAYERS,
    ICON_MORE_HORIZONTAL, ICON_PIN_FILLED, ICON_PR, ICON_UNDO, TabStop as _,
    h_rule, icon_tile, icon_tooltip, is_dark, pin_accent_color, provider_badge_mark, sidebar_row_fill, status_dot,
};


use super::*;

/// Renders one nested tree row with a crisp `├─` / `└─` connector so the vertical trunk never
/// dangles below the last child item. Pass `top_offset = Some(px)` to align the horizontal tick
/// with a multi-line card's top line; `None` centers the tick vertically.
fn tree_branch_row(
    child: El,
    line_color: Color,
    tick_w: f32,
    top_offset: Option<f32>,
    is_last: bool,
) -> El {
    let top_stem = match top_offset {
        Some(h) => el().w(1.0).h(h).fill(line_color),
        None => el().w(1.0).grow(1.0).fill(line_color),
    };
    let connector = col()
        .w(tick_w + 1.0)
        .h_full()
        .shrink_by(0.0)
        .child(top_stem)
        .child(el().w(tick_w + 1.0).h(1.0).fill(line_color))
        .child(el().w(1.0).grow(1.0).fill(if is_last {
            Color::TRANSPARENT
        } else {
            line_color
        }));
    let mut content = col().grow(1.0).shrink().min_w(0.0).py(1.0);
    if top_offset.is_some() {
        content = content.pl(2.0);
    }
    row()
        .w_full()
        .items_stretch()
        .child(connector)
        .child(content.child(child))
}

fn done_status(k: &Kit) -> El {
    row()
        .label("Done")
        .gap(4.0)
        .center_y()
        .shrink_by(0.0)
        .child(icon(&ICON_CHECK_CIRCLE_FILLED, 12.0).color(k.c.success.fg))
        .child(text("Done").font(k.ty.small).color(k.c.text_faint))
}

fn drag_preview_card(leading: El, title: String, trailing: Option<El>, k: &Kit) -> El {
    let c = &k.c;
    let card = row()
        .max_w(236.0)
        .px(10.0)
        .py(6.0)
        .gap(7.0)
        .radius(k.radius.md)
        .center_y()
        .fill(c.surface_float)
        .border(1.0, c.border_focus.alpha(0.8))
        .child(leading)
        .child(
            text(title)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_base)
                .truncate(),
        )
        .children(trailing);
    crate::ui::theme::elevate_floating(card, k)
}

enum RenameTarget<'a> {
    Thread(&'a str),
    Group(&'a str),
}

/// The field a thread or group title is typed in, in place of the title.
///
/// Return keeps the new title and Escape drops it. Going elsewhere keeps it too, so a rename
/// never waits out of sight.
fn inline_rename_input(s: &AppState, target: RenameTarget<'_>, k: &Kit) -> El {
    let (edit, plain, key, blur_id, is_group) = match target {
        RenameTarget::Thread(id) => (
            &s.rename_input,
            false,
            crate::app::thread_rename_key(id),
            id.to_owned(),
            false,
        ),
        RenameTarget::Group(id) => (
            &s.rename_group_input,
            true,
            crate::app::group_rename_key(id),
            id.to_owned(),
            true,
        ),
    };
    let mut input = TextInput::new(edit).width(None);
    if plain {
        input = input.plain();
    }
    input
        .on_edit(move |s: &mut AppState| {
            if is_group {
                &mut s.rename_group_input
            } else {
                &mut s.rename_input
            }
        })
        .on_submit(move |s: &mut AppState, _| {
            if is_group {
                s.commit_rename_group();
            } else {
                s.commit_rename_thread();
            }
        })
        .on_key(move |s: &mut AppState, ev, _| {
            let escape = ev.key == Key::Escape;
            if escape {
                if is_group {
                    s.end_rename_group();
                } else {
                    s.end_rename_thread();
                }
            }
            escape
        })
        .on_focus_change(move |s: &mut AppState, focused, _| {
            if !focused {
                if is_group {
                    s.blur_rename_group(&blur_id);
                } else {
                    s.blur_rename_thread(&blur_id);
                }
            }
        })
        .build(k)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .key(key)
}

pub(super) fn hover_action_slot(
    s: &AppState,
    thread: &ThreadShell,
    child_ask: Option<&ThreadShell>,
    hovered: bool,
    now_secs: i64,
    k: &Kit,
) -> El {
    let c = &k.c;
    let snooze_open = s.is_snooze_strip_open(thread);

    if s.can_organize_threads() && (hovered || snooze_open) {
        let action_tile = |label: &'static str, glyph: &'static rune::Icon, sz: f32, color: Color| {
            icon_tile(20.0, 5.0, label, glyph, sz, color, k).size(22.0, 20.0)
        };
        if thread.is_snoozed() {
            let tid = thread.id.clone();
            return icon_tooltip(
                action_tile("Wake thread", &ICON_ALARM_OFF, 12.0, c.text_base)
                    .fill(c.layer_02)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| s.unsnooze_thread(&tid)),
                format!("row-unsnooze/{}", thread.id),
                "Wake thread",
                None,
                Placement::Top,
            );
        }
        if thread.is_settled() {
            let tid = thread.id.clone();
            return icon_tooltip(
                action_tile("Reopen thread", &ICON_UNDO, 12.0, c.text_base)
                    .fill(c.layer_02)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| s.set_thread_settled(&tid, false)),
                format!("row-unsettle/{}", thread.id),
                "Reopen thread",
                None,
                Placement::Top,
            );
        }

        let tid_snooze = thread.id.clone();
        let tid_settle = thread.id.clone();
        let settle_btn = s.can_settle_thread(thread).then(|| {
            let btn = action_tile("Settle thread", &ICON_CHECK, 12.0, c.text_muted)
                .fill(c.layer_02)
                .hover_fill(c.layer_03);
            icon_tooltip(
                btn.on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.set_thread_settled(&tid_settle, true);
                    s.apply_pending_layout_effects(tx);
                }),
                format!("row-settle/{}", thread.id),
                "Settle thread",
                None,
                Placement::Top,
            )
        });
        let snooze_btn = s.can_snooze_thread(thread).then(|| {
            let snooze_anchor = format!("row-snooze/{}", thread.id);
            let snooze_anchor_press = snooze_anchor.clone();
            icon_tooltip(
                action_tile(
                    "Snooze thread",
                    &ICON_ALARM_CLOCK,
                    12.5,
                    if snooze_open { c.bg_accent } else { c.text_muted },
                )
                .fill(if snooze_open {
                    c.bg_accent.alpha(0.22)
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    crate::ui::native_menus::open_thread_snooze_menu(
                        s,
                        tid_snooze.clone(),
                        snooze_anchor_press.clone(),
                        tx,
                    );
                }),
                snooze_anchor,
                "Snooze thread",
                None,
                Placement::Top,
            )
        });

        if snooze_btn.is_some() || settle_btn.is_some() {
            return row().gap(3.0).center_y().children(snooze_btn).children(settle_btn);
        }
    }

    if thread.is_snoozed()
        && let Some(until) = thread.snoozed_until.as_deref()
    {
        return row()
            .gap(3.0)
            .center_y()
            .child(icon(&ICON_ALARM_CLOCK, 10.5).color(c.info.fg))
            .child(
                text(format_snooze_wake_label_at(until, now_secs))
                    .font(k.ty.small)
                    .color(c.info.fg),
            );
    }

    thread_status_or_time(s, thread, child_ask, StatusStyle::Full, now_secs, k)
}

pub(crate) fn format_elapsed_since(start_secs: Option<i64>, now_secs: i64) -> Option<String> {
    let elapsed = (now_secs - start_secs?).max(0);
    if elapsed < 60 {
        Some(format!("{elapsed}s"))
    } else if elapsed < 3600 {
        Some(format!("{}m", elapsed / 60))
    } else if elapsed < 86_400 {
        let h = elapsed / 3600;
        let m = (elapsed % 3600) / 60;
        if m > 0 {
            Some(format!("{h}h {m}m"))
        } else {
            Some(format!("{h}h"))
        }
    } else {
        let d = elapsed / 86_400;
        let h = (elapsed % 86_400) / 3600;
        if h > 0 {
            Some(format!("{d}d {h}h"))
        } else {
            Some(format!("{d}d"))
        }
    }
}

pub(super) fn is_working_sub_minute(thread: &ThreadShell, now_secs: i64) -> bool {
    let start = if thread.is_waiting() {
        thread.waiting_started_secs()
    } else if thread.is_busy() {
        thread.working_started_secs()
    } else {
        None
    };
    start.is_some_and(|start| (now_secs - start) < 60)
}

pub(super) fn has_status_label(thread: &ThreadShell, child_ask: Option<&ThreadShell>) -> bool {
    child_ask.is_some()
        || thread.needs_attention()
        || thread.has_unseen_permission_denial()
        || thread.is_waiting()
        || thread.is_busy()
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum StatusStyle {
    Full,
    Timer,
    SideChat,
}

pub(super) fn status_badge_core(
    thread: &ThreadShell,
    child_ask: Option<&ThreadShell>,
    unseen_done: bool,
    style: StatusStyle,
    now_secs: i64,
    k: &Kit,
) -> Option<El> {
    let c = &k.c;
    let compact = style == StatusStyle::SideChat;
    if let Some((label, color)) = crate::ui::theme::thread_attention_with(thread, child_ask, k) {
        return Some(
            row()
                .gap(4.0)
                .center_y()
                .child(status_dot(color))
                .child(text(label).font(k.ty.small_medium).color(color)),
        );
    }
    if thread.is_waiting() {
        let label = match format_elapsed_since(thread.waiting_started_secs(), now_secs) {
            Some(dur) => format!("Waiting {dur}"),
            None => "Waiting".to_owned(),
        };
        let r = row()
            .gap(4.5)
            .center_y()
            .child(
                icon(&ICON_CIRCLE_DOT_DASHED, if compact { 12.0 } else { 12.5 }).color(c.text_muted),
            )
            .child(num(label, k.ty.small_medium, c.text_muted));
        return Some(if compact {
            r
        } else {
            r.key(format!("row-waiting/{}", thread.id))
        });
    }
    if thread.is_busy() {
        // Match Electron (`threadStatus.ts` + `SidebarThreadRow.tsx`): only `preparing` shows
        // "Setting up"; `queued`, `starting`, `running`, and `waiting` all stay "Working" with
        // the continuous `activityRunStartedAt` timer so multi-turn work never flickers to "Starting".
        let base = if !compact && thread.effective_runtime_status() == "preparing" {
            "Setting up"
        } else {
            "Working"
        };
        let label = match format_elapsed_since(thread.working_started_secs(), now_secs) {
            Some(dur) if style == StatusStyle::Timer && base == "Working" => dur,
            Some(dur) => format!("{base} {dur}"),
            None => base.to_owned(),
        };
        let r = row()
            .gap(4.0)
            .center_y()
            .child(status_dot(c.text_accent))
            .label(base)
            .child(num(label, k.ty.small_medium, c.text_accent));
        return Some(if compact {
            r
        } else {
            r.key(format!("row-working/{}", thread.id))
        });
    }
    if unseen_done {
        let pill = done_status(k);
        return Some(if compact {
            pill
        } else {
            pill.key(format!("row-done/{}", thread.id))
        });
    }
    None
}

/// What the end of a row says: what needs you (`child_ask` is the thread's subagent or side chat
/// waiting on you), what is running, or when it was last active.
pub(super) fn thread_status_or_time(
    s: &AppState,
    thread: &ThreadShell,
    child_ask: Option<&ThreadShell>,
    style: StatusStyle,
    now_secs: i64,
    k: &Kit,
) -> El {
    if let Some(badge) = status_badge_core(
        thread,
        child_ask,
        s.has_unseen_completion(thread),
        style,
        now_secs,
        k,
    ) {
        return badge;
    }
    if s.is_thread_woke_unseen(thread) {
        return row()
            .key(format!("row-woke/{}", thread.id))
            .gap(3.0)
            .center_y()
            .child(icon(&ICON_ALARM_CLOCK, 10.5).color(k.c.info.fg))
            .child(text("Woke").font(k.ty.small_medium).color(k.c.info.fg));
    }
    let ts_src = if thread.is_settled() {
        thread.settled_sort_timestamp()
    } else {
        thread.display_activity_timestamp()
    };
    num(format_relative_time_at(ts_src, now_secs), k.ty.small, k.c.text_faint)
}

#[inline]
pub(super) fn hash_thread_shell_meta<H: Hasher>(thread: &ThreadShell, hasher: &mut H) {
    thread.id.hash(hasher);
    thread.project_id.hash(hasher);
    thread.title.hash(hasher);
    thread.is_regenerating_title().hash(hasher);
    thread.status.hash(hasher);
    thread.updated_at.hash(hasher);
    thread.inbox_sort_timestamp().hash(hasher);
    thread.display_activity_timestamp().hash(hasher);
    thread.latest_run_started_at.hash(hasher);
    thread.latest_run_requested_at.hash(hasher);
    thread.latest_run_completed_at.hash(hasher);
    thread.last_result_at.hash(hasher);
    thread.latest_run_quiet.hash(hasher);
    thread.latest_run_permission_denied.hash(hasher);
    thread.last_visited_at.hash(hasher);
    thread.pinned_at.hash(hasher);
    thread.pin_order_key.hash(hasher);
    thread.active_order_key.hash(hasher);
    thread.active_order_at.hash(hasher);
    thread.settled_at.hash(hasher);
    thread.settled_override.hash(hasher);
    thread.deleted_at.hash(hasher);
    thread.lineage.hash(hasher);
    thread.handoff.hash(hasher);
    thread.delegated_from.hash(hasher);
    thread.snoozed_until.hash(hasher);
    thread.snoozed_at.hash(hasher);
    thread.pending_guest_message_count.hash(hasher);
    thread.is_snoozed().hash(hasher);
    thread.archived_at.hash(hasher);
    thread.last_error.is_some().hash(hasher);
    thread.last_error_code.hash(hasher);
    thread
        .pending_runtime_request
        .as_ref()
        .map(|r| &r.request_kind)
        .hash(hasher);
    thread.is_waiting().hash(hasher);
    thread.waits_on_user_action().hash(hasher);
    thread.blocked_on_thread_wait.hash(hasher);
    thread.pending_background_tasks.len().hash(hasher);
    thread.activity_run_status.hash(hasher);
    thread.activity_run_started_at.hash(hasher);
    thread.model_selection.provider_label().hash(hasher);
    thread.model_selection.model.hash(hasher);
    thread.branch.hash(hasher);
    thread.group.hash(hasher);
    thread.pull_requests.hash(hasher);
    thread.linked_pull_request.hash(hasher);
    thread.branch_pull_request.hash(hasher);
}

/// The parts of a waiting subagent or side chat that its parent's row shows.
pub(super) fn hash_child_ask<H: Hasher>(child: Option<&ThreadShell>, hasher: &mut H) {
    child
        .map(|t| (&t.id, t.pending_runtime_request.as_ref().map(|r| &r.request_kind)))
        .hash(hasher);
}

/// Electron Nightly Sidebar thread card (`SidebarThreadRow` `"card"` variant):
pub(super) fn side_chat_status_badge(
    side: &ThreadShell,
    unseen_done: bool,
    now_secs: i64,
    k: &Kit,
) -> El {
    status_badge_core(side, None, unseen_done, StatusStyle::SideChat, now_secs, k).unwrap_or_else(|| {
        num(format_relative_time_at(&side.updated_at, now_secs), k.ty.small, k.c.text_faint)
    })
}

/// Width on screen and the clock tick shared by the virtual list and the Working shelf.
#[derive(Clone, Copy)]
pub(super) struct CardLayout {
    pub width: f32,
    pub now_secs: i64,
}

const CARD_INSET: f32 = 9.0;
const MONOGRAM: f32 = 16.0;

/// The Pinned heading identifies the section. On hover the monogram doubles as
/// the unpin button, leaving the title in the same place as on any other row.
fn card_monogram(
    thread: &ThreadShell,
    project: &str,
    can_operate: bool,
    hovered: bool,
    k: &Kit,
) -> El {
    let badge = project_monogram_badge(project, MONOGRAM, k).key("card-project-icon");
    if !thread.is_pinned() || !can_operate {
        return badge;
    }
    let id = thread.id.clone();
    let button = row()
        .role("button")
        .label("Unpin thread")
        .tab_stop(k)
        .cursor(Cursor::Pointer)
        .size(MONOGRAM, MONOGRAM)
        .radius(k.radius.xs)
        .center()
        .hover_fill(k.c.layer_03)
        .on_press(move |s: &mut AppState| s.toggle_pin_thread_by_id(&id));
    icon_tooltip(
        if hovered {
            button.child(icon(&ICON_PIN_FILLED, 12.0).color(k.c.icon_muted))
        } else {
            button.child(badge)
        },
        format!("pin-badge/{}", thread.id),
        "Unpin thread",
        None,
        Placement::Bottom,
    )
}

pub(super) fn lab_thread_card(
    s: &AppState,
    thread: &ThreadShell,
    show_project_name: bool,
    show_nested_side_chats: bool,
    index: &SidebarIndex,
    layout: CardLayout,
    k: &Kit,
) -> El {
    let CardLayout { width, now_secs } = layout;
    let dark = is_dark(k);
    let selected = s.on_threads_page() && s.selected_thread.as_deref() == Some(thread.id.as_str());
    let hovered = s.sidebar_hovered_thread.as_deref() == Some(thread.id.as_str());
    let snooze_open = s.is_snooze_strip_open(thread);
    let menu_open = s.sidebar_thread_menu.as_deref() == Some(thread.id.as_str());
    let renaming = s.is_renaming_thread(&thread.id);
    if renaming {
        s.rename_field_shown.set(true);
    }
    let can_operate = s.can("orchestration:operate");
    let unseen_done = s.has_unseen_completion(thread);
    let woke_unseen = s.is_thread_woke_unseen(thread);
    let is_being_dragged = s.is_thread_being_dragged(thread);
    let project_title = index.project_title(&thread.project_id).unwrap_or("No project");
    let child_ask = index.child_ask(s, &thread.id);
    let side_chats = if show_nested_side_chats {
        index.side_chats(s, &thread.id)
    } else {
        Vec::new()
    };
    let sc_expanded = show_nested_side_chats && s.expanded_side_chat_parents.contains(&thread.id);
    let sc_collapsed = !show_nested_side_chats || s.is_parent_side_chats_collapsed(&thread.id);
    let active_sc_id = s.active_right_panel_side_chat_id();

    let mut hasher = crate::ui::theme::FastHasher::new();
    dark.hash(&mut hasher);
    selected.hash(&mut hasher);
    hovered.hash(&mut hasher);
    snooze_open.hash(&mut hasher);
    menu_open.hash(&mut hasher);
    renaming.hash(&mut hasher);
    show_nested_side_chats.hash(&mut hasher);
    if renaming {
        s.rename_input.hash(&mut hasher);
    }
    can_operate.hash(&mut hasher);
    s.can_organize_threads().hash(&mut hasher);
    unseen_done.hash(&mut hasher);
    woke_unseen.hash(&mut hasher);
    s.snooze_wake_rev.hash(&mut hasher);
    is_being_dragged.hash(&mut hasher);
    show_project_name.hash(&mut hasher);
    project_title.hash(&mut hasher);
    width.to_bits().hash(&mut hasher);
    let time_bucket = if thread.is_working_or_waiting()
        || side_chats.iter().copied().any(ThreadShell::is_working_or_waiting)
    {
        now_secs
    } else {
        now_secs / 60
    };
    time_bucket.hash(&mut hasher);
    hash_thread_shell_meta(thread, &mut hasher);
    let pr_badge = s.resolved_thread_pr_badge(None, thread);
    pr_badge
        .as_ref()
        .map(|b| (b.state.as_str(), b.text.as_str(), b.primary.number))
        .hash(&mut hasher);
    hash_child_ask(child_ask, &mut hasher);
    if let Some((ref agent, ranking)) = s.thread_host_pressure_culprit(None, &thread.id) {
        (1u8, ranking, agent.memory_bytes, agent.cpu_cores.map(f64::to_bits)).hash(&mut hasher);
    } else {
        0u8.hash(&mut hasher);
    }
    sc_expanded.hash(&mut hasher);
    sc_collapsed.hash(&mut hasher);
    side_chats.len().hash(&mut hasher);
    for sc in &side_chats {
        hash_thread_shell_meta(sc, &mut hasher);
        s.is_side_chat_done_unseen(sc).hash(&mut hasher);
        (active_sc_id == Some(sc.id.as_str())).hash(&mut hasher);
    }
    let version = hasher.finish();

    memo(format!("thread/{}", thread.id), version, || {
        let c = &k.c;
        let provider_id = thread.model_selection.provider_label();
        let show_provider = !provider_id.is_empty() && provider_id != "default";
        let has_side_chats = !side_chats.is_empty();

        let title_el = if renaming {
            inline_rename_input(s, RenameTarget::Thread(&thread.id), k)
        } else {
            let regenerating = thread.is_regenerating_title();
            let mut t = text(crate::protocol::single_line_title(&thread.title))
                .key("card-title")
                .grow(1.0)
                .shrink()
                .font(if selected || unseen_done || has_status_label(thread, child_ask) {
                    k.ty.ui_medium
                } else {
                    k.ty.ui
                })
                .color(if regenerating {
                    c.text_muted
                } else if selected {
                    c.text_base
                } else {
                    c.text_base.alpha(0.92)
                })
                .truncate();
            if regenerating {
                t = t.shader(crate::ui::timeline::thinking_shimmer_shader(c.text_strong));
            }
            t
        };

        let mut top_line = row().w_full().h(20.0).gap(7.0).center_y();
        if show_project_name {
            top_line = top_line.child(card_monogram(thread, project_title, can_operate, hovered, k));
        }
        top_line = top_line
            .child(title_el)
            .children(crate::ui::host_pressure::thread_culprit_icon(s, None, &thread.id, k));
        let show_actions = s.can_organize_threads() && (hovered || snooze_open);
        let card_fill = sidebar_row_fill(k, selected, hovered || snooze_open || menu_open);
        let mut card = col()
            .role("button")
            .label(thread.title.clone())
            .tab_stop(k)
            .w_full()
            .px(CARD_INSET)
            .py(5.0)
            .gap(2.0)
            .radius(k.radius.md)
            .cursor(Cursor::Pointer)
            .fill(card_fill);
        if is_being_dragged {
            card = card.opacity(0.45);
        }

        let id_hover = thread.id.clone();
        card = card.on_hover_change(move |s: &mut AppState, is_hovered, _| {
            s.on_thread_row_hover(&id_hover, is_hovered);
        });

        let id_press = thread.id.clone();
        card = card.on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
            if pressing {
                s.prefetch_thread_intent(&id_press);
            }
        });

        let id = thread.id.clone();
        card = card.on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.select_thread(id.clone());
            s.apply_pending_layout_effects(tx);
        });

        let id_ctx = thread.id.clone();
        card = card.on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_thread_context_menu(s, id_ctx.clone(), p, tx);
        });

        if can_operate {
            let id_dbl = thread.id.clone();
            let title_dbl = thread.title.clone();
            card = card.on_double_press(move |s: &mut AppState| {
                s.start_rename_thread(id_dbl.clone(), title_dbl.clone());
            });
            if !renaming && !thread.is_archived() {
                let drag_tid = thread.id.clone();
                let drag_title = crate::protocol::single_line_title(&thread.title);
                let drag_proj = project_title.to_owned();
                let drag_payload_data = SidebarThreadDrag {
                    kind: SidebarDragKind::Thread {
                        thread_id: thread.id.clone(),
                        source_group_id: thread.group.as_ref().map(|g| g.id.clone()),
                        source_section: if thread.is_pinned() {
                            SidebarListSection::Pinned
                        } else {
                            SidebarListSection::Active
                        },
                    },
                    title: drag_title.clone(),
                    project_title: drag_proj.clone(),
                };
                card = card
                    .on_drag_payload(move |s: &AppState| {
                        (s.can("orchestration:operate") && !s.is_renaming_thread(&drag_tid))
                            .then(|| DragPayload::new(drag_payload_data.clone()))
                    })
                    .drag_preview(move |s: &AppState| {
                        let preview_k = s.custom.look.kit_rc(s.is_dark_theme());
                        drag_preview_card(
                            project_monogram_badge(&drag_proj, 15.0, &preview_k),
                            drag_title.clone(),
                            None,
                            &preview_k,
                        )
                    })
                    .on_payload_drag_start(|s: &mut AppState, payload, _| {
                        if let Some(d) = payload.downcast_ref::<SidebarThreadDrag>() {
                            s.start_sidebar_thread_drag(d.clone());
                        }
                    })
                    .on_payload_drag_end(|s: &mut AppState, _, _| {
                        s.clear_sidebar_drag();
                    });
            }
        }

        card = card.child(top_line.key("card-top"));

        // When a grouped subthread is rendered standalone (e.g. inside the Working shelf),
        // show its parent group name alongside the project so its context stays immediately clear.
        let group_context = (!show_nested_side_chats)
            .then(|| {
                thread
                    .group
                    .as_ref()
                    .map(|g| g.name.trim())
                    .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(thread.title.trim()))
            })
            .flatten();
        {
            let active = has_status_label(thread, child_ask);
            let narrow = width < 250.0;
            let extras = pr_badge.is_some() || has_side_chats;
            let crowded = active && ((narrow && extras)
                || (has_side_chats && pr_badge.is_some() && width < 330.0));
            let mut bottom = row()
                .key("card-bottom")
                .w_full()
                .h(20.0)
                .pl(if show_project_name && !narrow { MONOGRAM + 7.0 } else { 0.0 })
                .gap(if narrow { 3.0 } else { 6.0 })
                .center_y();
            let meta_ink = if selected { c.text_muted } else { c.text_faint };
            if !crowded && (show_project_name || group_context.is_some()) {
                let meta_label = match (show_project_name, group_context) {
                    (true, Some(grp)) => format!("{project_title} · {grp}"),
                    (true, None) => project_title.to_owned(),
                    (false, Some(grp)) => grp.to_owned(),
                    (false, None) => String::new(),
                };
                bottom = bottom.child(
                    text(meta_label)
                        .key("card-project")
                        .font(meta_font(k))
                        .color(meta_ink)
                        .truncate()
                        .shrink(),
                );
            }
            bottom = bottom.child(el().key("card-bottom-spacer").grow(1.0));
            if active {
                // Longer runs add a second time unit alongside the PR or side chat.
                let long_run = thread.working_started_secs().is_some_and(|start| now_secs - start >= 3600);
                let style = if narrow || (width < 310.0 && extras && long_run) {
                    StatusStyle::Timer
                } else {
                    StatusStyle::Full
                };
                bottom = bottom.child(
                    thread_status_or_time(s, thread, child_ask, style, now_secs, k).shrink_by(0.0),
                );
            }
            if has_side_chats {
                let any_sc_busy = side_chats.iter().any(|sc| sc.is_busy());
                let any_sc_done = side_chats.iter().any(|sc| s.is_side_chat_done_unseen(sc));
                let any_sc_attn = side_chats.iter().any(|sc| sc.needs_attention());
                let pill_color = if any_sc_attn {
                    c.warning.fg
                } else if any_sc_busy {
                    c.text_accent
                } else if any_sc_done {
                    c.success.fg
                } else {
                    c.text_muted
                };
                let pid_toggle = thread.id.clone();
                let sc_count = side_chats.len();
                let sc_collapsed = s.is_parent_side_chats_collapsed(&thread.id);
                let tip_label = if sc_collapsed {
                    if sc_count == 1 {
                        "Show 1 side chat".to_owned()
                    } else {
                        format!("Show {sc_count} side chats")
                    }
                } else {
                    "Hide side chats".to_owned()
                };
                bottom = bottom.child(icon_tooltip(
                    row()
                        .role("button")
                        .label(tip_label.clone())
                        .h(16.0)
                        .px(4.5)
                        .gap(3.0)
                        .radius(4.0)
                        .center_y()
                        .fill(if !sc_collapsed {
                            c.layer_02
                        } else {
                            c.layer_01.alpha(0.8)
                        })
                        .border(1.0, c.border_weak)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState| {
                            s.toggle_parent_side_chats_collapsed(&pid_toggle);
                        })
                        .child(icon(&ICON_COMPOSE, 10.0).color(pill_color))
                        .child(num(sc_count.to_string(), k.ty.small, pill_color)),
                    format!("thread-sc-toggle/{}", thread.id),
                    tip_label,
                    None,
                    Placement::Top,
                ));
            }
            if let Some(badge) = pr_badge.as_ref() {
                bottom = bottom.child(pr_badge_el(&thread.id, badge, k));
            }
            // Idle timestamps and the provider mark share the space of the hover
            // buttons. Live status, project and PR stay put as the pointer moves.
            let action_w = if s.can_snooze_thread(thread) {
                47.0 // Two 22pt buttons and their gap.
            } else if s.can_settle_thread(thread) {
                22.0
            } else {
                0.0
            };
            let slot_w = if unseen_done && show_provider { 60.0 } else { action_w };
            let mut end = row().min_w(slot_w).gap(6.0).center_y().justify_end().shrink_by(0.0);
            if show_actions || !active {
                end = end.child(hover_action_slot(s, thread, child_ask, show_actions, now_secs, k));
            }
            if !show_actions && show_provider {
                end = end.child(
                    provider_badge_mark(provider_id, 12.0, dark, k).key("card-provider-badge"),
                );
            }
            bottom = bottom.child(end);
            card = card.child(bottom);
        }

        // Surface Side Chats inline underneath their parent thread card using the same crisp
        // `│─` tree branch layout as Thread Groups: visible by default (up to 3 recent, plus
        // any Working/Approval/Done/open ones), collapsible via the parent's `📝 N` toggle.
        let (visible_side_chats, hidden_sc_count) =
            listed_side_chats(s, &thread.id, &side_chats);

        let mut wrap = col().w_full().gap(2.0).child(card.key("card-body"));
        if visible_side_chats.is_empty() {
            return wrap;
        }

        let mut nested = col().grow(1.0).shrink().min_w(0.0).gap(0.0);
        let has_more_sc = hidden_sc_count > 0;
        let sc_total = visible_side_chats.len() + usize::from(has_more_sc);
        for (sc_idx, sc) in visible_side_chats.into_iter().enumerate() {
            let sc_id = sc.id.clone();
            let sc_active = active_sc_id == Some(sc.id.as_str());
            let sc_done = s.is_side_chat_done_unseen(sc);
            let sc_title = if sc.title.trim().is_empty() {
                "Side chat".to_owned()
            } else {
                crate::protocol::single_line_title(&sc.title)
            };
            let sc_is_last = sc_idx + 1 == sc_total;
            let sc_press = sc_id.clone();
            let sc_hover = sc_id.clone();
            let sc_ctx = sc_id.clone();
            nested = nested.child(tree_branch_row(
                row()
                    .key(format!("sidebar-side-chat/{sc_id}"))
                            .role("button")
                            .label(format!("Open side chat: {sc_title}"))
                            .tab_stop(k)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .h(26.0)
                            .px(7.0)
                            .gap(5.0)
                            .radius(7.0)
                            .center_y()
                            .cursor(Cursor::Pointer)
                            .hover_fill(c.layer_02)
                            .fill(if sc_active {
                                c.layer_02
                            } else {
                                Color::TRANSPARENT
                            })
                            .on_hover_change(move |s: &mut AppState, is_hovered, _| {
                                if is_hovered && s.should_prefetch_thread(&sc_hover) {
                                    s.sidebar_hovered_thread = Some(sc_hover.clone());
                                    if s.thread_hover_prefetch_pending.as_deref()
                                        != Some(sc_hover.as_str())
                                    {
                                        s.thread_hover_prefetch_pending = Some(sc_hover.clone());
                                        s.thread_hover_prefetch_at = None;
                                    }
                                } else if !is_hovered {
                                    if s.sidebar_hovered_thread.as_deref()
                                        == Some(sc_hover.as_str())
                                    {
                                        s.sidebar_hovered_thread = None;
                                    }
                                    if s.thread_hover_prefetch_pending.as_deref()
                                        == Some(sc_hover.as_str())
                                    {
                                        s.thread_hover_prefetch_pending = None;
                                        s.thread_hover_prefetch_at = None;
                                    }
                                }
                            })
                            .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
                                if pressing {
                                    s.prefetch_thread_intent(&sc_press);
                                }
                            })
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.open_side_chat_from_sidebar(&sc_id);
                                s.apply_pending_layout_effects(tx);
                            })
                            .on_secondary_press(move |s: &mut AppState, p, tx| {
                                crate::ui::native_menus::open_side_chat_context_menu(
                                    s,
                                    sc_ctx.clone(),
                                    p,
                                    tx,
                                );
                            })
                            .child(icon(&ICON_COMPOSE, 11.0).color(if sc_active {
                                c.text_base
                            } else if sc.is_busy() {
                                c.text_accent
                            } else {
                                c.icon_muted
                            }))
                            .child(
                                text(sc_title)
                                    .grow(1.0)
                                    .shrink()
                                    .min_w(0.0)
                                    .font(if sc_active || sc_done || has_status_label(sc, None) {
                                        k.ty.small_medium
                                    } else {
                                        k.ty.small
                                    })
                                    .color(if sc_active {
                                        c.text_strong
                                    } else {
                                        c.text_base.alpha(0.92)
                                    })
                                    .truncate(),
                            )
                            .child(side_chat_status_badge(sc, sc_done, now_secs, k)),
                c.border_weak,
                7.0,
                None,
                sc_is_last,
            ));
        }
        if has_more_sc {
            let pid_more = thread.id.clone();
            nested = nested.child(tree_branch_row(
                row()
                    .key(format!("sidebar-side-chat-more/{}", thread.id))
                    .role("button")
                    .label(format!("Show {hidden_sc_count} more side chats"))
                    .tab_stop(k)
                    .grow(1.0)
                    .h(22.0)
                    .px(7.0)
                    .radius(6.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState| {
                        s.toggle_parent_side_chats_expanded(&pid_more);
                    })
                    .child(
                        text(format!("+{hidden_sc_count} more"))
                            .font(k.ty.small)
                            .color(c.text_faint),
                    ),
                c.border_weak,
                7.0,
                None,
                true,
            ));
        }

        wrap = wrap.child(
            row()
                .key("card-side-chats-tree")
                .w_full()
                .pl(CARD_INSET + (MONOGRAM - 1.0) / 2.0)
                .pr(2.0)
                .pb(2.0)
                .child(nested),
        );
        wrap
    })
}

/// Compact 1-line row matching Electron `SidebarThreadRow` `"slim"` variant (used inside thread groups,
/// Snoozed, Settled, and Archived shelves) with hover Settle/Unsettle/Snooze/Wake actions.
pub(super) fn lab_slim_row(
    s: &AppState,
    thread: &ThreadShell,
    in_group: bool,
    show_project_badge: bool,
    index: &SidebarIndex,
    now_secs: i64,
    k: &Kit,
) -> El {
    let selected = s.on_threads_page() && s.selected_thread.as_deref() == Some(thread.id.as_str());
    let hovered = s.sidebar_hovered_thread.as_deref() == Some(thread.id.as_str());
    let snooze_open = s.is_snooze_strip_open(thread);
    let renaming = s.is_renaming_thread(&thread.id);
    if renaming {
        s.rename_field_shown.set(true);
    }
    let can_operate = s.can("orchestration:operate");
    let unseen_done = s.has_unseen_completion(thread);
    let woke_unseen = s.is_thread_woke_unseen(thread);
    let project_title = index.project_title(&thread.project_id).unwrap_or("No project");
    let child_ask = index.child_ask(s, &thread.id);

    let mut hasher = crate::ui::theme::FastHasher::new();
    is_dark(k).hash(&mut hasher);
    renaming.hash(&mut hasher);
    if renaming {
        s.rename_input.hash(&mut hasher);
    }
    selected.hash(&mut hasher);
    hovered.hash(&mut hasher);
    snooze_open.hash(&mut hasher);
    in_group.hash(&mut hasher);
    show_project_badge.hash(&mut hasher);
    can_operate.hash(&mut hasher);
    s.can_organize_threads().hash(&mut hasher);
    unseen_done.hash(&mut hasher);
    woke_unseen.hash(&mut hasher);
    s.snooze_wake_rev.hash(&mut hasher);
    project_title.hash(&mut hasher);
    let time_bucket = if thread.is_working_or_waiting() {
        now_secs
    } else {
        now_secs / 60
    };
    time_bucket.hash(&mut hasher);
    hash_thread_shell_meta(thread, &mut hasher);
    let pr_badge = s.resolved_thread_pr_badge(None, thread);
    pr_badge
        .as_ref()
        .map(|b| (b.state.as_str(), b.text.as_str(), b.primary.number))
        .hash(&mut hasher);
    hash_child_ask(child_ask, &mut hasher);
    if let Some((ref agent, ranking)) = s.thread_host_pressure_culprit(None, &thread.id) {
        (1u8, ranking, agent.memory_bytes, agent.cpu_cores.map(f64::to_bits)).hash(&mut hasher);
    } else {
        0u8.hash(&mut hasher);
    }
    let version = hasher.finish();

    let build_row = |with_key: bool| {
        let c = &k.c;
        let id = thread.id.clone();
        let id_hover = thread.id.clone();
        let id_press = thread.id.clone();
        let id_ctx = thread.id.clone();
        let mut r = row()
            .role("button")
            .label(thread.title.clone())
            .tab_stop(k)
            .w_full()
            .h(30.0)
            .shrink_by(0.0)
            .px(8.0)
            .gap(7.0)
            .radius(8.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(crate::ui::theme::sidebar_row_fill(k, selected, hovered || snooze_open))
            .on_hover_change(move |s: &mut AppState, is_hovered, _| {
                s.on_thread_row_hover(&id_hover, is_hovered);
            })
            .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
                if pressing {
                    s.prefetch_thread_intent(&id_press);
                }
            })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.select_thread(id.clone());
                s.apply_pending_layout_effects(tx);
            })
            .on_secondary_press(move |s: &mut AppState, p, tx| {
                crate::ui::native_menus::open_thread_context_menu(s, id_ctx.clone(), p, tx);
            });
        if show_project_badge {
            r = r.child(project_monogram_badge(project_title, 16.0, k));
        }
        if can_operate {
            let id_dbl = thread.id.clone();
            let title_dbl = thread.title.clone();
            r = r.on_double_press(move |s: &mut AppState| {
                s.start_rename_thread(id_dbl.clone(), title_dbl.clone());
            });
        }
        r = r.child(if renaming {
            inline_rename_input(s, RenameTarget::Thread(&thread.id), k)
        } else {
            let regenerating = thread.is_regenerating_title();
            let mut t = text(crate::protocol::single_line_title(&thread.title))
                .key("card-title")
                .grow(1.0)
                .shrink()
                .font(if selected || unseen_done || has_status_label(thread, child_ask) {
                    k.ty.ui_medium
                } else if in_group {
                    k.ty.ui
                } else {
                    k.ty.small
                })
                .color(if regenerating {
                    c.text_muted
                } else if selected {
                    c.text_base
                } else if in_group {
                    c.text_base.alpha(0.88)
                } else {
                    c.text_muted
                })
                .truncate();
            if regenerating {
                t = t.shader(crate::ui::timeline::thinking_shimmer_shader(c.text_strong));
            }
            t
        });
        r = r.children(crate::ui::host_pressure::thread_culprit_icon(s, None, &thread.id, k));
        if with_key {
            r = r.key(format!("thread/{}", thread.id));
        }
        if !hovered && !snooze_open {
            if let Some(badge) = pr_badge.as_ref() {
                r = r.child(pr_badge_el(&thread.id, badge, k));
            }
            let show_group_child_status = in_group
                && (has_status_label(thread, child_ask) || unseen_done);
            if !in_group || show_group_child_status {
                r = r.child(hover_action_slot(s, thread, child_ask, false, now_secs, k));
            }
        } else {
            r = r.child(hover_action_slot(s, thread, child_ask, true, now_secs, k));
        }
        r
    };

    memo(format!("thread/{}", thread.id), version, || build_row(false))
}

pub(super) const SHELF_HEADER_H: f32 = CONTROL_H_MD;

/// Collapsible shelf header matching `SidebarListMarkers` (`Snoozed`, `Settled`, `Archived`).
pub(super) fn lab_shelf_header(
    key: &'static str,
    label: &'static str,
    count: Option<usize>,
    expanded: bool,
    on_toggle: fn(&mut AppState),
    k: &Kit,
) -> El {
    let c = &k.c;
    let mut r = row()
        .key(key)
        .role("button")
        .label(format!("{} {label}", if expanded { "Hide" } else { "Show" }))
        .tab_stop(k)
        .w_full()
        .h(SHELF_HEADER_H)
        .shrink_by(0.0)
        .px(8.0)
        .gap(5.0)
        .radius(k.radius.sm)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .on_press(on_toggle)
        .child(
            icon(
                if expanded {
                    &ICON_CHEVRON_DOWN
                } else {
                    &ICON_CHEVRON_RIGHT
                },
                11.0,
            )
            .color(c.text_faint),
        )
        .child(text(label).font(meta_medium_font(k)).color(c.text_muted));

    if let Some(n) = count {
        r = r.child(num(n.to_string(), meta_font(k), c.text_faint));
    }
    r
}

pub(super) enum LabVirtualEntry {
    PinnedHeader {
        count: usize,
    },
    Card {
        thread_id: String,
        section: SidebarListSection,
        show_project: bool,
    },
    Divider,
    /// A thread of another server.
    Elsewhere {
        server_id: String,
        thread_id: String,
    },
    GroupHeader {
        collapse_id: String,
        section: SidebarListSection,
        name: String,
        member_ids: Vec<String>,
    },
    GroupMember {
        thread_id: String,
        section: SidebarListSection,
        is_first: bool,
        is_last: bool,
        any_selected: bool,
    },
}

impl LabVirtualEntry {
    /// The key of the entry's row.
    pub(super) fn key(&self) -> Cow<'static, str> {
        match self {
            LabVirtualEntry::PinnedHeader { .. } => Cow::Borrowed("pinned-section-header"),
            LabVirtualEntry::Card { thread_id, .. } => Cow::Owned(format!("thread/{thread_id}")),
            LabVirtualEntry::Divider => Cow::Borrowed("pinned-active-divider"),
            LabVirtualEntry::Elsewhere { server_id, thread_id } => {
                Cow::Owned(elsewhere_key(server_id, thread_id))
            }
            LabVirtualEntry::GroupHeader { collapse_id, .. } => {
                Cow::Owned(format!("group-row/{collapse_id}"))
            }
            LabVirtualEntry::GroupMember { thread_id, .. } => {
                Cow::Owned(format!("group-member/{thread_id}"))
            }
        }
    }
}

pub(super) fn collect_lab_section_entries(
    s: &AppState,
    section: SidebarListSection,
    threads: &[&ThreadShell],
    show_project: bool,
    out: &mut Vec<LabVirtualEntry>,
) {
    let section_key = match section {
        SidebarListSection::Pinned => "pinned",
        SidebarListSection::Active => "active",
    };
    let mut group_members: HashMap<&str, Vec<&ThreadShell>> = HashMap::new();
    for thr in threads {
        if let Some(g) = thr.group.as_ref()
            && !g.id.is_empty()
        {
            group_members.entry(g.id.as_str()).or_default().push(*thr);
        }
    }
    let mut emitted_groups: HashSet<&str> = HashSet::new();
    for thr in threads {
        if let Some(g) = thr.group.as_ref()
            && !g.id.is_empty()
            && let Some(members) = group_members.get(g.id.as_str())
            && !members.is_empty()
        {
            if !emitted_groups.insert(g.id.as_str()) {
                continue;
            }
            let collapse_id = format!("{section_key}:{}", g.id);
            let collapsed = s.collapsed_groups.contains(&collapse_id);
            let any_selected = members
                .iter()
                .any(|m| s.selected_thread.as_deref() == Some(m.id.as_str()));
            out.push(LabVirtualEntry::GroupHeader {
                collapse_id,
                section,
                name: g.name.clone(),
                member_ids: members.iter().map(|m| m.id.clone()).collect(),
            });
            if !collapsed {
                let total = members.len();
                for (idx, member) in members.iter().enumerate() {
                    out.push(LabVirtualEntry::GroupMember {
                        thread_id: member.id.clone(),
                        section,
                        is_first: idx == 0,
                        is_last: idx + 1 == total,
                        any_selected,
                    });
                }
            } else if let Some(sel_id) = s.selected_thread.as_deref()
                && let Some(sel_member) = members.iter().find(|m| m.id == sel_id)
            {
                out.push(LabVirtualEntry::GroupMember {
                    thread_id: sel_member.id.clone(),
                    section,
                    is_first: true,
                    is_last: true,
                    any_selected: true,
                });
            }
            continue;
        }
        out.push(LabVirtualEntry::Card {
            thread_id: thr.id.clone(),
            section,
            show_project,
        });
    }
}

/// The side chats listed under a thread's card, and how many a last row says are left out: the
/// three latest of them, or all once asked for, and always those that need a look. Folded away,
/// only those stay.
fn listed_side_chats<'a>(
    s: &AppState,
    parent_id: &str,
    side_chats: &[&'a ThreadShell],
) -> (Vec<&'a ThreadShell>, usize) {
    const LATEST: usize = 3;
    let collapsed = s.is_parent_side_chats_collapsed(parent_id);
    let latest = if collapsed {
        0
    } else if s.expanded_side_chat_parents.contains(parent_id) {
        side_chats.len()
    } else {
        LATEST
    };
    let open = s.active_right_panel_side_chat_id();
    let listed: Vec<&ThreadShell> = side_chats
        .iter()
        .enumerate()
        .filter(|(idx, sc)| {
            *idx < latest
                || sc.is_busy()
                || sc.needs_attention()
                || s.is_side_chat_done_unseen(sc)
                || open == Some(sc.id.as_str())
        })
        .map(|(_, sc)| *sc)
        .collect();
    let hidden = if collapsed || listed.is_empty() { 0 } else { side_chats.len() - listed.len() };
    (listed, hidden)
}

/// Tight per-row height estimate for `sidebar-active-vlist` so off-screen rows never introduce
/// cumulative height drift or scroll jumps when settling or selecting rows.
pub(super) fn estimate_lab_virtual_entry_height(
    s: &AppState,
    entry: &LabVirtualEntry,
    index: &SidebarIndex,
) -> f32 {
    match entry {
        LabVirtualEntry::PinnedHeader { .. } => 22.0,
        LabVirtualEntry::Divider => 9.0,
        LabVirtualEntry::GroupHeader { .. } => 35.0,
        LabVirtualEntry::Elsewhere { .. } => 54.0,
        LabVirtualEntry::Card { thread_id, .. } | LabVirtualEntry::GroupMember { thread_id, .. } => {
            let mut h = 54.0;
            if s.sidebar_snooze_menu_thread.as_deref() == Some(thread_id.as_str()) {
                h += 32.0;
            }
            if index.has_side_chats(thread_id) {
                let side_chats = index.side_chats(s, thread_id);
                let (listed, hidden) = listed_side_chats(s, thread_id, &side_chats);
                if !listed.is_empty() {
                    // A gap above and below, a row for each, and one that says how many are left out.
                    h += 4.0 + listed.len() as f32 * 28.0;
                    if hidden > 0 {
                        h += 24.0;
                    }
                }
            }
            h
        }
    }
}

/// Counts distinct linked pull requests across a thread group's members (matching Electron's
/// `threadGroupPullRequestCount` header indicator `⎇ N`).
pub(super) fn group_unique_pr_count(members: &[&ThreadShell]) -> usize {
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    for thr in members {
        for pr in thr.active_pull_requests() {
            if pr.number > 0 {
                seen.insert((pr.repository.to_ascii_lowercase(), pr.number));
            }
        }
    }
    seen.len()
}

/// Crisp horizontal insertion bar pinned to the top or bottom edge of a hovered sidebar row.
fn drop_indicator_overlay(top: bool, indented: bool, k: &Kit) -> El {
    let accent = k.c.bg_accent;
    let inset_l = if indented { 22.0 } else { 4.0 };
    row()
        .pin(
            Some(inset_l),
            top.then_some(-2.5),
            Some(4.0),
            (!top).then_some(-2.5),
        )
        .h(6.0)
        .center_y()
        .inert()
        .child(el().size(6.0, 6.0).radius(3.0).fill(accent).shrink_by(0.0))
        .child(el().grow(1.0).h(2.0).radius(1.0).fill(accent))
}

fn resolve_card_drop_target(
    drag: &SidebarThreadDrag,
    section: SidebarListSection,
    target_tid: &str,
    point: rune::PointerEvent,
) -> Option<SidebarDropTarget> {
    match &drag.kind {
        SidebarDragKind::Thread { thread_id, .. } if thread_id == target_tid => return None,
        SidebarDragKind::Group { source_section, .. } if *source_section != section => return None,
        _ => {}
    }
    let edge = if point.y < point.h * 0.5 {
        SidebarDropEdge::Before
    } else {
        SidebarDropEdge::After
    };
    Some(SidebarDropTarget::SectionSlot {
        section,
        unit: SidebarReorderUnit::Thread(target_tid.to_owned()),
        edge,
    })
}

fn resolve_group_header_drop_target(
    drag: &SidebarThreadDrag,
    section: SidebarListSection,
    target_gid: &str,
    first_member_id: Option<&str>,
    member_count: usize,
    point: rune::PointerEvent,
) -> Option<SidebarDropTarget> {
    match &drag.kind {
        SidebarDragKind::Group {
            group_id,
            source_section,
            ..
        } => {
            if group_id == target_gid || *source_section != section {
                return None;
            }
            let edge = if point.y < point.h * 0.5 {
                SidebarDropEdge::Before
            } else {
                SidebarDropEdge::After
            };
            Some(SidebarDropTarget::SectionSlot {
                section,
                unit: SidebarReorderUnit::Group(target_gid.to_owned()),
                edge,
            })
        }
        SidebarDragKind::Thread {
            thread_id,
            source_group_id,
            source_section,
        } => {
            let same_group = source_group_id.as_deref() == Some(target_gid);
            if point.y < point.h * 0.25 {
                if same_group && member_count <= 1 {
                    return None;
                }
                return Some(SidebarDropTarget::SectionSlot {
                    section,
                    unit: SidebarReorderUnit::Group(target_gid.to_owned()),
                    edge: SidebarDropEdge::Before,
                });
            }
            if !same_group || *source_section != section {
                Some(SidebarDropTarget::Group(target_gid.to_owned()))
            } else if let Some(first) = first_member_id
                && first != thread_id
            {
                Some(SidebarDropTarget::GroupMemberSlot {
                    section,
                    group_id: target_gid.to_owned(),
                    member_id: first.to_owned(),
                    edge: SidebarDropEdge::Before,
                })
            } else {
                None
            }
        }
    }
}

fn resolve_group_member_drop_target(
    drag: &SidebarThreadDrag,
    section: SidebarListSection,
    target_gid: &str,
    target_mid: &str,
    is_first: bool,
    is_last: bool,
    point: rune::PointerEvent,
) -> Option<SidebarDropTarget> {
    match &drag.kind {
        SidebarDragKind::Group {
            group_id,
            source_section,
            ..
        } => {
            if group_id == target_gid || *source_section != section {
                return None;
            }
            let edge = if is_first && point.y < point.h * 0.5 {
                SidebarDropEdge::Before
            } else {
                SidebarDropEdge::After
            };
            Some(SidebarDropTarget::SectionSlot {
                section,
                unit: SidebarReorderUnit::Group(target_gid.to_owned()),
                edge,
            })
        }
        SidebarDragKind::Thread { thread_id, .. } => {
            if thread_id == target_mid {
                return None;
            }
            if is_last && point.y >= point.h * 0.80 {
                return Some(SidebarDropTarget::SectionSlot {
                    section,
                    unit: SidebarReorderUnit::Group(target_gid.to_owned()),
                    edge: SidebarDropEdge::After,
                });
            }
            let edge = if point.y < point.h * 0.5 {
                SidebarDropEdge::Before
            } else {
                SidebarDropEdge::After
            };
            Some(SidebarDropTarget::GroupMemberSlot {
                section,
                group_id: target_gid.to_owned(),
                member_id: target_mid.to_owned(),
                edge,
            })
        }
    }
}

/// Electron-style Thread Group header (`SidebarThreadGroup.tsx`):
/// minimal chevron + group title + right-aligned `⎇ PRs` + member count (swapping to `⋯` on hover).
/// Group members are emitted as separate virtualized `LabVirtualEntry::GroupMember` rows so
/// settling or clicking any member keeps row heights uniform and eliminates scroll jumps.
pub(super) fn render_lab_group_header(
    s: &AppState,
    collapse_id: &str,
    section: SidebarListSection,
    group_name: &str,
    members: &[&ThreadShell],
    index: &SidebarIndex,
    k: &Kit,
) -> El {
    let c = &k.c;
    if members.is_empty() {
        return el();
    }
    let collapsed = s.collapsed_groups.contains(collapse_id);
    let can_operate = s.can("orchestration:operate");
    let any_selected = members
        .iter()
        .any(|m| s.selected_thread.as_deref() == Some(m.id.as_str()));
    let any_attention =
        members.iter().any(|m| m.needs_attention() || index.child_ask(s, &m.id).is_some());
    let any_done = members.iter().any(|m| {
        s.has_unseen_completion(m)
            || index.side_chats(s, &m.id).iter().any(|side| s.is_side_chat_done_unseen(side))
    });
    let any_busy = members.iter().any(|m| m.is_busy() || m.is_waiting());
    let pr_count = group_unique_pr_count(members);
    let toggle_id = collapse_id.to_owned();
    let hover_cid = collapse_id.to_owned();
    let group_hovered = s.sidebar_hovered_group.as_deref() == Some(collapse_id);

    let group_obj = members[0].group.clone();
    let group_id = group_obj
        .as_ref()
        .map(|g| g.id.clone())
        .unwrap_or_default();
    let is_being_dragged = !group_id.is_empty() && s.is_group_being_dragged(&group_id, section);
    let is_drop_hovered = !group_id.is_empty()
        && s.sidebar_drag_target.as_ref() == Some(&SidebarDropTarget::Group(group_id.clone()));
    let insert_before = !group_id.is_empty()
        && s.sidebar_drag_target.as_ref()
            == Some(&SidebarDropTarget::SectionSlot {
                section,
                unit: SidebarReorderUnit::Group(group_id.clone()),
                edge: SidebarDropEdge::Before,
            });
    let insert_after_collapsed = !group_id.is_empty()
        && s.sidebar_drag_target.as_ref()
            == Some(&SidebarDropTarget::SectionSlot {
                section,
                unit: SidebarReorderUnit::Group(group_id.clone()),
                edge: SidebarDropEdge::After,
            })
        && collapsed
        && !any_selected;
    let renaming = !group_id.is_empty() && s.renaming_group.as_deref() == Some(collapse_id);
    if renaming {
        s.rename_field_shown.set(true);
    }
    let more_anchor_key = format!("group-more/{collapse_id}");
    let menu_open = s
        .sidebar_group_menu
        .as_ref()
        .is_some_and(|(_, ak)| ak == &more_anchor_key);
    let display_title = if !group_name.trim().is_empty() {
        crate::protocol::single_line_title(group_name)
    } else {
        crate::protocol::single_line_title(&members[0].title)
    };

    let title_el = if renaming {
        inline_rename_input(s, RenameTarget::Group(collapse_id), k)
    } else {
        text(display_title.clone())
            .grow(1.0)
            .shrink()
            .font(k.ty.ui_medium)
            .color(if any_selected || group_hovered {
                c.text_base
            } else {
                c.text_base.alpha(0.80)
            })
            .truncate()
    };

    // Left chevron hit zone inside `hdr_btn` (`pl(6) + chevron(11) + half of gap(7)`).
    const GROUP_CHEVRON_HIT_X: f32 = 20.0;

    let gid_ctx = group_id.clone();
    let ak_ctx = more_anchor_key.clone();
    let has_group_id = !group_id.is_empty();
    let mut hdr_btn = row()
        .key(format!("group/{collapse_id}"))
        .role("button")
        .label(format!(
            "{} group {display_title}",
            if collapsed { "Expand" } else { "Collapse" }
        ))
        .tab_stop(k)
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .h(30.0)
        .pl(6.0)
        .pr(4.0)
        .gap(7.0)
        .radius(7.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            let on_title = tx
                .press_point()
                .is_some_and(|p| p.x > GROUP_CHEVRON_HIT_X);
            let defer = has_group_id
                && s.can("orchestration:operate")
                && tx.press_clicks() > 0
                && on_title;
            s.press_group_header(&toggle_id, defer, tx);
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            s.cancel_pending_group_toggle(tx);
            if !gid_ctx.is_empty() {
                crate::ui::native_menus::open_group_menu(
                    s,
                    gid_ctx.clone(),
                    ak_ctx.clone(),
                    p,
                    tx,
                );
            }
        })
        .child(
            icon(
                if collapsed {
                    &ICON_CHEVRON_RIGHT
                } else {
                    &ICON_CHEVRON_DOWN
                },
                11.0,
            )
            .color(c.text_faint),
        );
    hdr_btn = hdr_btn.child(title_el);

    if pr_count > 0 {
        hdr_btn = hdr_btn.child(
            row()
                .gap(2.5)
                .center_y()
                .child(icon(&ICON_PR, 11.5).color(c.text_faint))
                .child(
                    text(pr_count.to_string())
                        .font(k.ty.small.mono())
                        .color(c.text_faint),
                ),
        );
    }

    if can_operate && !renaming && !group_id.is_empty() {
        let cid_dbl = collapse_id.to_owned();
        let member_count = members.len();
        let drag_title = display_title.clone();
        let drag_payload_data = SidebarThreadDrag {
            kind: SidebarDragKind::Group {
                group_id: group_id.clone(),
                source_section: section,
                member_count,
            },
            title: drag_title.clone(),
            project_title: String::new(),
        };
        hdr_btn = hdr_btn
            .on_double_press(move |s: &mut AppState, tx: &mut Tx| {
                if tx.press_point().is_none_or(|p| p.x > GROUP_CHEVRON_HIT_X) {
                    s.cancel_pending_group_toggle(tx);
                    s.start_rename_group(&cid_dbl);
                }
            })
            .on_drag_payload(move |s: &AppState| {
                (s.can("orchestration:operate") && s.renaming_group.is_none())
                    .then(|| DragPayload::new(drag_payload_data.clone()))
            })
            .drag_preview(move |s: &AppState| {
                let preview_k = s.custom.look.kit_rc(s.is_dark_theme());
                let c = &preview_k.c;
                drag_preview_card(
                    icon(&ICON_LAYERS, 13.0).color(c.text_accent),
                    drag_title.clone(),
                    Some(
                        text(member_count.to_string())
                            .font(preview_k.ty.small.mono())
                            .color(c.text_muted),
                    ),
                    &preview_k,
                )
            })
            .on_payload_drag_start(|s: &mut AppState, payload, tx| {
                s.cancel_pending_group_toggle(tx);
                if let Some(d) = payload.downcast_ref::<SidebarThreadDrag>() {
                    s.start_sidebar_thread_drag(d.clone());
                }
            })
            .on_payload_drag_end(|s: &mut AppState, _, _| {
                s.clear_sidebar_drag();
            });
    }

    let gid_btn = group_id.clone();
    let ak_btn = more_anchor_key.clone();
    let show_more = group_hovered || menu_open;

    // Rightmost slot: swaps cleanly between member count (or collapsed urgent status), `⋯` menu on hover,
    // or a crisp `+ Drop` chip while a thread is dragged over this group.
    let trailing_slot = if is_drop_hovered {
        row()
            .key(more_anchor_key)
            .h(18.0)
            .px(6.0)
            .radius(5.0)
            .center()
            .fill(c.bg_accent.alpha(0.22))
            .child(text("Drop").font(k.ty.small_medium).color(c.text_accent))
    } else if show_more {
        icon_tile(
            22.0,
            6.0,
            format!("Group actions: {display_title}"),
            &ICON_MORE_HORIZONTAL,
            13.0,
            if menu_open { c.text_base } else { c.text_muted },
            k,
        )
        .key(more_anchor_key)
        .fill(if menu_open {
            c.layer_02
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if !gid_btn.is_empty() {
                crate::ui::native_menus::open_group_menu(
                    s,
                    gid_btn.clone(),
                    ak_btn.clone(),
                    ak_btn.clone(),
                    tx,
                );
            }
        })
    } else {
        let indicator = if collapsed && any_attention {
            status_dot(c.warning.fg)
        } else if collapsed && any_busy {
            status_dot(c.text_accent)
        } else if collapsed && any_done {
            done_status(k)
        } else {
            text(members.len().to_string())
                .font(k.ty.small.mono())
                .color(c.text_faint)
        };
        row()
            .key(more_anchor_key)
            .min_w(18.0)
            .h(22.0)
            .center()
            .child(indicator)
    };

    let mut hdr = row()
        .w_full()
        .h(30.0)
        .pr(4.0)
        .gap(2.0)
        .radius(7.0)
        .center_y()
        .fill(if is_drop_hovered {
            c.bg_accent.alpha(0.16)
        } else if group_hovered || menu_open {
            c.layer_01.alpha(0.75)
        } else {
            Color::TRANSPARENT
        })
        .on_hover_change(move |s: &mut AppState, over, _| {
            if over {
                s.sidebar_hovered_group = Some(hover_cid.clone());
            } else if s.sidebar_hovered_group.as_deref() == Some(hover_cid.as_str()) {
                s.sidebar_hovered_group = None;
            }
        })
        .child(hdr_btn)
        .child(trailing_slot);
    if is_being_dragged {
        hdr = hdr.opacity(0.42);
    }
    if is_drop_hovered {
        hdr = hdr.border(1.5, c.bg_accent.alpha(0.85));
    }

    let mut wrap = col().w_full().pt(4.0).pb(1.0).child(hdr);
    if insert_before {
        wrap = wrap.child(drop_indicator_overlay(true, false, k));
    } else if insert_after_collapsed {
        wrap = wrap.child(drop_indicator_overlay(false, false, k));
    }
    if let Some(target_group) = group_obj
        && !target_group.id.is_empty()
    {
        let hover_gid = target_group.id.clone();
        let drop_gid = target_group.id.clone();
        let first_mid_hover = members.first().map(|m| m.id.clone());
        let first_mid_drop = first_mid_hover.clone();
        let member_count = members.len();
        wrap = wrap
            .accepts_payload(|s: &AppState, p| {
                s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
            })
            .on_payload_hover(move |s: &mut AppState, hover, _| {
                let Some(drag) = hover.downcast_ref::<SidebarThreadDrag>() else {
                    return;
                };
                if hover.over() {
                    if let Some(point) = hover.point() {
                        let target = resolve_group_header_drop_target(
                            drag,
                            section,
                            &hover_gid,
                            first_mid_hover.as_deref(),
                            member_count,
                            point,
                        );
                        s.set_sidebar_drag_target(target);
                    }
                } else {
                    let owns_target = match s.sidebar_drag_target.as_ref() {
                        Some(SidebarDropTarget::Group(gid)) => gid == &hover_gid,
                        Some(SidebarDropTarget::SectionSlot {
                            section: sec,
                            unit: SidebarReorderUnit::Group(gid),
                            ..
                        }) => *sec == section && gid == &hover_gid,
                        Some(SidebarDropTarget::GroupMemberSlot {
                            section: sec,
                            group_id: gid,
                            ..
                        }) => *sec == section && gid == &hover_gid,
                        _ => false,
                    };
                    if owns_target {
                        s.set_sidebar_drag_target(None);
                    }
                }
            })
            .on_payload_drop_as(move |s: &mut AppState, drag: &SidebarThreadDrag, point, tx| {
                if let Some(target) = resolve_group_header_drop_target(
                    drag,
                    section,
                    &drop_gid,
                    first_mid_drop.as_deref(),
                    member_count,
                    point,
                ) {
                    s.drop_sidebar_drag(drag, target);
                    s.blur_for_sidebar_action(tx);
                } else {
                    s.clear_sidebar_drag();
                }
            });
    }
    wrap
}

/// Renders one flat virtualized member row inside a thread group with its seamless left tree rail.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_lab_group_member(
    s: &AppState,
    member: &ThreadShell,
    section: SidebarListSection,
    is_first: bool,
    is_last: bool,
    any_selected: bool,
    index: &SidebarIndex,
    layout: CardLayout,
    k: &Kit,
) -> El {
    let c = &k.c;
    let group_id = member
        .group
        .as_ref()
        .map(|g| g.id.clone())
        .unwrap_or_default();
    let is_drop_hovered = !group_id.is_empty()
        && (s.sidebar_drag_target.as_ref() == Some(&SidebarDropTarget::Group(group_id.clone()))
            || matches!(
                s.sidebar_drag_target.as_ref(),
                Some(SidebarDropTarget::GroupMemberSlot {
                    section: sec,
                    group_id: gid,
                    ..
                }) if *sec == section && gid == &group_id
            ));
    let insert_member_before = !group_id.is_empty()
        && s.sidebar_drag_target.as_ref()
            == Some(&SidebarDropTarget::GroupMemberSlot {
                section,
                group_id: group_id.clone(),
                member_id: member.id.clone(),
                edge: SidebarDropEdge::Before,
            });
    let insert_member_after = !group_id.is_empty()
        && s.sidebar_drag_target.as_ref()
            == Some(&SidebarDropTarget::GroupMemberSlot {
                section,
                group_id: group_id.clone(),
                member_id: member.id.clone(),
                edge: SidebarDropEdge::After,
            });
    let insert_after_group = is_last
        && !group_id.is_empty()
        && s.sidebar_drag_target.as_ref()
            == Some(&SidebarDropTarget::SectionSlot {
                section,
                unit: SidebarReorderUnit::Group(group_id.clone()),
                edge: SidebarDropEdge::After,
            });
    let line_color = if is_drop_hovered {
        c.bg_accent
    } else if any_selected {
        c.border_strong
    } else {
        c.border_weak
    };
    let mut wrap = col()
        .w_full()
        .pl(11.0)
        .radius(7.0)
        .fill(if is_drop_hovered {
            c.bg_accent.alpha(0.08)
        } else {
            Color::TRANSPARENT
        })
        .child(tree_branch_row(
            lab_thread_card(s, member, true, true, index, layout, k),
            line_color,
            8.0,
            Some(16.0),
            is_last,
        ));
    if insert_member_before {
        wrap = wrap.child(drop_indicator_overlay(true, true, k));
    } else if insert_member_after {
        wrap = wrap.child(drop_indicator_overlay(false, true, k));
    } else if insert_after_group {
        wrap = wrap.child(drop_indicator_overlay(false, false, k));
    }
    if !group_id.is_empty() {
        let hover_gid = group_id.clone();
        let hover_mid = member.id.clone();
        let drop_gid = group_id;
        let drop_mid = member.id.clone();
        wrap = wrap
            .accepts_payload(|s: &AppState, p| {
                s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
            })
            .on_payload_hover(move |s: &mut AppState, hover, _| {
                let Some(drag) = hover.downcast_ref::<SidebarThreadDrag>() else {
                    return;
                };
                if hover.over() {
                    if let Some(point) = hover.point() {
                        let target = resolve_group_member_drop_target(
                            drag, section, &hover_gid, &hover_mid, is_first, is_last, point,
                        );
                        s.set_sidebar_drag_target(target);
                    }
                } else {
                    let owns_target = match s.sidebar_drag_target.as_ref() {
                        Some(SidebarDropTarget::GroupMemberSlot {
                            section: sec,
                            group_id: gid,
                            member_id: mid,
                            ..
                        }) => *sec == section && gid == &hover_gid && mid == &hover_mid,
                        Some(SidebarDropTarget::SectionSlot {
                            section: sec,
                            unit: SidebarReorderUnit::Group(gid),
                            ..
                        }) => *sec == section && gid == &hover_gid,
                        _ => false,
                    };
                    if owns_target {
                        s.set_sidebar_drag_target(None);
                    }
                }
            })
            .on_payload_drop_as(move |s: &mut AppState, drag: &SidebarThreadDrag, point, tx| {
                if let Some(target) = resolve_group_member_drop_target(
                    drag, section, &drop_gid, &drop_mid, is_first, is_last, point,
                ) {
                    s.drop_sidebar_drag(drag, target);
                    s.blur_for_sidebar_action(tx);
                } else {
                    s.clear_sidebar_drag();
                }
            });
    }
    wrap
}

/// Classic "Boring Sidebar" row (project folders mode, toggled via Settings / Command Palette).
pub(super) fn boring_thread_row(
    s: &AppState,
    thread: &ThreadShell,
    selected: bool,
    index: &SidebarIndex,
    k: &Kit,
) -> El {
    let can_operate = s.can("orchestration:operate");
    let mut subtitle = match thread.branch.as_deref() {
        Some(branch) if !branch.is_empty() => branch.to_owned(),
        _ => thread.model_selection.display_label(),
    };
    if thread.is_snoozed() {
        subtitle = format!("zzz · {subtitle}");
    }
    if thread.is_pinned() {
        subtitle = format!("★ {subtitle}");
    }
    if let Some((agent, ranking)) = s.thread_host_pressure_culprit(None, &thread.id) {
        let usage = crate::protocol::format_agent_usage(&agent, ranking);
        subtitle = format!("▲ {usage} · {subtitle}");
    }
    let id = thread.id.clone();
    let id_dbl = thread.id.clone();
    let title_dbl = thread.title.clone();

    let child_ask = index.child_ask(s, &thread.id);
    let emphasized = selected || s.has_unseen_completion(thread) || has_status_label(thread, child_ask);
    let mut r = SidebarRow::new(crate::protocol::single_line_title(&thread.title))
        .height(40.0)
        .subtitle(subtitle)
        .title_style(if emphasized { k.ty.ui_medium.lh(16.0) } else { k.ty.ui_compact })
        .selected(selected)
        .on_select(move |s: &mut AppState, tx: &mut Tx| {
            if s.search.text.trim().is_empty() {
                s.select_thread(id.clone());
                s.apply_pending_layout_effects(tx);
            } else {
                s.open_search_result(id.clone(), tx);
            }
        });

    if can_operate {
        r = r.on_double_click(move |s: &mut AppState, _| {
            s.start_rename_thread(id_dbl.clone(), title_dbl.clone());
        });
    }

    if thread.needs_attention() || child_ask.is_some() {
        r = r.status(RowStatus::Attention);
    } else if thread.is_busy() {
        r = r.status(RowStatus::Busy);
    }

    let renaming = s.is_renaming_thread(&thread.id);
    if renaming {
        s.rename_field_shown.set(true);
        r = r.renaming(
            &s.rename_input,
            |s: &mut AppState| &mut s.rename_input,
            |s: &mut AppState, _| s.commit_rename_thread(),
            |s: &mut AppState, _| {
                s.end_rename_thread();
            },
        );
    }

    let id_ctx = thread.id.clone();
    let id_hover = thread.id.clone();
    let id_press = thread.id.clone();
    let mut row = r.build(k);
    if renaming {
        let id_blur = thread.id.clone();
        row = row.chain_on_focus_within_change(move |s: &mut AppState, within, _| {
            if !within {
                s.blur_rename_thread(&id_blur);
            }
        });
    }
    row.key(format!("thread/{}", thread.id))
        .on_hover_change(move |s: &mut AppState, is_hovered, _| {
            s.on_thread_row_hover(&id_hover, is_hovered);
        })
        .on_pressing_change(move |s: &mut AppState, pressing: bool, _| {
            if pressing {
                s.prefetch_thread_intent(&id_press);
            }
        })
        .on_secondary_press(move |s: &mut AppState, p, tx| {
            crate::ui::native_menus::open_thread_context_menu(s, id_ctx.clone(), p, tx);
        })
}

pub(super) fn boring_filter_pills(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let pill = |key: &'static str, label: &'static str, target: ThreadFilter| {
        let active = s.thread_filter == target;
        row()
            .key(key)
            .role("button")
            .label(label)
            .a11y_selected(active)
            .tab_stop(k)
            .px(8.0)
            .py(4.0)
            .radius(k.radius.sm)
            .cursor(Cursor::Pointer)
            .hover_fill(if active { c.layer_03 } else { c.layer_01 })
            .fill(if active { c.layer_02 } else { Color::TRANSPARENT })
            .center_y()
            .on_press(move |s: &mut AppState| s.set_thread_filter(target))
            .child(
                text(label)
                    .font(if active {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if active { c.text_base } else { c.text_muted }),
            )
    };
    row()
        .w_full()
        .gap(2.0)
        .child(pill("filter-active", "Active", ThreadFilter::Active))
        .child(pill("filter-settled", "Settled", ThreadFilter::Settled))
        .child(pill("filter-archived", "Archived", ThreadFilter::Archived))
}

/// One row of the Lab sidebar's list.
pub(super) fn lab_entry_row(
    s: &AppState,
    entry: &LabVirtualEntry,
    index: &SidebarIndex,
    layout: CardLayout,
    k: &Kit,
) -> El {
    match entry {
        LabVirtualEntry::PinnedHeader { count } => {
            let hovered = s.sidebar_drag_target.as_ref()
                == Some(&SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Pinned,
                    at_start: true,
                });
            let mut hdr = row()
                .w_full()
                .h(22.0)
                .px(8.0)
                .gap(5.0)
                .radius(6.0)
                .center_y()
                .fill(if hovered {
                    k.c.bg_accent.alpha(0.14)
                } else {
                    Color::TRANSPARENT
                })
                .child(icon(&ICON_PIN_FILLED, 10.5).color(pin_accent_color(k)))
                .child(text("Pinned").font(meta_medium_font(k)).color(k.c.text_muted))
                .child(num(count.to_string(), meta_font(k), k.c.text_faint));
            if hovered {
                hdr = hdr.child(drop_indicator_overlay(false, false, k));
            }
            hdr.accepts_payload(|s: &AppState, p| {
                s.can("orchestration:operate")
                    && p.downcast_ref::<SidebarThreadDrag>().is_some_and(|d| {
                        !matches!(
                            d.kind,
                            SidebarDragKind::Group {
                                source_section: SidebarListSection::Active,
                                ..
                            }
                        )
                    })
            })
            .on_payload_hover(|s: &mut AppState, hover, _| {
                let target = SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Pinned,
                    at_start: true,
                };
                if hover.over() {
                    s.set_sidebar_drag_target(Some(target));
                } else if s.sidebar_drag_target.as_ref() == Some(&target) {
                    s.set_sidebar_drag_target(None);
                }
            })
            .on_payload_drop_as(|s: &mut AppState, drag: &SidebarThreadDrag, _, tx| {
                s.drop_sidebar_drag(
                    drag,
                    SidebarDropTarget::SectionBoundary {
                        section: SidebarListSection::Pinned,
                        at_start: true,
                    },
                );
                s.blur_for_sidebar_action(tx);
            })
        }
        LabVirtualEntry::Card {
            thread_id,
            section,
            show_project,
        } => {
            let Some(thr) = index.thread(s, thread_id) else {
                return el();
            };
            let section = *section;
            let insert_before = s.sidebar_drag_target.as_ref()
                == Some(&SidebarDropTarget::SectionSlot {
                    section,
                    unit: SidebarReorderUnit::Thread(thread_id.clone()),
                    edge: SidebarDropEdge::Before,
                });
            let insert_after = s.sidebar_drag_target.as_ref()
                == Some(&SidebarDropTarget::SectionSlot {
                    section,
                    unit: SidebarReorderUnit::Thread(thread_id.clone()),
                    edge: SidebarDropEdge::After,
                });
            let hover_tid = thread_id.clone();
            let drop_tid = thread_id.clone();
            let mut wrap = col()
                .w_full()
                .py(1.0)
                .child(lab_thread_card(
                    s,
                    thr,
                    *show_project,
                    true,
                    index,
                    layout,
                    k,
                ))
                .accepts_payload(|s: &AppState, p| {
                    s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
                })
                .on_payload_hover(move |s: &mut AppState, hover, _| {
                    let Some(drag) = hover.downcast_ref::<SidebarThreadDrag>() else {
                        return;
                    };
                    if hover.over() {
                        if let Some(point) = hover.point() {
                            let target =
                                resolve_card_drop_target(drag, section, &hover_tid, point);
                            s.set_sidebar_drag_target(target);
                        }
                    } else if matches!(
                        s.sidebar_drag_target.as_ref(),
                        Some(SidebarDropTarget::SectionSlot {
                            section: sec,
                            unit: SidebarReorderUnit::Thread(tid),
                            ..
                        }) if *sec == section && tid == &hover_tid
                    ) {
                        s.set_sidebar_drag_target(None);
                    }
                })
                .on_payload_drop_as(move |s: &mut AppState, drag: &SidebarThreadDrag, point, tx| {
                    if let Some(target) = resolve_card_drop_target(drag, section, &drop_tid, point)
                    {
                        s.drop_sidebar_drag(drag, target);
                        s.blur_for_sidebar_action(tx);
                    } else {
                        s.clear_sidebar_drag();
                    }
                });
            if insert_before {
                wrap = wrap.child(drop_indicator_overlay(true, false, k));
            } else if insert_after {
                wrap = wrap.child(drop_indicator_overlay(false, false, k));
            }
            wrap
        }
        LabVirtualEntry::Elsewhere { server_id, thread_id } => {
            elsewhere_entry(s, server_id, thread_id, layout, k)
        }
        LabVirtualEntry::Divider => {
            let pin_end = s.sidebar_drag_target.as_ref()
                == Some(&SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Pinned,
                    at_start: false,
                });
            let active_start = s.sidebar_drag_target.as_ref()
                == Some(&SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Active,
                    at_start: true,
                });
            let resolve_div = |drag: &SidebarThreadDrag, point: rune::PointerEvent| match drag.kind
            {
                SidebarDragKind::Group {
                    source_section: SidebarListSection::Pinned,
                    ..
                } => SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Pinned,
                    at_start: false,
                },
                SidebarDragKind::Group {
                    source_section: SidebarListSection::Active,
                    ..
                } => SidebarDropTarget::SectionBoundary {
                    section: SidebarListSection::Active,
                    at_start: true,
                },
                SidebarDragKind::Thread { .. } => {
                    if point.y < point.h * 0.5 {
                        SidebarDropTarget::SectionBoundary {
                            section: SidebarListSection::Pinned,
                            at_start: false,
                        }
                    } else {
                        SidebarDropTarget::SectionBoundary {
                            section: SidebarListSection::Active,
                            at_start: true,
                        }
                    }
                }
            };
            let mut div = col()
                .w_full()
                .py(4.0)
                .child(h_rule(k))
                .accepts_payload(|s: &AppState, p| {
                    s.can("orchestration:operate") && p.is::<SidebarThreadDrag>()
                })
                .on_payload_hover(move |s: &mut AppState, hover, _| {
                    let Some(drag) = hover.downcast_ref::<SidebarThreadDrag>() else {
                        return;
                    };
                    if hover.over() {
                        if let Some(point) = hover.point() {
                            s.set_sidebar_drag_target(Some(resolve_div(drag, point)));
                        }
                    } else if matches!(
                        s.sidebar_drag_target.as_ref(),
                        Some(
                            SidebarDropTarget::SectionBoundary {
                                section: SidebarListSection::Pinned,
                                at_start: false,
                            } | SidebarDropTarget::SectionBoundary {
                                section: SidebarListSection::Active,
                                at_start: true,
                            }
                        )
                    ) {
                        s.set_sidebar_drag_target(None);
                    }
                })
                .on_payload_drop_as(move |s: &mut AppState, drag: &SidebarThreadDrag, point, tx| {
                    s.drop_sidebar_drag(drag, resolve_div(drag, point));
                    s.blur_for_sidebar_action(tx);
                });
            if pin_end {
                div = div.child(drop_indicator_overlay(true, false, k));
            } else if active_start {
                div = div.child(drop_indicator_overlay(false, false, k));
            }
            div
        }
        LabVirtualEntry::GroupHeader {
            collapse_id,
            section,
            name,
            member_ids,
        } => {
            let members: Vec<&ThreadShell> = member_ids
                .iter()
                .filter_map(|mid| index.thread(s, mid))
                .collect();
            if members.is_empty() {
                return el();
            }
            render_lab_group_header(
                s,
                collapse_id,
                *section,
                name,
                &members,
                index,
                k,
            )
        }
        LabVirtualEntry::GroupMember {
            thread_id,
            section,
            is_first,
            is_last,
            any_selected,
        } => {
            let Some(thr) = index.thread(s, thread_id) else {
                return el();
            };
            render_lab_group_member(
                s,
                thr,
                *section,
                *is_first,
                *is_last,
                *any_selected,
                index,
                layout,
                k,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::protocol::ThreadLineage;

    const PARENT: &str = "thr-rune-port";

    /// A window whose open thread has `count` side chats, the ones at `busy` running.
    fn with_side_chats(count: usize, busy: &[usize]) -> Runtime<AppState> {
        let mut state = AppState::new_with_fixtures();
        let parent = state.thread_by_id(PARENT).expect("a fixture").clone();
        state.threads.retain(|t| !t.is_side_chat());
        for i in 0..count {
            let mut chat = parent.clone();
            chat.id = format!("side-{i}");
            chat.title = format!("Side chat {i}");
            chat.group = None;
            chat.pinned_at = None;
            chat.status = if busy.contains(&i) { "running" } else { "idle" }.to_owned();
            chat.lineage = Some(Box::new(ThreadLineage {
                parent_thread_id: Some(PARENT.to_owned()),
                side_chat: Some(true),
                ..ThreadLineage::default()
            }));
            state.threads.push(chat);
        }
        let mut rt = Runtime::new(state, crate::ui::view, (1360.0, 1400.0), Env::new(true, 1.0));
        rt.poll = Some(crate::poll);
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<AppState>) {
        for _ in 0..20 {
            if !rt.step_headless(1.0 / 60.0) {
                break;
            }
        }
    }

    /// Every row on screen, what it was taken to be tall and how tall it is.
    fn heights(rt: &Runtime<AppState>) -> Vec<(String, f32, f32)> {
        let s = &rt.state;
        let index = s.sidebar_index();
        let parts = s.partition_lab_threads();
        let mut entries = Vec::new();
        collect_lab_section_entries(s, SidebarListSection::Pinned, &parts.pinned, true, &mut entries);
        entries.push(LabVirtualEntry::Divider);
        collect_lab_section_entries(s, SidebarListSection::Active, &parts.active, true, &mut entries);
        let shown = rt.elements();
        entries
            .iter()
            .filter_map(|entry| {
                let key = entry.key();
                let el = shown.iter().find(|e| e.key.as_deref() == Some(&*key))?;
                Some((
                    key.into_owned(),
                    estimate_lab_virtual_entry_height(s, entry, &index),
                    el.rect[3],
                ))
            })
            .collect()
    }

    #[test]
    fn rows_are_as_tall_as_they_were_taken_to_be() {
        for (count, busy) in [(0, &[][..]), (2, &[]), (3, &[]), (7, &[]), (7, &[5, 6])] {
            let mut rt = with_side_chats(count, busy);
            for fold in ["latest", "all", "folded"] {
                rt.update(|s, _| match fold {
                    "all" => s.toggle_parent_side_chats_expanded(PARENT),
                    "folded" => s.toggle_parent_side_chats_collapsed(PARENT),
                    _ => {}
                });
                settle(&mut rt);
                let rows = heights(&rt);
                assert!(rows.len() > 3, "{rows:?}");
                for (key, taken, real) in rows {
                    assert!(
                        (taken - real).abs() <= 2.0,
                        "{key} with {count} side chats ({fold}): taken for {taken}, is {real}"
                    );
                }
            }
        }
    }
}

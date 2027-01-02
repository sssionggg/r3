#![forbid(unsafe_code)]

//! Native OS pop-up and context menus (`NSMenu` on macOS, `TrackPopupMenuEx` on Windows,
//! with automatic `rune_kit::Menu::from_popup_menu` fallback on Linux/Web via `App::on_popup_menu`).

use std::collections::{HashMap, HashSet};

use rune::{PopupAnchor, PopupItem, PopupMenu, Shortcut, Tx};

use crate::app::{
    ActiveModal, AppState, DeleteTarget, GitAction, PanelOption, Reach, RemoteOpenState,
    SnoozeTarget, ThreadCardMenu,
};
use crate::protocol::{ModelSelection, ReviewVerdict, editor_display_label};
use crate::ui::pr_detail_view::PrGate;
use crate::storage::PrSortOrder;

const SNOOZE_PRESETS: [(&str, &str, &str); 4] = [
    ("1h", "For 1 hour", "clock"),
    ("3h", "For 3 hours", "clock"),
    ("tomorrow", "Until tomorrow 9 AM", "sunrise"),
    ("week", "Until next week", "calendar"),
];

pub(crate) fn shortcut_hint(spec: &str) -> Option<Shortcut> {
    spec.parse::<Shortcut>().ok()
}

fn with_hint(item: PopupItem, spec: Option<&str>) -> PopupItem {
    match spec.and_then(shortcut_hint) {
        Some(sc) => item.key_equivalent(sc),
        None => item,
    }
}

fn snooze_submenu(
    wake_label: Option<&str>,
    show_presets: bool,
    last_custom: Option<&str>,
) -> PopupMenu {
    let mut sub = PopupMenu::new();
    if show_presets {
        for (preset, label, sym) in SNOOZE_PRESETS {
            sub = sub.item(PopupItem::new(format!("snooze:{preset}"), label).symbol(sym));
        }
        sub = sub.separator();
        if let Some(last) = last_custom {
            sub = sub.item(
                PopupItem::new("snooze:again", format!("Again: {last}"))
                    .symbol("clock.arrow.circlepath"),
            );
        }
        sub = sub.item(PopupItem::new("snooze:custom", "Custom…").symbol("calendar.badge.clock"));
    }
    if let Some(wake) = wake_label {
        if show_presets {
            sub = sub.separator();
        }
        sub = sub.item(PopupItem::new("snooze:unsnooze", wake).symbol("bell"));
    }
    sub
}

/// Opens a native right-click context menu for a sidebar thread at `anchor` (cursor point).
pub fn open_thread_context_menu(
    s: &mut AppState,
    thread_id: String,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let Some(thread) = s
        .threads
        .iter()
        .chain(s.archived_threads.iter())
        .find(|t| t.id == thread_id)
        .cloned()
    else {
        return;
    };
    if thread.is_side_chat() {
        open_side_chat_context_menu(s, thread.id, anchor, tx);
        return;
    }

    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_snooze_menu_thread = None;
    s.sidebar_thread_menu = Some(thread.id.clone());
    s.dismiss_pr_hover_card();

    let can_operate = s.can("orchestration:operate");
    let is_active = s.selected_thread.as_deref() == Some(thread.id.as_str());
    let is_draft = s.draft_threads.contains(&thread.id);
    let is_pinned = thread.is_pinned();
    let is_settled = thread.is_settled();
    let is_snoozed = thread.is_snoozed();
    let is_archived = thread.is_archived();
    let is_busy = thread.is_busy();
    let is_grouped = thread.group.is_some();
    let current_group_id = thread.group.as_ref().map(|g| g.id.clone());
    let can_snooze = s.can_snooze_thread(&thread);
    let can_settle = s.can_settle_thread(&thread);
    let can_organize = s.can_organize_threads();
    let is_unread = s.is_thread_unread(&thread);
    let can_toggle_unread = s.can_toggle_thread_unread(&thread);

    let branch_text = thread
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_owned);
    let path_text = thread
        .worktree_path
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| {
            s.project_for(&thread.project_id)
                .map(|p| p.workspace_root.as_str())
                .filter(|p| !p.trim().is_empty())
        })
        .map(str::to_owned);

    let existing_groups = s.existing_thread_groups();
    let available_groups: Vec<crate::protocol::ThreadGroup> = existing_groups
        .into_iter()
        .filter(|grp| current_group_id.as_deref() != Some(grp.id.as_str()))
        .collect();

    let mut menu = PopupMenu::new();

    // 1. Status section: Pin, Snooze/Wake, Settle/Reopen, Mark unread
    let pin_item = with_hint(
        PopupItem::new("pin", if is_pinned { "Unpin" } else { "Pin" })
            .symbol(if is_pinned { "pin.slash" } else { "pin" })
            .enabled(can_operate),
        is_active.then_some("mod+shift+p"),
    );
    menu = menu.item(pin_item);

    if s.is_thread_orderable(&thread.id) {
        menu = menu
            .item(with_hint(
                PopupItem::new("move-up", "Move up")
                    .symbol("arrow.up")
                    .enabled(s.can_move_thread(&thread.id, true)),
                is_active.then_some("mod+alt+up"),
            ))
            .item(with_hint(
                PopupItem::new("move-down", "Move down")
                    .symbol("arrow.down")
                    .enabled(s.can_move_thread(&thread.id, false)),
                is_active.then_some("mod+alt+down"),
            ));
    }

    if is_snoozed {
        menu = menu.item(
            PopupItem::new("wake", "Wake")
                .symbol("bell")
                .enabled(can_organize),
        );
    } else {
        menu = menu.submenu_enabled(
            "Snooze",
            snooze_submenu(None, true, s.last_custom_snooze.as_deref()),
            can_snooze,
        );
    }

    let settle_item = with_hint(
        PopupItem::new("settle", if is_settled { "Reopen" } else { "Settle" })
            .symbol(if is_settled {
                "arrow.uturn.backward"
            } else {
                "checkmark.circle"
            })
            .enabled(can_settle),
        is_active.then_some("mod+shift+s"),
    );
    menu = menu.item(settle_item);

    if can_toggle_unread {
        let is_unread_shortcut_target = if s.is_master_page_active() {
            s.hub_unread_shortcut_matches_thread(&s.environment.environment_id, &thread.id)
        } else {
            s.unread_target_thread_id() == Some(thread.id.as_str())
        };
        menu = menu.item(with_hint(
            PopupItem::new("mark-unread", if is_unread { "Mark read" } else { "Mark unread" })
                .symbol(if is_unread { "envelope.open" } else { "envelope.badge" }),
            is_unread_shortcut_target.then_some("mod+shift+u"),
        ));
    }

    menu = menu.separator();

    // 2. Edit & Organize
    menu = menu.item(
        PopupItem::new("rename", "Rename…")
            .symbol("pencil")
            .enabled(can_operate),
    );

    if !is_draft && !is_archived {
        let is_regenerating_title = thread.is_regenerating_title();
        let can_fork = can_operate && !is_busy;
        menu = menu
            .item(
                PopupItem::new(
                    "regenerate-title",
                    if is_regenerating_title {
                        "Regenerating title…"
                    } else {
                        "Regenerate title"
                    },
                )
                .symbol("sparkles")
                .enabled(can_operate && !is_regenerating_title),
            )
            .item(
                PopupItem::new("fork", "Fork thread")
                    .symbol("arrow.triangle.branch")
                    .enabled(can_fork),
            )
            .item(
                PopupItem::new("side-chat", "Start side chat")
                    .symbol("bubble.left.and.bubble.right")
                    .enabled(can_operate),
            )
            .item(PopupItem::new("popout", "Pop out window").symbol("macwindow.badge.plus"));
    }

    let mut groups_by_id: HashMap<String, crate::protocol::ThreadGroup> = HashMap::new();
    if !is_archived {
        let mut grp_sub = PopupMenu::new();
        let mut seen = HashSet::new();
        for grp in &available_groups {
            if grp.id.is_empty() || !seen.insert(grp.id.clone()) {
                continue;
            }
            let item_id = format!("group:{}", grp.id);
            groups_by_id.insert(item_id.clone(), grp.clone());
            grp_sub = grp_sub.item(PopupItem::new(item_id, &grp.name).symbol("folder"));
        }
        if !groups_by_id.is_empty() {
            grp_sub = grp_sub.separator();
        }
        grp_sub = grp_sub.item(PopupItem::new("group:new", "New group…").symbol("plus"));
        let grp_title = if is_grouped {
            "Move to group"
        } else {
            "Add to group"
        };
        menu = menu.submenu_enabled(grp_title, grp_sub, can_operate);

        if is_grouped {
            menu = menu.item(
                PopupItem::new("ungroup", "Remove from group")
                    .symbol("folder.badge.minus")
                    .enabled(can_operate),
            );
        }

        if s.can_move_thread_workspace(&thread) {
            let mut move_sub = PopupMenu::new();
            for (pid, label) in s.move_thread_destinations(&thread) {
                match pid {
                    Some(pid) => {
                        move_sub = move_sub.item(
                            PopupItem::new(format!("move-project:{pid}"), label).symbol("folder"),
                        );
                    }
                    None => {
                        move_sub = move_sub.item(
                            PopupItem::new("move-project:scratch", label).symbol("tray"),
                        );
                    }
                }
            }
            move_sub = move_sub
                .separator()
                .item(PopupItem::new("move-project-note", "Files don't move").enabled(false));
            menu = menu.submenu_enabled("Move to project", move_sub, can_operate);
        }

        if s.can_handoff_thread(&thread) {
            menu = menu.item(
                PopupItem::new("handoff", "Move to another machine…")
                    .symbol("laptopcomputer.and.arrow.down")
                    .enabled(can_operate),
            );
        }
    }

    menu = menu.separator();

    // 3. Transfer & Copy
    if !is_draft && s.can("access:write") {
        menu = menu.item(PopupItem::new("share", "Share with guest…").symbol("person.badge.plus"));
    }
    menu = menu.item(PopupItem::new("copy-id", "Copy thread ID").symbol("doc.on.doc"));
    if branch_text.is_some() {
        menu = menu.item(PopupItem::new("copy-branch", "Copy branch").symbol("arrow.triangle.branch"));
    }
    if path_text.is_some() {
        menu = menu.item(PopupItem::new("copy-path", "Copy path").symbol("folder"));
    }

    menu = menu.separator();

    // 4. Remove
    if !is_draft {
        menu = menu.item(
            PopupItem::new("archive", if is_archived { "Unarchive" } else { "Archive" })
                .symbol("archivebox")
                .enabled(can_organize),
        );
    }
    menu = menu.item(
        PopupItem::new("delete", "Delete…")
            .symbol("trash")
            .destructive(true)
            .enabled(can_operate),
    );

    let tid = thread.id;
    let title = thread.title;
    let next_settled = !is_settled;
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.sidebar_thread_menu = None;
        let Some(id) = picked else {
            return;
        };
        match id {
            "pin" => s.toggle_pin_thread_by_id(&tid),
            "move-up" => {
                s.move_thread(&tid, true);
                s.apply_pending_layout_effects(tx);
            }
            "move-down" => {
                s.move_thread(&tid, false);
                s.apply_pending_layout_effects(tx);
            }
            "wake" => s.unsnooze_thread(&tid),
            "settle" => {
                let prev_selected = s.selected_thread.clone();
                s.set_thread_settled(&tid, next_settled);
                s.finish_park_action_in_window(prev_selected, next_settled, tx);
            }
            "mark-unread" => {
                if is_unread {
                    s.mark_thread_read(&tid);
                } else {
                    s.mark_thread_unread(&tid);
                }
            }
            "rename" => s.start_rename_thread(tid, title),
            "regenerate-title" => s.regenerate_thread_title(&tid),
            "fork" => {
                s.fork_thread_by_id(&tid);
                s.apply_pending_layout_effects(tx);
            }
            "side-chat" => {
                s.start_side_chat_for_thread(&tid);
                s.apply_pending_layout_effects(tx);
            }
            "popout" => s.pop_out_thread(&tid, tx),
            "group:new" => {
                s.open_new_group_dialog(tid);
                s.apply_pending_layout_effects(tx);
            }
            "ungroup" => {
                s.set_thread_group_by_id(&tid, None);
                s.blur_for_sidebar_action(tx);
            }
            "share" => s.ask_guest_share_for_thread(&tid),
            "handoff" => s.open_thread_handoff_dialog(&tid, None),
            "copy-id" => {
                tx.copy(tid);
                s.set_notice_banner("Copied thread ID");
            }
            "copy-branch" => {
                if let Some(br) = branch_text {
                    tx.copy(br);
                    s.set_notice_banner("Copied branch name");
                }
            }
            "copy-path" => {
                if let Some(pth) = path_text {
                    tx.copy(pth);
                    s.set_notice_banner("Copied workspace path");
                }
            }
            "archive" => {
                let prev_selected = s.selected_thread.clone();
                let archiving = s.thread_by_id(&tid).is_some_and(|t| !t.is_archived());
                s.toggle_archive_thread_by_id(&tid);
                s.finish_park_action_in_window(prev_selected, archiving, tx);
            }
            "delete" => s.ask_delete(DeleteTarget::Thread(tid), tx),
            "snooze:again" => {
                if let Some(spec) = s.last_custom_snooze.clone() {
                    s.snooze_for(&SnoozeTarget::Thread(tid), &spec);
                }
            }
            "snooze:custom" => {
                s.open_custom_snooze(SnoozeTarget::Thread(tid));
                s.apply_pending_layout_effects(tx);
            }
            other => {
                if let Some(preset) = other.strip_prefix("snooze:") {
                    s.snooze_thread_preset(&tid, preset);
                } else if other == "move-project:scratch" {
                    s.move_thread_workspace(&tid, None);
                    s.blur_for_sidebar_action(tx);
                } else if let Some(pid) = other.strip_prefix("move-project:") {
                    s.move_thread_workspace(&tid, Some(pid.to_owned()));
                    s.blur_for_sidebar_action(tx);
                } else if let Some(grp) = groups_by_id.get(other) {
                    s.set_thread_group_by_id(&tid, Some(grp.clone()));
                    s.blur_for_sidebar_action(tx);
                }
            }
        }
    });
}

/// Opens a native right-click context menu for a side chat row or right-panel side-chat tab.
pub fn open_side_chat_context_menu(
    s: &mut AppState,
    thread_id: String,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let Some(thread) = s
        .threads
        .iter()
        .chain(s.archived_threads.iter())
        .find(|t| t.id == thread_id)
        .cloned()
    else {
        return;
    };

    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_snooze_menu_thread = None;
    s.sidebar_thread_menu = Some(thread.id.clone());
    s.dismiss_pr_hover_card();

    let can_operate = s.can("orchestration:operate");
    let is_draft = s.draft_threads.contains(&thread.id);
    let is_archived = thread.is_archived();
    let is_unread = s.is_thread_unread(&thread);
    let can_toggle_unread = s.can_toggle_thread_unread(&thread);
    let is_shortcut_target = s.unread_target_thread_id() == Some(thread.id.as_str());
    let can_add_to_chat = can_operate && s.side_chat_has_user_message(&thread.id);

    let mut menu = PopupMenu::new();
    if can_toggle_unread {
        menu = menu
            .item(with_hint(
                PopupItem::new(
                    "mark-unread",
                    if is_unread {
                        "Mark read"
                    } else {
                        "Mark unread"
                    },
                )
                .symbol(if is_unread {
                    "envelope.open"
                } else {
                    "envelope.badge"
                }),
                is_shortcut_target.then_some("mod+shift+u"),
            ))
            .separator();
    }

    menu = menu.item(
        PopupItem::new("add-to-chat", "Add to chat")
            .symbol("arrow.turn.up.left")
            .enabled(can_add_to_chat),
    );
    if !is_draft && !is_archived {
        menu = menu.item(PopupItem::new("popout", "Pop out window").symbol("macwindow.badge.plus"));
    }
    menu = menu
        .item(PopupItem::new("copy-id", "Copy thread ID").symbol("doc.on.doc"))
        .separator()
        .item(
            PopupItem::new("delete", "Delete…")
                .symbol("trash")
                .destructive(true)
                .enabled(can_operate),
        );

    let tid = thread.id;
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.sidebar_thread_menu = None;
        let Some(id) = picked else {
            return;
        };
        match id {
            "mark-unread" => {
                if is_unread {
                    s.mark_thread_read(&tid);
                } else {
                    s.mark_thread_unread(&tid);
                }
            }
            "add-to-chat" => s.add_side_chat_to_main_composer(&tid),
            "popout" => s.pop_out_thread(&tid, tx),
            "copy-id" => {
                tx.copy(tid);
                s.set_notice_banner("Copied thread ID");
            }
            "delete" => s.ask_delete(DeleteTarget::SideChat(tid), tx),
            _ => {}
        }
    });
}

/// Opens a native menu for a sidebar thread group (from `⋯` button or header right-click).
pub fn open_group_menu(
    s: &mut AppState,
    group_id: String,
    anchor_key: String,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let members: Vec<&crate::protocol::ThreadShell> = s
        .threads
        .iter()
        .filter(|t| {
            t.is_listed()
                && !t.is_archived()
                && t.group.as_ref().is_some_and(|g| g.id == group_id)
        })
        .collect();
    if members.is_empty() {
        return;
    }

    let can_operate = s.can("orchestration:operate");
    let all_pinned = members.iter().all(|m| m.is_pinned());
    let all_settled = members.iter().all(|m| m.is_settled());
    let any_snoozed = members.iter().any(|m| m.is_snoozed());
    let any_can_snooze = members.iter().any(|m| s.can_snooze_thread(m));
    let snooze_enabled = can_operate && (any_can_snooze || any_snoozed);

    s.cancel_pending_group_toggle(tx);
    s.clear_active_tooltip();
    s.sidebar_snooze_menu_thread = None;
    s.sidebar_thread_menu = None;
    // Keep the `⋯` button visible and highlighted while the native NSMenu tracks.
    s.sidebar_group_menu = Some((group_id.clone(), anchor_key.clone()));

    let snooze_sub = snooze_submenu(
        any_snoozed.then_some("Wake group now"),
        any_can_snooze,
        s.last_custom_snooze.as_deref(),
    );
    let menu = PopupMenu::new()
        .item(
            PopupItem::new("new-thread", "New thread in group")
                .symbol("square.and.pencil")
                .enabled(can_operate),
        )
        .separator()
        .item(
            PopupItem::new("pin", if all_pinned { "Unpin group" } else { "Pin group" })
                .symbol(if all_pinned { "pin.slash" } else { "pin" })
                .enabled(can_operate),
        )
        .item(
            PopupItem::new(
                "settle",
                if all_settled {
                    "Reopen group"
                } else {
                    "Settle group"
                },
            )
            .symbol(if all_settled {
                "arrow.uturn.backward"
            } else {
                "checkmark.circle"
            })
            .enabled(can_operate),
        )
        .submenu_enabled("Snooze group", snooze_sub, snooze_enabled)
        .separator()
        .item(
            PopupItem::new("edit", "Edit group")
                .symbol("pencil")
                .enabled(can_operate),
        )
        .item(
            PopupItem::new("ungroup", "Ungroup threads")
                .symbol("rectangle.stack.badge.minus")
                .enabled(can_operate),
        );

    let header_edit = anchor_key
        .strip_prefix("group-more/")
        .unwrap_or(&group_id)
        .to_owned();
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.close_group_menu();
        let Some(id) = picked else {
            return;
        };
        match id {
            "new-thread" => {
                s.new_thread_in_group(&group_id);
                s.apply_pending_layout_effects(tx);
            }
            "pin" => s.toggle_pin_group(&group_id),
            "settle" => {
                let prev_selected = s.selected_thread.clone();
                let prev_undo = s.sidebar_group_undo_stack.last().map(|e| e.id);
                s.toggle_settle_group(&group_id);
                let settled = s.sidebar_group_undo_stack.last().map(|e| e.id) != prev_undo;
                s.finish_park_action_in_window(prev_selected, settled, tx);
            }
            "edit" => s.start_rename_group(&header_edit),
            "ungroup" => {
                s.ungroup_threads(&group_id);
                s.blur_for_sidebar_action(tx);
            }
            "snooze:again" => {
                if let Some(spec) = s.last_custom_snooze.clone() {
                    s.snooze_for(&SnoozeTarget::Group(group_id), &spec);
                }
            }
            "snooze:custom" => {
                s.open_custom_snooze(SnoozeTarget::Group(group_id));
                s.apply_pending_layout_effects(tx);
            }
            other => {
                if let Some(preset) = other.strip_prefix("snooze:") {
                    s.snooze_group_preset(&group_id, preset);
                }
            }
        }
    });
}

/// Opens a native snooze-preset menu anchored to a thread row's hover alarm button.
pub fn open_thread_snooze_menu(
    s: &mut AppState,
    thread_id: String,
    anchor_key: String,
    tx: &mut Tx,
) {
    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_thread_menu = None;
    s.sidebar_snooze_menu_thread = Some(thread_id.clone());

    let menu = snooze_submenu(None, true, s.last_custom_snooze.as_deref());
    tx.popup_menu(menu, anchor_key, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.sidebar_snooze_menu_thread = None;
        if picked == Some("snooze:again") {
            if let Some(spec) = s.last_custom_snooze.clone() {
                s.snooze_for(&SnoozeTarget::Thread(thread_id), &spec);
            }
        } else if picked == Some("snooze:custom") {
            s.open_custom_snooze(SnoozeTarget::Thread(thread_id));
            s.apply_pending_layout_effects(tx);
        } else if let Some(preset) = picked.and_then(|id| id.strip_prefix("snooze:")) {
            s.snooze_thread_preset(&thread_id, preset);
        }
    });
}

/// Opens a native snooze-preset menu anchored to a Hub row or Hub Slide-Over Sheet Snooze button.
/// Works across both the focused server and live pooled remote servers.
pub fn open_master_snooze_menu(
    s: &mut AppState,
    env_id: String,
    thread_id: String,
    anchor_key: String,
    from_sheet: bool,
    focus_composer_after: bool,
    tx: &mut Tx,
) {
    let env = crate::app::master_feed::norm_env_id(&env_id);
    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_thread_menu = None;
    s.sidebar_snooze_menu_thread = None;
    s.master_feed.context_menu_target = None;
    s.master_feed.snooze_menu_target = Some((env.clone(), thread_id.clone()));
    s.master_feed.bump();

    let menu = snooze_submenu(None, true, s.last_custom_snooze.as_deref());
    tx.popup_menu(menu, anchor_key, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.master_feed.snooze_menu_target = None;
        s.master_feed.bump();
        let target = SnoozeTarget::EnvThread {
            env_id: env.clone(),
            thread_id: thread_id.clone(),
            advance_sheet: from_sheet,
        };
        if picked == Some("snooze:again") {
            if let Some(spec) = s.last_custom_snooze.clone() {
                s.snooze_for(&target, &spec);
                if from_sheet {
                    if focus_composer_after {
                        s.focus_active_master_composer_in_window(tx);
                    } else {
                        s.blur_master_composers_in_window(tx);
                    }
                }
            }
        } else if picked == Some("snooze:custom") {
            s.open_custom_snooze(target);
            s.apply_pending_layout_effects(tx);
        } else if let Some(preset) = picked.and_then(|id| id.strip_prefix("snooze:")) {
            if from_sheet {
                s.snooze_preset_and_advance_master_sheet(
                    &env,
                    &thread_id,
                    preset,
                    focus_composer_after,
                );
                if focus_composer_after {
                    s.focus_active_master_composer_in_window(tx);
                } else {
                    s.blur_master_composers_in_window(tx);
                }
            } else {
                s.snooze_preset_from_master(&env, &thread_id, preset);
            }
        }
    });
}

/// Opens a native right-click context menu for a Hub feed thread row across either the focused
/// server or a pooled remote server.
pub fn open_master_thread_context_menu(
    s: &mut AppState,
    env_id: String,
    thread_id: String,
    entry_ids: Vec<String>,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let env = crate::app::master_feed::norm_env_id(&env_id);
    let Some(thread) = s.thread_in_env(&env, &thread_id).cloned() else {
        return;
    };
    let focused_env = crate::app::master_feed::norm_env_id(&s.environment.environment_id);
    let is_remote = focused_env != env;
    let is_draft = if is_remote {
        s.other_servers
            .get(&env)
            .is_some_and(|o| o.live.draft_threads.contains(&thread.id))
    } else {
        s.draft_threads.contains(&thread.id)
    };
    let is_archived = thread.is_archived();
    let is_settled = thread.is_settled();
    let is_snoozed = thread.is_snoozed();
    let is_pinned = thread.is_pinned();
    let can_operate = s.can_operate_in_env(&env);
    let can_organize = if is_remote {
        s.other_servers.get(&env).is_some_and(|o| o.can_organize())
    } else {
        s.can_organize_threads()
    };
    let can_settle = can_organize && !is_archived;
    let can_snooze = s.can_snooze_thread_in_env(&env, &thread);
    let is_unread = s.is_hub_thread_unread(&env, &thread);
    let can_toggle_unread = s.can_toggle_hub_thread_unread(&env, &thread);
    let is_unread_shortcut_target = s.hub_unread_shortcut_matches_thread(&env, &thread.id);
    let remote_live = !is_remote
        || s.other_servers
            .get(&env)
            .is_some_and(|o| o.reach == Reach::Live);
    let title = {
        let t = crate::protocol::single_line_title(&thread.title);
        if t.is_empty() { "Thread".to_owned() } else { t }
    };
    let open_label = if is_remote {
        format!("Open on {}", s.env_label_for(&env))
    } else {
        "Open full thread".to_owned()
    };

    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_thread_menu = None;
    s.sidebar_snooze_menu_thread = None;
    s.master_feed.snooze_menu_target = None;
    s.master_feed.context_menu_target = Some((env.clone(), thread.id.clone()));
    s.master_feed.bump();

    let mut menu = PopupMenu::new();
    let mut has_status_section = false;
    if can_toggle_unread {
        menu = menu.item(with_hint(
            PopupItem::new("mark-unread", if is_unread { "Mark read" } else { "Mark unread" })
                .symbol(if is_unread { "envelope.open" } else { "envelope.badge" }),
            is_unread_shortcut_target.then_some("mod+shift+u"),
        ));
        has_status_section = true;
    }
    if is_snoozed {
        menu = menu.item(
            PopupItem::new("wake", "Wake")
                .symbol("bell")
                .enabled(can_organize),
        );
        has_status_section = true;
    } else if !is_settled {
        menu = menu.submenu_enabled(
            "Snooze",
            snooze_submenu(None, true, s.last_custom_snooze.as_deref()),
            can_snooze,
        );
        has_status_section = true;
    }
    if !is_archived {
        menu = menu.item(with_hint(
            PopupItem::new("settle", if is_settled { "Reopen" } else { "Settle" })
                .symbol(if is_settled {
                    "arrow.uturn.backward"
                } else {
                    "checkmark.circle"
                })
                .enabled(can_settle),
            (!is_settled && is_unread_shortcut_target).then_some("mod+shift+s"),
        ));
        has_status_section = true;
    }
    if !entry_ids.is_empty() {
        menu = menu.item(PopupItem::new("hide", "Hide from Hub").symbol("eye.slash"));
        has_status_section = true;
    }
    if has_status_section {
        menu = menu.separator();
    }

    menu = menu
        .item(
            PopupItem::new("reply", "Reply")
                .symbol("arrowshape.turn.up.left")
                .enabled(can_operate),
        )
        .item(PopupItem::new("ask-hub", "Ask Hub").symbol("sparkles"))
        .item(
            PopupItem::new("open", open_label)
                .symbol("arrow.up.right.square")
                .enabled(remote_live),
        )
        .separator();

    if !is_remote {
        menu = menu.item(
            PopupItem::new("pin", if is_pinned { "Unpin" } else { "Pin" })
                .symbol(if is_pinned { "pin.slash" } else { "pin" })
                .enabled(can_operate),
        );
        if !is_draft && !is_archived {
            menu = menu.item(
                PopupItem::new("popout", "Pop out window").symbol("macwindow.badge.plus"),
            );
        }
    }
    menu = menu.item(PopupItem::new("copy-id", "Copy thread ID").symbol("doc.on.doc"));

    let tid = thread.id;
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.master_feed.context_menu_target = None;
        s.master_feed.bump();
        let Some(id) = picked else {
            return;
        };
        match id {
            "mark-unread" => {
                if is_unread {
                    let _ = s.mark_thread_read_in_env(&env, &tid);
                } else {
                    let _ = s.mark_thread_unread_in_env(&env, &tid);
                }
            }
            "wake" => s.unsnooze_from_master(&env, &tid),
            "snooze:again" => {
                if let Some(spec) = s.last_custom_snooze.clone() {
                    s.snooze_for(
                        &SnoozeTarget::EnvThread {
                            env_id: env.clone(),
                            thread_id: tid.clone(),
                            advance_sheet: false,
                        },
                        &spec,
                    );
                }
            }
            "snooze:custom" => {
                s.open_custom_snooze(SnoozeTarget::EnvThread {
                    env_id: env.clone(),
                    thread_id: tid.clone(),
                    advance_sheet: false,
                });
                s.apply_pending_layout_effects(tx);
            }
            other if other.starts_with("snooze:") => {
                if let Some(preset) = other.strip_prefix("snooze:") {
                    let _ = s.snooze_preset_from_master(&env, &tid, preset);
                }
            }
            "settle" => {
                if is_settled {
                    s.unsettle_from_master(&env, &tid);
                } else {
                    s.settle_with_folded_events(&env, &tid);
                    s.blur_for_sidebar_action(tx);
                }
            }
            "hide" => s.dismiss_master_entries(&entry_ids),
            "reply" => {
                s.enter_master_reply_mode(env.clone(), tid.clone());
                s.apply_pending_layout_effects(tx);
            }
            "ask-hub" => {
                s.ask_master_about_thread(&env, &tid, title.clone());
                s.apply_pending_layout_effects(tx);
            }
            "open" => s.open_thread_from_master(&env, &tid, tx),
            "pin" => s.toggle_pin_thread_by_id(&tid),
            "popout" => s.pop_out_thread(&tid, tx),
            "copy-id" => {
                tx.copy(tid);
                s.set_notice_banner("Copied thread ID");
            }
            _ => {}
        }
    });
}

/// Opens a native right-click context menu for a custom Hub event row (or folded event line).
pub fn open_master_custom_event_context_menu(
    s: &mut AppState,
    event_id: String,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let Some(ev) = s.custom_hub_event(&event_id).filter(|e| e.is_active()).cloned() else {
        return;
    };
    let is_receipt = ev.is_receipt();
    let is_unread = !ev.read;
    let can_reopen = ev.resolved && ev.level != crate::hub_events::CustomEventLevel::Receipt;
    let is_shortcut_target = s.hub_unread_shortcut_matches_custom_event(&ev.id);
    let live_thread = ev.thread_id.as_deref().and_then(|tid| {
        let env = ev
            .env_id
            .as_deref()
            .map(crate::app::master_feed::norm_env_id)
            .unwrap_or_else(|| s.home_master_env_id());
        s.thread_in_env(&env, tid).map(|_| (env, tid.to_owned()))
    });

    s.clear_active_tooltip();
    s.close_group_menu();
    s.sidebar_thread_menu = None;
    s.sidebar_snooze_menu_thread = None;
    s.master_feed.snooze_menu_target = None;
    s.master_feed.context_menu_target = Some((
        crate::app::CUSTOM_EVENT_ROW_ENV.to_owned(),
        ev.id.clone(),
    ));
    s.master_feed.bump();

    let mut menu = PopupMenu::new();
    if !is_receipt {
        menu = menu
            .item(with_hint(
                PopupItem::new("mark-unread", if is_unread { "Mark read" } else { "Mark unread" })
                    .symbol(if is_unread { "envelope.open" } else { "envelope.badge" }),
                is_shortcut_target.then_some("mod+shift+u"),
            ))
            .item(PopupItem::new("resolve", "Resolve").symbol("checkmark.circle"));
    } else if can_reopen {
        menu = menu.item(PopupItem::new("reopen", "Reopen").symbol("arrow.uturn.backward"));
    }
    menu = menu
        .item(PopupItem::new("dismiss", "Dismiss").symbol("eye.slash"))
        .separator()
        .item(PopupItem::new("inspect", "Inspect").symbol("doc.text"))
        .item(PopupItem::new("work", "Start a thread").symbol("plus.bubble"))
        .item(PopupItem::new("ask-hub", "Ask Hub").symbol("sparkles"));
    if let Some(url) = ev.url.as_deref() {
        let label = crate::ui::master_home::custom_link_action_label(url);
        menu = menu.item(PopupItem::new("open-url", label).symbol("arrow.up.right"));
    }
    if live_thread.is_some() {
        menu = menu.item(PopupItem::new("open-thread", "Open its thread").symbol("arrow.right.circle"));
    }

    let id = ev.id;
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.master_feed.context_menu_target = None;
        s.master_feed.bump();
        let Some(action) = picked else {
            return;
        };
        match action {
            "mark-unread" => {
                if is_unread {
                    s.mark_custom_hub_event_read(&id);
                    s.sync_dock_badge();
                    s.set_notice_banner("Marked event read");
                } else {
                    let _ = s.mark_custom_hub_event_unread(&id);
                }
            }
            "resolve" => s.resolve_custom_hub_event(&id),
            "reopen" => s.reopen_custom_hub_event(&id),
            "dismiss" => s.dismiss_custom_hub_event(&id),
            "inspect" => {
                s.master_peek_custom_event(&id);
                s.focus_active_master_composer_in_window(tx);
            }
            "work" => s.launch_work_from_custom_hub_event(&id, tx),
            "ask-hub" => s.ask_master_about_custom_hub_event(&id, tx),
            "open-url" => s.open_custom_hub_event_url(&id, tx),
            "open-thread" => {
                if let Some((env, tid)) = live_thread.clone() {
                    s.mark_custom_hub_event_read(&id);
                    s.master_peek_thread(env, tid);
                    s.focus_active_master_composer_in_window(tx);
                }
            }
            _ => {}
        }
    });
}

/// Opens a right-click menu for a thread of another server. The rest is for once that is open.
pub fn open_elsewhere_menu(
    s: &mut AppState,
    server_id: &str,
    thread_id: &str,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    let Some(server) = s.other_servers.get(server_id) else { return };
    let Some(thread) = server.thread(thread_id) else { return };
    let settled = thread.is_settled();
    let is_snoozed = thread.is_snoozed();
    let can_snooze = s.can_snooze_thread_in_env(server_id, thread);
    let is_unread = s.is_hub_thread_unread(server_id, thread);
    let can_toggle_unread = s.can_toggle_hub_thread_unread(server_id, thread);
    let is_unread_shortcut_target = s.hub_unread_shortcut_matches_thread(server_id, thread_id);
    let there = server.reach == Reach::Live;
    let mut menu = PopupMenu::new()
        .item(
            PopupItem::new("open", format!("Open on {}", server.label))
                .symbol("arrow.right.circle")
                .enabled(there),
        )
        .item(
            PopupItem::new("settle", if settled { "Reopen" } else { "Settle" })
                .symbol(if settled { "arrow.uturn.backward" } else { "checkmark.circle" })
                .enabled(server.can_organize()),
        );
    if can_toggle_unread {
        menu = menu.item(with_hint(
            PopupItem::new("mark-unread", if is_unread { "Mark read" } else { "Mark unread" })
                .symbol(if is_unread { "envelope.open" } else { "envelope.badge" }),
            is_unread_shortcut_target.then_some("mod+shift+u"),
        ));
    }
    if is_snoozed {
        menu = menu.item(
            PopupItem::new("wake", "Wake now")
                .symbol("bell")
                .enabled(server.can_organize()),
        );
    } else if !settled {
        menu = menu.submenu_enabled(
            "Snooze thread",
            snooze_submenu(None, true, s.last_custom_snooze.as_deref()),
            can_snooze,
        );
    }
    let menu = menu
        .separator()
        .item(PopupItem::new("copy-id", "Copy thread ID").symbol("doc.on.doc"))
        .separator()
        .item(
            PopupItem::new("hide", format!("Hide threads of {}", server.label)).symbol("eye.slash"),
        );
    s.clear_active_tooltip();
    s.sidebar_thread_menu = Some(thread_id.to_owned());
    let (server_id, thread_id) = (server_id.to_owned(), thread_id.to_owned());
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        s.sidebar_thread_menu = None;
        match picked {
            Some("open") => {
                s.open_thread_elsewhere(&server_id, &thread_id);
                s.apply_pending_layout_effects(tx);
            }
            Some("settle") => {
                s.settle_thread_elsewhere(&server_id, &thread_id, !settled);
                if !settled {
                    s.blur_for_sidebar_action(tx);
                }
            }
            Some("mark-unread") => {
                if is_unread {
                    let _ = s.mark_thread_read_in_env(&server_id, &thread_id);
                } else {
                    let _ = s.mark_thread_unread_in_env(&server_id, &thread_id);
                }
            }
            Some("wake") => {
                s.unsnooze_thread_elsewhere(&server_id, &thread_id);
            }
            Some("snooze:again") => {
                if let Some(spec) = s.last_custom_snooze.clone() {
                    s.snooze_for(
                        &SnoozeTarget::EnvThread {
                            env_id: server_id,
                            thread_id,
                            advance_sheet: false,
                        },
                        &spec,
                    );
                }
            }
            Some("snooze:custom") => {
                s.open_custom_snooze(SnoozeTarget::EnvThread {
                    env_id: server_id,
                    thread_id,
                    advance_sheet: false,
                });
                s.apply_pending_layout_effects(tx);
            }
            Some(other) if other.starts_with("snooze:") => {
                if let Some(preset) = other.strip_prefix("snooze:") {
                    let (until, label) = AppState::resolve_snooze_preset(preset);
                    s.snooze_thread_elsewhere(&server_id, &thread_id, until, label);
                }
            }
            Some("copy-id") => {
                tx.copy(thread_id);
                s.set_notice_banner("Copied thread ID");
            }
            Some("hide") => s.set_server_listed(&server_id, false),
            _ => {}
        }
    });
}

/// Opens a native project-scope filter menu under `project-scope-trigger`.
pub fn open_project_scope_menu(s: &mut AppState, tx: &mut Tx) {
    s.clear_active_tooltip();
    s.project_scope_menu_open = true;

    let mut active_in: HashMap<&str, usize> = HashMap::new();
    for thread in s.threads.iter().filter(|t| t.is_in_inbox()) {
        *active_in.entry(thread.project_id.as_str()).or_default() += 1;
    }
    let total_active: usize = active_in.values().sum();
    let all_selected = s.scoped_project_id.is_none();
    let all_title = if total_active > 0 {
        format!("All projects ({total_active})")
    } else {
        "All projects".to_owned()
    };

    let mut projects: Vec<(&crate::protocol::ProjectShell, usize)> = s
        .projects
        .iter()
        .filter(|p| p.archived_at.is_none() && !s.is_project_scratch(p))
        .map(|p| (p, active_in.get(p.id.as_str()).copied().unwrap_or(0)))
        .collect();
    projects.sort_by(|(a, a_cnt), (b, b_cnt)| {
        b.pinned_at
            .is_some()
            .cmp(&a.pinned_at.is_some())
            .then_with(|| b_cnt.cmp(a_cnt))
            .then_with(|| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            })
    });

    let mut menu = PopupMenu::new().item(
        PopupItem::new("all", all_title)
            .checked(all_selected)
            .symbol("tray.full"),
    );

    let mut seen = HashSet::new();
    let mut added_proj = false;
    for (proj, count) in projects {
        if proj.id.is_empty() || !seen.insert(proj.id.clone()) {
            continue;
        }
        if !added_proj {
            menu = menu.separator();
            added_proj = true;
        }
        let is_selected = s.scoped_project_id.as_deref() == Some(proj.id.as_str());
        let label = if count > 0 {
            format!("{} ({count})", proj.title)
        } else {
            proj.title.clone()
        };
        menu = menu.item(
            PopupItem::new(format!("project:{}", proj.id), label)
                .checked(is_selected)
                .symbol("folder"),
        );
    }

    let servers = s.server_choices();
    if !servers.is_empty() {
        menu = menu.separator();
        // The open one is always listed.
        if !s.environment.label.trim().is_empty() {
            let open = PopupItem::new("open-server", s.environment.label.trim()).checked(true);
            menu = menu.item(open.symbol("desktopcomputer").enabled(false));
        }
        for server in servers {
            let label = match server.reach.and_then(Reach::trouble) {
                Some(trouble) if server.listed => format!("{} — {trouble}", server.label),
                _ => server.label,
            };
            menu = menu.item(
                PopupItem::new(format!("server:{}", server.id), label)
                    .checked(server.listed)
                    .symbol("desktopcomputer"),
            );
        }
    }

    if s.can("orchestration:operate") {
        menu = menu
            .separator()
            .item(PopupItem::new("add-project", "Add project…").symbol("plus"));
    }

    tx.popup_menu(menu, "project-scope-trigger", |s: &mut AppState, picked, _| {
        s.project_scope_menu_open = false;
        let Some(id) = picked else {
            return;
        };
        match id {
            "all" => s.set_scoped_project(None),
            "add-project" => s.open_modal(ActiveModal::AddProject),
            other => {
                if let Some(pid) = other.strip_prefix("project:") {
                    s.set_scoped_project(Some(pid.to_owned()));
                } else if let Some(server) = other.strip_prefix("server:") {
                    s.set_server_listed(server, s.is_server_hidden(server));
                }
            }
        }
    });
}

fn panel_option_id(option: PanelOption) -> &'static str {
    match option {
        PanelOption::Diff => "diff",
        PanelOption::Files => "files",
        PanelOption::PullRequest => "pr",
        PanelOption::LinkedPullRequests => "linked-prs",
        PanelOption::SideChat => "side-chat",
        PanelOption::Terminal => "terminal",
        PanelOption::Browser => "browser",
        PanelOption::Details => "details",
    }
}

fn panel_option_symbol(option: PanelOption) -> &'static str {
    match option {
        PanelOption::Diff => "doc.text.magnifyingglass",
        PanelOption::Files => "folder",
        PanelOption::PullRequest => "arrow.triangle.pull",
        PanelOption::LinkedPullRequests => "link",
        PanelOption::SideChat => "bubble.left",
        PanelOption::Terminal => "terminal",
        PanelOption::Browser => "globe",
        PanelOption::Details => "sidebar.right",
    }
}

fn panel_option_shortcut(option: PanelOption) -> Option<&'static str> {
    match option {
        PanelOption::Diff => Some("mod+d"),
        PanelOption::Files => Some("mod+p"),
        PanelOption::Terminal => Some("mod+j"),
        PanelOption::Browser => Some("mod+shift+j"),
        PanelOption::Details => Some("mod+shift+b"),
        PanelOption::PullRequest
        | PanelOption::LinkedPullRequests
        | PanelOption::SideChat => None,
    }
}

/// Opens the native Right Panel `+` tab-launcher menu under `rp-add-toggle`.
pub fn open_right_panel_add_menu(s: &mut AppState, tx: &mut Tx) {
    s.clear_active_tooltip();
    s.right_panel_add_menu_open = true;

    let mut menu = PopupMenu::new();
    for option in PanelOption::ALL {
        let enabled = s.can_open_panel_option(option);
        let item = with_hint(
            PopupItem::new(panel_option_id(option), option.label())
                .symbol(panel_option_symbol(option))
                .enabled(enabled),
            panel_option_shortcut(option),
        );
        menu = menu.item(item);
    }

    tx.popup_menu(menu, "rp-add-toggle", |s: &mut AppState, picked, tx: &mut Tx| {
        s.right_panel_add_menu_open = false;
        let Some(id) = picked else {
            return;
        };
        if let Some(option) = PanelOption::ALL
            .into_iter()
            .find(|opt| panel_option_id(*opt) == id)
        {
            s.open_panel_option(option);
            s.apply_pending_layout_effects(tx);
        }
    });
}

/// Opens the menu of the project's scripts under the button that runs the main one.
pub fn open_scripts_menu(s: &mut AppState, tx: &mut Tx) {
    s.clear_active_tooltip();
    let main = s.main_script().map(|script| script.id.clone());
    let mut menu = PopupMenu::new();
    for script in s.project_scripts() {
        let name = if script.run_on_worktree_create {
            format!("{} (sets up worktrees)", script.name)
        } else {
            script.name.clone()
        };
        menu = menu.item(
            PopupItem::new(format!("script:{}", script.id), name)
                .symbol(script_symbol(&script.icon))
                .checked(main.as_deref() == Some(script.id.as_str())),
        );
    }
    tx.popup_menu(menu, "toolbar-scripts-menu", |s: &mut AppState, picked, tx: &mut Tx| {
        if let Some(id) = picked.and_then(|id| id.strip_prefix("script:")) {
            s.run_script(id);
            s.apply_pending_layout_effects(tx);
        }
    });
}

fn script_symbol(icon: &str) -> &'static str {
    match icon {
        "test" => "testtube.2",
        "lint" => "checklist",
        "configure" => "wrench.and.screwdriver",
        "build" => "hammer",
        "debug" => "ladybug",
        _ => "play",
    }
}

/// The projects of an environment that a new thread can start in, the `current` one first and then
/// the pinned ones, and "No project" if the environment has a folder for those threads.
fn project_menu(s: &AppState, env_id: &str, current: Option<&str>, can_add: bool) -> PopupMenu {
    let all_projects = s.projects_in_env(env_id);
    let mut projects: Vec<&crate::protocol::ProjectShell> = all_projects
        .iter()
        .filter(|p| !p.id.is_empty() && p.archived_at.is_none())
        .filter(|p| !s.is_project_scratch_in_env(env_id, p))
        .collect();
    let is_current = |p: &crate::protocol::ProjectShell| current == Some(p.id.as_str());
    projects.sort_by_cached_key(|p| {
        (!is_current(p), p.pinned_at.is_none(), p.title.to_ascii_lowercase())
    });

    let mut menu = PopupMenu::new();
    let mut seen = HashSet::new();
    for proj in projects {
        if seen.insert(proj.id.as_str()) {
            menu = menu.item(
                PopupItem::new(format!("project:{}", proj.id), &proj.title)
                    .checked(is_current(proj))
                    .symbol("folder"),
            );
        }
    }
    let has_scratch = s.scratch_workspace_root_in_env(env_id).is_some();
    if has_scratch {
        if !seen.is_empty() {
            menu = menu.separator();
        }
        menu = menu.item(
            PopupItem::new("no-project", "No project")
                .checked(current.is_none())
                .symbol("tray"),
        );
    }
    if can_add {
        if has_scratch || !seen.is_empty() {
            menu = menu.separator();
        }
        menu = menu.item(PopupItem::new("add-project", "Add project…").symbol("plus"));
    }
    menu
}

/// Opens the native project picker menu on the new-thread draft hero canvas.
pub fn open_draft_project_menu(s: &mut AppState, anchor_key: &'static str, tx: &mut Tx) {
    let Some(thr) = s.active_thread().cloned() else {
        return;
    };
    s.clear_active_tooltip();
    s.draft_hero_project_menu_open = true;
    s.draft_hero_base.open = false;

    let current = (!s.is_draft_thread_no_project(&thr.id)).then_some(thr.project_id.as_str());
    let menu = project_menu(s, &s.environment.environment_id, current, true);
    tx.popup_menu(menu, anchor_key, |s: &mut AppState, picked, tx: &mut Tx| {
        s.draft_hero_project_menu_open = false;
        let Some(id) = picked else {
            return;
        };
        match id {
            "no-project" => {
                s.set_draft_thread_project(None);
                s.apply_pending_layout_effects(tx);
            }
            "add-project" => {
                let draft_id = s.selected_thread.clone();
                s.open_add_project_modal(draft_id);
            }
            other => {
                if let Some(pid) = other.strip_prefix("project:") {
                    s.set_draft_thread_project(Some(pid.to_owned()));
                    s.apply_pending_layout_effects(tx);
                }
            }
        }
    });
}

/// Opens the native project picker menu on Hub's `+ New work` popup (mirroring
/// `open_draft_project_menu`, targeting the popup's selected environment).
pub fn open_master_new_work_project_menu(s: &mut AppState, anchor_key: &'static str, tx: &mut Tx) {
    s.clear_active_tooltip();
    s.master_feed.new_work.project_menu_open = true;
    s.master_feed.new_work.base.open = false;
    s.master_feed.new_work.env_menu_open = false;
    if s.is_master_new_work_model_picker_open() {
        s.side_chat_model_picker_thread = None;
        s.model_picker_search.focused = false;
        s.model_picker_permissions_open = false;
    }

    let target_env = s.master_new_work_env_id();
    let is_focused_env =
        crate::app::master_feed::norm_env_id(&s.environment.environment_id) == target_env;
    let current = (!s.master_new_work_is_no_project())
        .then(|| s.master_new_work_project().map(|p| p.id).unwrap_or_default());
    let menu = project_menu(s, &target_env, current.as_deref(), is_focused_env);
    tx.popup_menu(menu, anchor_key, |s: &mut AppState, picked, tx: &mut Tx| {
        s.master_feed.new_work.project_menu_open = false;
        let Some(id) = picked else {
            return;
        };
        match id {
            "no-project" => {
                s.set_master_new_work_project(None);
                s.apply_pending_layout_effects(tx);
            }
            "add-project" => {
                s.open_add_project_modal(Some(
                    crate::app::MASTER_NEW_WORK_MODEL_TARGET.to_owned(),
                ));
            }
            other => {
                if let Some(pid) = other.strip_prefix("project:") {
                    s.set_master_new_work_project(Some(pid.to_owned()));
                    s.apply_pending_layout_effects(tx);
                }
            }
        }
    });
}

/// Opens a native dropdown menu for one of the Thread & Git workspace card rows
/// (`Editor`, `Actions`, `Branch`, or `Git`).
pub fn open_workspace_card_menu(s: &mut AppState, which: ThreadCardMenu, tx: &mut Tx) {
    let Some(thr) = s.active_thread().cloned() else {
        return;
    };
    s.clear_active_tooltip();
    s.thread_card_menu = Some(which);

    let can_operate = s.can("orchestration:operate");
    let can_change_repo = s.can_change_repo();

    match which {
        ThreadCardMenu::Editor => {
            let remote_state = s.remote_open_state();
            let primary_editor = s.primary_editor_id();
            let editors = s.effective_editors();
            let has_cwd = s.active_workspace_cwd().is_some();
            let can_terminal = s.can_open_terminal();

            let mut menu = PopupMenu::new();
            match &remote_state {
                RemoteOpenState::LocalExec => {
                    for ed in editors {
                        let sym = if ed == "file-manager" {
                            "folder"
                        } else {
                            "chevron.left.forwardslash.chevron.right"
                        };
                        menu = menu.item(
                            PopupItem::new(format!("editor:{ed}"), editor_display_label(&ed))
                                .checked(primary_editor.as_deref() == Some(ed.as_str()))
                                .symbol(sym),
                        );
                    }
                    menu = menu.separator().item(
                        PopupItem::new("copy-path", "Copy workspace path")
                            .symbol("doc.on.doc")
                            .enabled(has_cwd),
                    );
                }
                RemoteOpenState::RemoteLinks(host) => {
                    if editors.is_empty() {
                        menu = menu.item(
                            PopupItem::new("no-editors", "No local SSH-capable editors found")
                                .enabled(false),
                        );
                    } else {
                        for ed in editors {
                            menu = menu.item(
                                PopupItem::new(format!("editor:{ed}"), editor_display_label(&ed))
                                    .checked(primary_editor.as_deref() == Some(ed.as_str()))
                                    .symbol("chevron.left.forwardslash.chevron.right"),
                            );
                        }
                        menu = menu.item(
                            PopupItem::new(
                                "ssh-hint",
                                format!("Opens over SSH ({})", host.display_destination()),
                            )
                            .symbol("network")
                            .enabled(false),
                        );
                    }
                    menu = menu
                        .separator()
                        .item(
                            PopupItem::new("copy-path", "Copy workspace path")
                                .symbol("doc.on.doc")
                                .enabled(has_cwd),
                        )
                        .item(
                            PopupItem::new("copy-ssh", "Copy SSH command")
                                .symbol("terminal")
                                .enabled(has_cwd),
                        )
                        .item(
                            PopupItem::new("open-terminal", "Open remote terminal")
                                .symbol("terminal")
                                .enabled(can_terminal),
                        );
                }
                RemoteOpenState::RemoteUnavailable => {
                    let env_label = s.active_environment_display_label();
                    menu = menu
                        .item(
                            PopupItem::new("no-ssh", format!("No SSH route to {env_label}"))
                                .symbol("network.slash")
                                .enabled(false),
                        )
                        .separator()
                        .item(
                            PopupItem::new("copy-path", "Copy workspace path")
                                .symbol("doc.on.doc")
                                .enabled(has_cwd),
                        )
                        .item(
                            PopupItem::new("open-terminal", "Open remote terminal")
                                .symbol("terminal")
                                .enabled(can_terminal),
                        );
                }
            }
            tx.popup_menu(
                menu,
                "card-editor-menu-toggle",
                |s: &mut AppState, picked, tx: &mut Tx| {
                    s.thread_card_menu = None;
                    let Some(id) = picked else {
                        return;
                    };
                    match id {
                        "copy-path" => s.copy_active_workspace_path(tx),
                        "copy-ssh" => s.copy_active_ssh_command(tx),
                        "open-terminal" => {
                            s.open_right_panel_terminal();
                            s.apply_pending_layout_effects(tx);
                        }
                        other => {
                            if let Some(ed) = other.strip_prefix("editor:") {
                                s.open_in_editor(Some(ed.to_owned()));
                            }
                        }
                    }
                },
            );
        }
        ThreadCardMenu::Actions => {
            let settled = thr.is_settled();
            let snoozed = thr.is_snoozed();
            let pinned = thr.is_pinned();
            let archived = thr.is_archived();
            let can_settle = s.can_settle_thread(&thr);
            let can_snooze = s.can_snooze_thread(&thr);
            let is_unread = s.is_thread_unread(&thr);
            let can_toggle_unread = s.can_toggle_thread_unread(&thr);
            let tid_rename = thr.id.clone();
            let title_rename = thr.title.clone();

            let mut menu = PopupMenu::new();
            if can_operate {
                if can_settle {
                    menu = menu.item(with_hint(
                        PopupItem::new(
                            "settle",
                            if settled { "Reopen thread" } else { "Settle thread" },
                        )
                        .symbol(if settled {
                            "arrow.uturn.backward"
                        } else {
                            "checkmark.circle"
                        }),
                        Some("mod+shift+s"),
                    ));
                }
                if snoozed {
                    menu = menu.item(PopupItem::new("wake", "Wake thread").symbol("bell"));
                } else if can_snooze {
                    menu = menu.submenu(
                        "Snooze thread",
                        snooze_submenu(None, true, s.last_custom_snooze.as_deref()),
                    );
                }
                menu = menu.item(with_hint(
                    PopupItem::new("pin", if pinned { "Unpin thread" } else { "Pin thread" })
                        .symbol(if pinned { "pin.slash" } else { "pin" }),
                    Some("mod+shift+p"),
                ));
                if can_toggle_unread {
                    menu = menu.item(with_hint(
                        PopupItem::new(
                            "mark-unread",
                            if is_unread { "Mark thread read" } else { "Mark thread unread" },
                        )
                        .symbol(if is_unread { "envelope.open" } else { "envelope.badge" }),
                        Some("mod+shift+u"),
                    ));
                }
                menu = menu
                    .separator()
                    .item(PopupItem::new("rename", "Rename thread…").symbol("pencil"));
                if !archived {
                    let is_regenerating_title = thr.is_regenerating_title();
                    menu = menu.item(
                        PopupItem::new(
                            "regenerate-title",
                            if is_regenerating_title {
                                "Regenerating title…"
                            } else {
                                "Regenerate title"
                            },
                        )
                        .symbol("sparkles")
                        .enabled(!is_regenerating_title),
                    );
                }
                menu = menu
                    .item(
                        PopupItem::new("fork", "Fork thread")
                            .symbol("arrow.triangle.branch")
                            .enabled(!thr.is_busy()),
                    )
                    .separator()
                    .item(
                        PopupItem::new(
                            "archive",
                            if archived {
                                "Unarchive thread"
                            } else {
                                "Archive thread"
                            },
                        )
                        .symbol("archivebox"),
                    );
            } else {
                menu = menu.item(PopupItem::new("readonly", "Read-only access").enabled(false));
            }

            tx.popup_menu(
                menu,
                "card-actions-toggle",
                move |s: &mut AppState, picked, tx: &mut Tx| {
                    s.thread_card_menu = None;
                    let Some(id) = picked else {
                        return;
                    };
                    match id {
                        "settle" => {
                            let prev_selected = s.selected_thread.clone();
                            let settling = s.active_thread().is_some_and(|t| !t.is_settled());
                            s.toggle_settle_active_thread();
                            s.finish_park_action_in_window(prev_selected, settling, tx);
                        }
                        "wake" => s.toggle_snooze_active_thread(),
                        "pin" => s.toggle_pin_active_thread(),
                        "mark-unread" => {
                            if is_unread {
                                s.mark_thread_read(&thr.id);
                            } else {
                                s.mark_thread_unread(&thr.id);
                            }
                        }
                        "rename" => s.start_rename_thread(tid_rename, title_rename),
                        "regenerate-title" => s.regenerate_thread_title(&thr.id),
                        "fork" => {
                            s.fork_active_thread();
                            s.apply_pending_layout_effects(tx);
                        }
                        "archive" => {
                            let prev_selected = s.selected_thread.clone();
                            let archiving = s.active_thread().is_some_and(|t| !t.is_archived());
                            s.toggle_archive_active_thread();
                            s.finish_park_action_in_window(prev_selected, archiving, tx);
                        }
                        "snooze:again" => {
                            if let Some(spec) = s.last_custom_snooze.clone() {
                                s.snooze_for(&SnoozeTarget::Thread(thr.id), &spec);
                            }
                        }
                        "snooze:custom" => {
                            s.open_custom_snooze(SnoozeTarget::Thread(thr.id));
                            s.apply_pending_layout_effects(tx);
                        }
                        other => {
                            if let Some(preset) = other.strip_prefix("snooze:") {
                                s.snooze_thread_preset(&thr.id, preset);
                            }
                        }
                    }
                },
            );
        }
        ThreadCardMenu::Branch => {
            let mut menu = PopupMenu::new();
            if s.is_active_thread_preparing_worktree() {
                menu = menu.item(PopupItem::new("empty", "Setting up worktree…").enabled(false));
            } else {
                s.refresh_vcs();
                if s.vcs_refs.is_empty() {
                    menu = menu.item(PopupItem::new("empty", "No branches loaded").enabled(false));
                } else {
                    let mut seen = HashSet::new();
                    for r in s.vcs_refs.iter().take(40) {
                        if r.name.is_empty() || !seen.insert(r.name.clone()) {
                            continue;
                        }
                        menu = menu.item(
                            PopupItem::new(format!("branch:{}", r.name), &r.name)
                                .checked(r.current)
                                .enabled(can_change_repo && !r.current)
                                .symbol("arrow.triangle.branch"),
                        );
                    }
                }
            }
            tx.popup_menu(
                menu,
                "card-branch-toggle",
                |s: &mut AppState, picked, _| {
                    s.thread_card_menu = None;
                    if let Some(branch) = picked.and_then(|id| id.strip_prefix("branch:")) {
                        s.switch_vcs_branch(branch.to_owned());
                    }
                },
            );
        }
        ThreadCardMenu::Git => {
            let mut menu = PopupMenu::new();
            if can_change_repo {
                menu = menu
                    .item(PopupItem::new("commit", "Commit…").symbol("checkmark.circle"))
                    .item(PopupItem::new("commit_push", "Commit & push…").symbol("arrow.up.circle"))
                    .item(
                        PopupItem::new("commit_push_pr", "Commit, push & create PR…")
                            .symbol("arrow.triangle.pull"),
                    )
                    .separator()
                    .item(PopupItem::new("pull", "Pull latest").symbol("arrow.down.circle"));
            } else {
                let reason = match &s.vcs_status {
                    _ if s.is_active_thread_preparing_worktree() => "Setting up worktree…",
                    _ if !s.can("source-control:write") => "Source control is read-only",
                    _ if s.vcs_action_in_flight().is_some() => "A Git action is running…",
                    Some(_) => "Not a Git repository",
                    None if s.vcs_error.is_some() => "Git status is unavailable",
                    None => "Loading Git status…",
                };
                menu = menu.item(PopupItem::new("disabled", reason).enabled(false));
            }
            tx.popup_menu(menu, "card-git-toggle", |s: &mut AppState, picked, tx| {
                s.thread_card_menu = None;
                let Some(action) = picked else {
                    return;
                };
                if action == "pull" {
                    s.pull_vcs();
                } else if let Some(action) = GitAction::from_wire(action) {
                    s.ask_commit(action);
                    s.apply_pending_layout_effects(tx);
                }
            });
        }
    }
}

/// Opens the native project picker menu for the Automations "New task" form.
pub fn open_new_task_project_menu(s: &mut AppState, tx: &mut Tx) {
    if s.new_task.saving {
        return;
    }
    s.clear_active_tooltip();
    s.new_task.project_menu_open = true;
    s.new_task.model_menu_open = false;
    let current = s.new_task_project().map(|p| p.id.clone());
    let projects: Vec<(String, String)> = s
        .new_task_projects()
        .map(|p| (p.id.clone(), p.title.clone()))
        .collect();
    let mut menu = PopupMenu::new();
    if projects.is_empty() {
        menu = menu.item(PopupItem::new("empty", "Add a project first").enabled(false));
    } else {
        let mut seen = HashSet::new();
        for (id, title) in projects {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let selected = current.as_deref() == Some(id.as_str());
            menu = menu.item(
                PopupItem::new(format!("proj:{id}"), title)
                    .checked(selected)
                    .symbol("folder"),
            );
        }
    }
    tx.popup_menu(
        menu,
        "sched-new-project-trigger",
        |s: &mut AppState, picked, _| {
            s.new_task.project_menu_open = false;
            if let Some(pid) = picked.and_then(|id| id.strip_prefix("proj:")) {
                s.new_task.project_id = Some(pid.to_owned());
            }
        },
    );
}

/// Opens the native model picker menu for the Automations "New task" form.
pub fn open_new_task_model_menu(s: &mut AppState, tx: &mut Tx) {
    if s.new_task.saving || s.edited_task_bound_thread_id().is_some() {
        return;
    }
    s.clear_active_tooltip();
    s.new_task.project_menu_open = false;
    s.new_task.model_menu_open = true;
    let current = s
        .new_task_model()
        .map(|m| (m.provider_label().to_owned(), m.model));
    let models: Vec<(String, String, String, String)> = s
        .new_task_models()
        .map(|(p, m)| (p.instance_id.clone(), p.label().to_owned(), m.slug.clone(), m.name.clone()))
        .collect();

    let mut menu = PopupMenu::new();
    if models.is_empty() {
        menu = menu.item(PopupItem::new("empty", "No provider is ready").enabled(false));
    } else {
        let mut last_provider: Option<String> = None;
        let mut seen = HashSet::new();
        for (instance_id, provider_label, slug, name) in &models {
            let item_id = format!("model:{instance_id}/{slug}");
            if !seen.insert(item_id.clone()) {
                continue;
            }
            if last_provider.as_deref() != Some(instance_id.as_str()) {
                if last_provider.is_some() {
                    menu = menu.separator();
                }
                menu = menu.item(
                    PopupItem::new(format!("hdr:{instance_id}"), provider_label).enabled(false),
                );
                last_provider = Some(instance_id.clone());
            }
            let selected = current
                .as_ref()
                .is_some_and(|(p, m)| p == instance_id && m == slug);
            menu = menu.item(
                PopupItem::new(item_id, name)
                    .checked(selected)
                    .symbol("sparkles"),
            );
        }
    }

    tx.popup_menu(
        menu,
        "sched-new-model-trigger",
        |s: &mut AppState, picked, _| {
            s.new_task.model_menu_open = false;
            let Some(rest) = picked.and_then(|id| id.strip_prefix("model:")) else {
                return;
            };
            let Some((instance_id, slug)) = rest.split_once('/') else {
                return;
            };
            let picked = s
                .new_task_models()
                .find(|(p, m)| p.instance_id == instance_id && m.slug == slug)
                .map(|(p, m)| ModelSelection::new(&p.instance_id, &m.slug));
            if let Some(picked) = picked {
                s.pick_task_model(picked);
            }
        },
    );
}

/// Opens the native Pull Requests ordering menu under `pr-sort-btn`.
pub fn open_pr_sort_menu(s: &mut AppState, tx: &mut Tx) {
    s.clear_active_tooltip();
    s.pr_project_menu_open = false;
    s.pr_sort_menu_open = true;

    let current = s.pr_sort_order;
    let mut menu = PopupMenu::new().item(PopupItem::new("hdr", "Order pull requests").enabled(false));
    for order in PrSortOrder::ALL {
        let sym = match order {
            PrSortOrder::Status => "checklist",
            PrSortOrder::Project => "folder",
            PrSortOrder::Newest => "calendar",
            PrSortOrder::Updated => "clock",
        };
        menu = menu.item(
            PopupItem::new(order.key(), order.label())
                .checked(current == order)
                .symbol(sym),
        );
    }

    tx.popup_menu(menu, "pr-sort-btn", |s: &mut AppState, picked, _| {
        s.pr_sort_menu_open = false;
        let Some(id) = picked else {
            return;
        };
        if let Some(order) = PrSortOrder::ALL.into_iter().find(|o| o.key() == id) {
            s.set_pr_sort_order(order);
        }
    });
}

/// Lists what else can be done to the pull request in view, under the button `anchor`.
pub fn open_pr_more_menu(s: &mut AppState, anchor: &'static str, tx: &mut Tx) {
    s.clear_active_tooltip();
    let Some(view) = s.active_pr_view.as_ref() else {
        return;
    };
    let gate = PrGate::of(s, view);
    let mut menu = PopupMenu::new();
    if !gate.verdicts.is_empty() {
        let label = if gate.verdicts == [ReviewVerdict::Comment] {
            "Write a comment…"
        } else {
            "Write a review…"
        };
        menu = menu.item(PopupItem::new("review", label).symbol("text.bubble"));
    }
    if gate.can_close {
        menu = menu.item(
            PopupItem::new("close", "Close without merging…")
                .enabled(view.action_busy.is_none())
                .symbol("xmark.circle"),
        );
    }
    tx.popup_menu(menu, anchor, |s: &mut AppState, picked, tx: &mut Tx| {
        match picked {
            Some("review") => s.open_pr_review(None),
            Some("close") => s.ask_close_pr(),
            _ => return,
        }
        s.apply_pending_layout_effects(tx);
    });
}

/// Opens a native right-click context menu for an image (timeline tile, inline Markdown image,
/// file viewer image, composer thumbnail, or full-screen lightbox).
pub fn open_image_context_menu(
    s: &mut AppState,
    cache_key: String,
    title: String,
    in_lightbox: bool,
    anchor: impl Into<PopupAnchor>,
    tx: &mut Tx,
) {
    s.clear_active_tooltip();
    let is_zoomed = in_lightbox
        && s.image_lightbox
            .as_ref()
            .is_some_and(|lb| (lb.zoom - 1.0).abs() > 0.01);
    let can_retry_upload = !in_lightbox
        && s.can("orchestration:operate")
        && s.draft_attachment(&cache_key)
            .is_some_and(crate::app::ComposerAttachment::can_retry_upload);
    let mut menu = PopupMenu::new();
    if can_retry_upload {
        menu = menu
            .item(PopupItem::new("retry-upload", "Retry upload").symbol("arrow.clockwise"))
            .separator();
    }
    menu = menu.item(with_hint(
        PopupItem::new("copy-image", "Copy image").symbol("doc.on.doc"),
        in_lightbox.then_some("mod+c"),
    ));
    if !in_lightbox {
        menu = menu.item(
            PopupItem::new("open-lightbox", "Open full size")
                .symbol("arrow.up.left.and.arrow.down.right"),
        );
    } else if is_zoomed {
        menu = menu.separator().item(with_hint(
            PopupItem::new("reset-zoom", "Reset zoom").symbol("arrow.counterclockwise"),
            Some("0"),
        ));
    }
    tx.popup_menu(menu, anchor, move |s: &mut AppState, picked, tx: &mut Tx| {
        match picked {
            Some("retry-upload") => {
                s.retry_attachment_upload(&cache_key);
            }
            Some("copy-image") => {
                s.copy_image_to_clipboard(&cache_key, tx);
            }
            Some("open-lightbox") => {
                s.open_image_lightbox(&cache_key, &title);
            }
            Some("reset-zoom") => {
                s.reset_image_lightbox_zoom();
            }
            _ => {}
        }
    });
}

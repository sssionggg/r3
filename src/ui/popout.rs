#![forbid(unsafe_code)]

use rune::{Cursor, Cx, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{Badge, BadgeVariant, ButtonVariant, Divider};

use crate::app::AppState;
use crate::protocol::ThreadShell;
use crate::ui::theme::{
    AccentBadge as _, ICON_BRANCH, ICON_CHEVRON_DOWN, ICON_SPARK, TabStop as _, centered_status,
    loading_spinner, scroll_pane, small_button, status_dot,
};
use crate::ui::timeline;
use crate::ui::{custom, dialogs, master_home};

/// Dedicated window key for the detached Floating Master HUD window (works both before and after
/// the first Master message is sent).
pub const MASTER_POPOUT_KEY: &str = "popout:master";

pub fn is_master_popout_key(key: &str) -> bool {
    key == MASTER_POPOUT_KEY
}

pub fn popout_window_key(thread_id: &str) -> String {
    format!("popout:{thread_id}")
}

pub fn thread_id_from_window_key(key: &str) -> Option<&str> {
    if key == MASTER_POPOUT_KEY {
        return None;
    }
    key.strip_prefix("popout:").filter(|id| !id.is_empty())
}

/// Standalone secondary window view for the detached Floating Master HUD (`popout:master`).
fn master_popout_view(s: &AppState, cx: &mut Cx<AppState>, k: &rune_kit::Kit) -> El {
    let c = &k.c;
    let inset_left = cx.titlebar_inset().max(76.0);
    let master_id = s.master_thread_id().map(str::to_owned);
    let is_busy = s.is_master_busy();

    let title_badge = row()
        .size(20.0, 20.0)
        .radius(10.0)
        .center()
        .shrink_by(0.0)
        .fill(c.bg_accent.alpha(0.16))
        .child(if is_busy {
            loading_spinner(11.0, c.text_accent)
        } else {
            icon(&ICON_SPARK, 11.5).color(c.text_accent)
        });
    let title_el = if master_id.is_some() {
        row()
            .key("popout-master-switch")
            .role("button")
            .tab_stop(k)
            .label("Hub options")
            .h(26.0)
            .px(6.0)
            .gap(6.0)
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .no_window_drag()
            .on_press(|s: &mut AppState| s.toggle_master_switch_menu())
            .child(title_badge)
            .child(
                text("Hub")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .nowrap(),
            )
            .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.text_faint))
    } else {
        row()
            .key("popout-master-title")
            .h(26.0)
            .px(6.0)
            .gap(6.0)
            .center_y()
            .shrink_by(0.0)
            .child(title_badge)
            .child(
                text("Hub")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .nowrap(),
            )
    };

    let mut header = row()
        .key("popout-header/master")
        .w_full()
        .h(44.0)
        .pl(inset_left)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .fill(c.bg_deep)
        .window_drag()
        .child(title_el)
        .child(el().grow(1.0))
        .child(
            small_button("popout-master-dock", "Dock", ButtonVariant::Outline)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.dock_master_from_popout(tx);
                })
                .build(k)
                .no_window_drag(),
        );
    if master_id.is_some() {
        header = header.child(
            small_button("popout-focus-main/master", "Open in main", ButtonVariant::Ghost)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.open_master_in_main(tx);
                })
                .build(k)
                .no_window_drag(),
        );
    }

    let win_w = cx.window_size().0;
    let body = master_home::master_home_workspace(s, win_w, true, k);

    let shell = col()
        .key("popout-shell/master")
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .on_press(|s: &mut AppState| {
            s.master.switch_menu_open = false;
            s.master.mention_open = false;
            if s.detect_master_trigger().is_some() {
                s.dismiss_master_menu();
            }
            if s.is_master_model_picker_open() {
                s.side_chat_model_picker_thread = None;
                s.model_picker_search.focused = false;
                s.model_picker_permissions_open = false;
            }
        })
        .child(header)
        .child(Divider::horizontal().build(k).key("popout-header-div"))
        .child(body);
    let shell = s.custom.look.dress_part(shell, None, &[], k);

    let mut layer = Vec::new();
    let solid = crate::ui::custom::kit::solid(k);
    let (win_w, win_h) = cx.window_size();
    if let Some(ref tid) = master_id {
        dialogs::mount_approval(s, Some(tid.as_str()), &solid, &mut layer);
        dialogs::mount_confirm_rollback(s, Some(tid.as_str()), &solid, &mut layer);
    }
    master_home::mount_master_pr_picker_popover(s, true, k, &mut layer);
    crate::ui::master_new_work::mount_master_new_work_popup(
        s,
        (win_w, win_h),
        44.0,
        true,
        &solid,
        &mut layer,
    );
    crate::ui::master_new_work::mount_master_new_work_model_popover(
        s,
        (win_w, win_h),
        true,
        &solid,
        &mut layer,
    );
    crate::ui::master_new_work::mount_master_new_work_base_popover(s, true, &solid, &mut layer);
    crate::ui::master_new_work::mount_master_new_work_env_popover(s, true, &solid, &mut layer);
    if let Some(req) = &s.fallback_popup_menu {
        let _ = rune_kit::Menu::from_popup_menu(
            "native-popup-fallback",
            req,
            |s: &mut AppState, picked, tx: &mut Tx| {
                s.fallback_popup_menu = None;
                tx.resolve_popup_menu(picked);
            },
        )
        .build(k, &mut layer);
    }
    crate::ui::mount_floating_toasts(s, win_w, &solid, &mut layer);
    if s.quit_hold.hint_visible() {
        layer.push(crate::ui::quit_hint(s, &solid));
    }

    rune_kit::root(shell, layer).on_key(move |s: &mut AppState, ev, tx| {
        if ev.key == rune::Key::Escape {
            if let Some(tid) = s.master_thread_id().map(str::to_owned) {
                if s.pending_rollback
                    .as_ref()
                    .is_some_and(|p| p.in_popout && p.target.thread_id == tid)
                {
                    s.cancel_rollback();
                    return true;
                }
                if s.runtime_requests.popout_reviews.contains_key(&tid) {
                    s.close_approval_review(Some(&tid));
                    return true;
                }
            }
            if s.is_master_new_work_popup_visible(true) {
                if s.is_master_new_work_model_picker_open() {
                    s.close_model_picker(tx);
                    return true;
                }
                if s.master_feed.new_work.has_open_submenu() {
                    s.master_feed.new_work.close_submenus();
                    s.master_feed.new_work.input.focused = true;
                    tx.focus_when_shown(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
                    s.master_feed.bump();
                    return true;
                }
                if s.speech_listening && s.dictating_master_new_work() {
                    s.stop_dictation();
                    return true;
                }
                s.reset_master_composer_mode();
                s.restore_focus_after_master_new_work(tx);
                return true;
            }
            if s.is_master_model_picker_open() {
                s.close_model_picker(tx);
                return true;
            }
            if s.master.mention_open || s.master.switch_menu_open {
                s.master.mention_open = false;
                s.master.switch_menu_open = false;
                return true;
            }
            if s.detect_master_trigger().is_some() {
                s.dismiss_master_menu();
                return true;
            }
            if s.speech_listening && s.dictating_master() {
                s.stop_dictation();
                return true;
            }
            if s.pop_master_sheet() {
                s.focus_active_master_composer_in_window(tx);
                return true;
            }
        }
        false
    })
}

/// Standalone secondary window view for a popped-out thread (`SharedWindowSpec<AppState>`).
/// Shares `AppState` directly so streaming deltas, approvals, and replies stay live-synced with
/// the primary window.
pub fn popout_thread_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    s.observe_system_dark(cx.env().system_dark);
    let dark = s.is_dark_theme();
    let k = custom::begin_popout(s, dark);
    cx.zoom(s.custom.look.spec.layout.zoom.unwrap_or(1.0));
    let c = &k.c;

    if cx.window_key().is_some_and(is_master_popout_key) {
        return master_popout_view(s, cx, &k);
    }

    let Some(thread_id) = cx.window_key().and_then(thread_id_from_window_key) else {
        return col()
            .w_full()
            .h_full()
            .fill(c.bg_base)
            .center()
            .child(
                text("Thread window unavailable")
                    .font(k.ty.ui_medium)
                    .color(c.text_muted),
            );
    };

    let thread = s.all_threads_iter().find(|t| t.id == thread_id);
    let title = thread
        .map(|t| t.title.as_str())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or("Thread");
    let project_name = thread
        .and_then(|t| s.project_for(&t.project_id))
        .map(|p| p.title.as_str())
        .filter(|p| !p.trim().is_empty());
    let branch = thread
        .and_then(|t| t.branch.as_deref())
        .filter(|b| !b.is_empty());
    let is_busy = s.is_thread_effectively_busy(thread_id);
    let needs_attention = thread.is_some_and(ThreadShell::needs_attention);

    let dot_color = if needs_attention {
        c.warning.fg
    } else if is_busy {
        c.text_accent
    } else {
        c.success.fg
    };

    let inset_left = cx.titlebar_inset().max(76.0);
    let tid_main = thread_id.to_owned();

    let mut header = row()
        .key(format!("popout-header/{thread_id}"))
        .w_full()
        .h(42.0)
        .pl(inset_left)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .fill(c.bg_deep)
        .window_drag()
        .child(status_dot(dot_color));

    if let Some(proj) = project_name {
        header = header
            .child(
                text(proj.to_owned())
                    .max_w(180.0)
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .truncate(),
            )
            .child(text("/").font(k.ty.small).color(c.text_faint));
    }

    header = header.child(
        text(title.to_owned())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.ui_medium)
            .color(c.text_strong)
            .truncate(),
    );

    if let Some(br) = branch {
        header = header.child(
            row()
                .max_w(220.0)
                .min_w(48.0)
                .shrink()
                .px(6.0)
                .py(2.0)
                .gap(4.0)
                .radius(5.0)
                .center_y()
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_BRANCH, 11.0).color(c.text_muted))
                .child(
                    text(br.to_owned())
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small.mono())
                        .color(c.text_muted)
                        .truncate(),
                ),
        );
    }

    if is_busy {
        header = header.child(
            Badge::new("Working")
                .tinted(BadgeVariant::Accent, &k)
                .build(&k),
        );
    }

    let header = header.child(
        small_button(
            format!("popout-focus-main/{thread_id}"),
            "Show in main window",
            ButtonVariant::Ghost,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.focus_thread_in_main(&tid_main, tx);
        })
        .build(&k)
        .no_window_drag(),
    );

    let scroll_key = format!("popout-scroll/{thread_id}");
    let feed_w = (cx.window_size().0 - 40.0).max(200.0).floor();
    let items = s
        .timelines
        .get(thread_id)
        .map(crate::tracked::TrackedVec::as_slice)
        .unwrap_or(&[]);
    let mut feed = col().w_full().min_w(0.0).gap(10.0);
    if items.is_empty() {
        let loading = s.loading_threads.contains(thread_id);
        feed = feed.child(centered_status(
            loading.then(|| loading_spinner(14.0, c.text_muted)),
            if loading { "Loading conversation…" } else { "No messages yet" },
            None,
            None,
            &k,
        ));
    } else {
        feed = timeline::popout_turns(s, thread_id, items, &scroll_key, feed_w, &k);
    }

    let scroll_area = scroll_pane(
        format!("popout-area/{thread_id}"),
        scroll_key.clone(),
        col()
            .key(&scroll_key)
            .px(20.0)
            .py(16.0)
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .child(feed),
        &k,
    );
    let stage = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_area)
        .children(timeline::selection_quote_toolbar(s, thread_id, 0.0, 12.0, &k));

    let composer_bar = crate::ui::composer::popout_composer(s, thread_id, &scroll_key, &k);
    let shell = col()
        .key(format!("popout-shell/{thread_id}"))
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(header)
        .child(Divider::horizontal().build(&k).key("popout-header-div"))
        .child(stage)
        .child(Divider::horizontal().build(&k).key("popout-composer-div"))
        .child(composer_bar);
    let shell = s.custom.look.dress_part(shell, None, &[], &k);

    let mut layer = Vec::new();
    let solid = crate::ui::custom::kit::solid(&k);
    let win_w = cx.window_size().0;
    dialogs::mount_approval(s, Some(thread_id), &solid, &mut layer);
    dialogs::mount_confirm_rollback(s, Some(thread_id), &solid, &mut layer);
    crate::ui::mount_floating_toasts(s, win_w, &solid, &mut layer);
    if s.quit_hold.hint_visible() {
        layer.push(crate::ui::quit_hint(s, &solid));
    }
    let tid_esc = thread_id.to_owned();
    rune_kit::root(shell, layer).on_key(move |s: &mut AppState, ev, _| {
        if ev.key == rune::Key::Escape {
            if s.pending_rollback
                .as_ref()
                .is_some_and(|p| p.in_popout && p.target.thread_id == tid_esc)
            {
                s.cancel_rollback();
                return true;
            }
            if s.runtime_requests.popout_reviews.contains_key(&tid_esc) {
                s.close_approval_review(Some(&tid_esc));
                return true;
            }
        }
        false
    })
}

pub fn handle_popout_key(s: &mut AppState, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if tx.window_key().is_some_and(is_master_popout_key) {
        if let Some(tid) = s.master_thread_id().map(str::to_owned)
            && (s
                .pending_rollback
                .as_ref()
                .is_some_and(|p| p.in_popout && p.target.thread_id == tid)
                || s.runtime_requests.popout_reviews.contains_key(&tid))
        {
            return false;
        }
        if s.is_master_new_work_model_picker_open()
            && crate::ui::composer::handle_model_picker_shortcut(
                s,
                Some(crate::app::MASTER_NEW_WORK_MODEL_TARGET),
                ev,
                tx,
            )
        {
            return true;
        }
        let picker_target = s.master_model_picker_key().to_owned();
        if s.side_chat_model_picker_thread.as_deref() == Some(picker_target.as_str())
            && crate::ui::composer::handle_model_picker_shortcut(
                s,
                Some(picker_target.as_str()),
                ev,
                tx,
            )
        {
            return true;
        }
        if s.is_master_new_work_popup_visible(true) {
            if ev.key == rune::Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                if !tx.key_repeat() {
                    s.submit_master_new_work_popup(true, tx);
                }
                return true;
            }
            if ev.is_command('n') && !ev.mods.alt {
                if !tx.key_repeat() {
                    s.master_feed.new_work.input.focused = true;
                    tx.focus_when_shown(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_model_picker();
                    if s.is_master_new_work_model_picker_open() {
                        tx.focus("sc-model-picker-search", false);
                    } else {
                        tx.focus(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
                    }
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_interaction_mode();
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('x') {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_worktree();
                    tx.focus_when_shown(crate::app::MASTER_NEW_WORK_INPUT_KEY, false);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('g') {
                if !tx.key_repeat() && s.master_new_work_uses_worktree() {
                    s.toggle_master_new_work_base_menu(tx);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('d') {
                let env = s.master_new_work_env_id();
                if cfg!(target_os = "macos") && s.can_operate_in_env(&env) && !tx.key_repeat() {
                    s.toggle_master_new_work_speech_dictation();
                }
                return true;
            }
            return ev.is_command('w');
        }
        if ev.is_command('[') && !ev.mods.shift && !ev.mods.alt {
            s.navigate_back_in_window(tx);
            return true;
        }
        if ev.is_command(']') && !ev.mods.shift && !ev.mods.alt {
            s.navigate_forward_in_window(tx);
            return true;
        }
        if ev.is_command('n') && !ev.mods.alt {
            if !tx.key_repeat() {
                s.enter_master_new_work_mode_in(true);
                s.focus_active_master_composer_in_window(tx);
            }
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
            if !tx.key_repeat() {
                s.toggle_master_model_picker();
                if s.is_master_model_picker_open() {
                    tx.focus("sc-model-picker-search", false);
                }
            }
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
            if !tx.key_repeat() {
                s.toggle_master_interaction_mode();
            }
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && ev.is_command('d') {
            if cfg!(target_os = "macos")
                && s.can("orchestration:operate")
                && !tx.key_repeat()
            {
                s.toggle_master_speech_dictation();
            }
            return true;
        }
        if ev.is_command('u') && ev.mods.shift && !ev.mods.alt {
            if !tx.key_repeat()
                && let Some(tid) = s.master_thread_id().map(str::to_owned)
            {
                s.toggle_thread_unread(&tid);
            }
            return true;
        }
        return false;
    }
    let Some(tid) = tx.window_key().and_then(thread_id_from_window_key).map(str::to_owned) else {
        return false;
    };
    if s.pending_rollback
        .as_ref()
        .is_some_and(|p| p.in_popout && p.target.thread_id == tid)
        || s.runtime_requests.popout_reviews.contains_key(&tid)
    {
        return false;
    }
    if s.side_chat_model_picker_thread.as_deref() == Some(tid.as_str())
        && crate::ui::composer::handle_model_picker_shortcut(s, Some(tid.as_str()), ev, tx)
    {
        return true;
    }
    if ev.is_command('u') && ev.mods.shift && !ev.mods.alt {
        if !tx.key_repeat() {
            s.toggle_thread_unread(&tid);
        }
        return true;
    }
    false
}

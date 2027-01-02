#![forbid(unsafe_code)]

use rune::{Cx, El, ScrollSpec, Tx, col, icon, row, text};
use rune_kit::{Badge, BadgeVariant, ButtonVariant, Divider};

use crate::app::AppState;
use crate::protocol::ThreadShell;
use crate::ui::theme::{
    AccentBadge as _, ICON_BRANCH, centered_status, loading_spinner, scroll_pane, small_button,
    status_dot,
};
use crate::ui::timeline;
use crate::ui::{custom, dialogs};

pub fn popout_window_key(thread_id: &str) -> String {
    format!("popout:{thread_id}")
}

pub fn thread_id_from_window_key(key: &str) -> Option<&str> {
    key.strip_prefix("popout:").filter(|id| !id.is_empty())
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
        feed = feed.child(timeline::popout_turns(s, thread_id, items, &scroll_key, feed_w, &k));
    }
    if let Some(status_line) = timeline::render_thread_status_line(s, None, thread_id, &k) {
        feed = feed.child(status_line);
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
    crate::ui::mount_floating_toasts(
        s,
        win_w,
        crate::ui::ToastHost::ThreadPopout { thread_id },
        &solid,
        &mut layer,
    );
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

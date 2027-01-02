#![forbid(unsafe_code)]

//! End-of-timeline lifecycle status line (`Snoozed`, `Settled`, `Woke from snooze`),
//! matching Electron's `ThreadStatusLine` (`apps/web/src/components/chat/ThreadStatusLine.tsx`).

use rune::{Cursor, El, icon, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::app::master_feed::norm_env_id;
use crate::protocol::{
    format_relative_time_phrase_at, format_snooze_wake_label_at, is_indefinite_snooze,
    parse_iso8601_utc_ms, parse_iso8601_utc_secs,
};
use crate::ui::theme::{ICON_ALARM_CLOCK, ICON_CHECK_CIRCLE, TabStop as _};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ThreadStatusLineKind {
    Snoozed,
    Settled,
    WokeFromSnooze { woke_ms: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct ResolvedThreadStatusLine {
    pub(super) kind: ThreadStatusLineKind,
    pub(super) label: String,
    pub(super) action_label: &'static str,
    pub(super) action_enabled: bool,
    pub(super) remote_env_id: Option<String>,
    pub(super) thread_id: String,
}

/// Resolves the lifecycle status line for `thread_id` (on the focused server when `env_id` is
/// `None` or matches the focused environment, otherwise on a pooled remote server).
///
/// Priority matches Electron's `useThreadLifecycle.tsx`:
/// 1. Actively snoozed (`Snoozed, <remaining> left · Wake now` or `Snoozed · Wake now`)
/// 2. Settled (`Settled <relative time> · Un-settle` or `Settled · Un-settle`)
/// 3. Unseen wake from snooze (`Woke from snooze · Dismiss`)
/// 4. Active / unsettled (`None`)
pub(super) fn resolve_thread_status_line(
    s: &AppState,
    env_id: Option<&str>,
    thread_id: &str,
) -> Option<ResolvedThreadStatusLine> {
    let focused_env = norm_env_id(&s.environment.environment_id);
    let target_env = env_id.map(norm_env_id);
    let is_remote = target_env.as_deref().is_some_and(|e| e != focused_env);
    let thread = if let Some(ref env) = target_env {
        s.thread_in_env(env, thread_id)
    } else {
        s.thread_by_id(thread_id)
    }?;

    if thread.deleted_at.is_some()
        || thread.is_archived()
        || (!is_remote && s.draft_threads.contains(&thread.id))
    {
        return None;
    }

    let now_secs = s.clock_now_secs();
    let now_ms = now_secs.saturating_mul(1000);
    let now_minute_secs = now_secs.div_euclid(60).saturating_mul(60);
    let remote_env_id = target_env.as_ref().filter(|_| is_remote).cloned();

    if thread.is_snoozed_at(now_ms) {
        let label = match thread.snoozed_until.as_deref() {
            Some(until)
                if !is_indefinite_snooze(until)
                    && parse_iso8601_utc_secs(until).is_some_and(|wake| wake > now_minute_secs) =>
            {
                let remaining = format_snooze_wake_label_at(until, now_minute_secs);
                format!("Snoozed, {remaining} left")
            }
            _ => "Snoozed".to_owned(),
        };
        let action_enabled = if let Some(ref env) = remote_env_id {
            s.other_servers.get(env).is_some_and(|o| o.can_organize())
        } else {
            s.can_organize_threads()
        };
        return Some(ResolvedThreadStatusLine {
            kind: ThreadStatusLineKind::Snoozed,
            label,
            action_label: "Wake now",
            action_enabled,
            remote_env_id,
            thread_id: thread.id.clone(),
        });
    }

    if thread.is_settled() {
        let label = thread
            .settled_at
            .as_deref()
            .and_then(|iso| format_relative_time_phrase_at(iso, now_minute_secs))
            .map_or_else(|| "Settled".to_owned(), |when| format!("Settled {when}"));
        let action_enabled = if let Some(ref env) = remote_env_id {
            s.other_servers.get(env).is_some_and(|o| o.can_organize())
        } else {
            s.can_settle_thread(thread)
        };
        return Some(ResolvedThreadStatusLine {
            kind: ThreadStatusLineKind::Settled,
            label,
            action_label: "Un-settle",
            action_enabled,
            remote_env_id,
            thread_id: thread.id.clone(),
        });
    }

    let resolved_env = target_env.as_deref().unwrap_or(&focused_env);
    if let Some(woke_ms) = s.unseen_snooze_wake_ms_in_env_at(resolved_env, thread, now_ms) {
        let superseded_by_run = thread
            .latest_run_completed_at
            .as_deref()
            .and_then(parse_iso8601_utc_ms)
            .is_some_and(|done_ms| done_ms >= woke_ms);
        if !superseded_by_run {
            return Some(ResolvedThreadStatusLine {
                kind: ThreadStatusLineKind::WokeFromSnooze { woke_ms },
                label: "Woke from snooze".to_owned(),
                action_label: "Dismiss",
                action_enabled: true,
                remote_env_id,
                thread_id: thread.id.clone(),
            });
        }
    }

    None
}

pub(super) fn build_thread_status_line(resolved: &ResolvedThreadStatusLine, k: &Kit) -> El {
    let c = &k.c;
    let glyph = match resolved.kind {
        ThreadStatusLineKind::Snoozed | ThreadStatusLineKind::WokeFromSnooze { .. } => {
            &ICON_ALARM_CLOCK
        }
        ThreadStatusLineKind::Settled => &ICON_CHECK_CIRCLE,
    };

    let mut action_btn = row()
        .key("thread-status-action")
        .role("button")
        .label(resolved.action_label)
        .shrink_by(0.0)
        .ml(-4.0)
        .px(4.0)
        .py(2.0)
        .radius(4.0)
        .center_y()
        .child(
            text(resolved.action_label)
                .font(k.ty.small_medium)
                .color(if resolved.action_enabled {
                    c.text_base
                } else {
                    c.text_faint
                }),
        );

    if resolved.action_enabled {
        let kind = resolved.kind;
        let tid = resolved.thread_id.clone();
        let remote_env = resolved.remote_env_id.clone();
        action_btn = action_btn
            .tab_stop(k)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState| match (kind, remote_env.as_deref()) {
                (ThreadStatusLineKind::Snoozed, Some(env)) => {
                    s.unsnooze_thread_elsewhere(env, &tid);
                }
                (ThreadStatusLineKind::Snoozed, None) => {
                    s.unsnooze_thread(&tid);
                }
                (ThreadStatusLineKind::Settled, Some(env)) => {
                    s.settle_thread_elsewhere(env, &tid, false);
                }
                (ThreadStatusLineKind::Settled, None) => {
                    s.set_thread_settled(&tid, false);
                }
                (ThreadStatusLineKind::WokeFromSnooze { .. }, Some(env)) => {
                    s.mark_thread_visited_elsewhere(env, &tid);
                }
                (ThreadStatusLineKind::WokeFromSnooze { woke_ms }, None) => {
                    s.mark_thread_visited_through(&tid, Some(woke_ms));
                }
            });
    } else {
        action_btn = action_btn.disabled(true).cursor(Cursor::Default);
    }

    row()
        .key("thread-status-line")
        .w_full()
        .min_w(0.0)
        .px(2.0)
        .pb(4.0)
        .gap(6.0)
        .center_y()
        .no_scroll_anchor()
        .child(icon(glyph, 13.5).color(c.text_muted))
        .child(
            text(resolved.label.clone())
                .key("thread-status-label")
                .font(k.ty.small)
                .color(c.text_muted)
                .shrink()
                .min_w(0.0)
                .truncate(),
        )
        .child(text("·").font(k.ty.small).color(c.text_faint).shrink_by(0.0))
        .child(action_btn)
}

pub(crate) fn render_thread_status_line(
    s: &AppState,
    env_id: Option<&str>,
    thread_id: &str,
    k: &Kit,
) -> Option<El> {
    let resolved = resolve_thread_status_line(s, env_id, thread_id)?;
    Some(build_thread_status_line(&resolved, k))
}

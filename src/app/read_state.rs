#![forbid(unsafe_code)]

//! Which threads finished something the user hasn't seen.
//!
//! The server keeps up to when each thread was seen, so that reading one on any device counts on
//! all of them. For a server too old for that, r3 keeps it on disk for itself.

use super::{AppState, OtherServer, ThreadShell};
use crate::protocol::{ThreadChange, iso8601_utc_from_epoch_ms, parse_iso8601_utc_ms};

fn time_of(at: &Option<Box<str>>) -> Option<i64> {
    at.as_deref().and_then(parse_iso8601_utc_ms)
}

/// Whether the latest run was stopped or cancelled and therefore has no completion of its own.
fn is_stopped_or_cancelled(thread: &ThreadShell) -> bool {
    matches!(thread.effective_runtime_status(), "interrupted" | "cancelled")
}

/// When the thread last produced a result of its own that can be read or marked unread.
/// For a quiet scheduled check with no reply, falls back to `last_result_at` so an earlier
/// unread report isn't hidden.
pub(super) fn result_completed_ms(thread: &ThreadShell) -> Option<i64> {
    if is_stopped_or_cancelled(thread) {
        return None;
    }
    thread
        .latest_result_completed_at()
        .and_then(parse_iso8601_utc_ms)
}

/// Whether the latest run ended without a result of its own to mark unread from menus.
pub(super) fn has_nothing_to_show(thread: &ThreadShell) -> bool {
    thread.latest_run_quiet == Some(true) || is_stopped_or_cancelled(thread)
}

impl AppState {
    /// Whether the server keeps track of what was seen.
    pub fn server_tracks_visits(&self) -> bool {
        self.environment.capabilities.thread_visited_tracking == Some(true)
    }

    pub(super) fn seen_until(&self, thread: &ThreadShell) -> Option<i64> {
        if !self.server_tracks_visits() {
            let at = self.persisted.thread_last_visited_at.get(&thread.id)?;
            return parse_iso8601_utc_ms(at);
        }
        let on_server = time_of(&thread.last_visited_at);
        match self.queued_change(&thread.id, true).map(|q| &q.change) {
            Some(ThreadChange::Visit { at, .. }) => on_server.max(parse_iso8601_utc_ms(at)),
            Some(ThreadChange::MarkUnread) => {
                result_completed_ms(thread).map(|at| at - 1).or(on_server)
            }
            _ => on_server,
        }
    }

    /// `None` when the thread never finished anything, or was never opened.
    pub(super) fn finished_after_last_visit(&self, thread: &ThreadShell) -> Option<bool> {
        let finished = result_completed_ms(thread)?;
        let seen = self.seen_until(thread)?;
        Some(finished > seen)
    }

    /// The same for a thread of a server that isn't open.
    pub(super) fn finished_after_last_visit_elsewhere(
        &self,
        server: &OtherServer,
        thread: &ThreadShell,
    ) -> Option<bool> {
        let finished = result_completed_ms(thread)?;
        let seen = if server.tracks_visits() {
            time_of(&thread.last_visited_at)?
        } else {
            parse_iso8601_utc_ms(self.persisted.thread_last_visited_at.get(&thread.id)?)?
        };
        Some(finished > seen)
    }

    pub(super) fn completed_after_last_visit(&self, thread: &ThreadShell) -> bool {
        self.finished_after_last_visit(thread) == Some(true)
    }

    /// Whether the user has this thread in front of them right now.
    fn is_looking_at(&self, thread_id: &str) -> bool {
        self.focused_popout_windows.contains(thread_id)
            || (self.window_focused
                && ((self.on_threads_page()
                    && self.selected_thread.as_deref() == Some(thread_id))
                    || self.is_side_chat_actively_visible(thread_id)
                    || (self.is_master_surface_visible() && self.is_master_thread(thread_id))))
    }

    /// Epoch ms up to which the user has visited `thread` on either the focused server or a pooled
    /// `OtherServer` (including any queued or in-flight local visit).
    pub(crate) fn thread_seen_until_ms_in_env(&self, env_id: &str, thread: &ThreadShell) -> Option<i64> {
        let env = super::master_feed::norm_env_id(env_id);
        if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
            self.seen_until(thread)
        } else if let Some(other) = self.other_servers.get(&env) {
            if other.tracks_visits() {
                time_of(&thread.last_visited_at)
            } else {
                self.persisted
                    .thread_last_visited_at
                    .get(&thread.id)
                    .and_then(|s| parse_iso8601_utc_ms(s))
            }
        } else {
            time_of(&thread.last_visited_at)
        }
    }

    /// The user opened the thread.
    pub(super) fn mark_thread_opened(&mut self, thread_id: &str) {
        let env_id = self.environment.environment_id.clone();
        let min_seen_ms = self.latest_hub_decide_event_ms(&env_id, thread_id);
        self.see_thread_at(thread_id, true, min_seen_ms);
    }

    /// The user has seen all there is in the thread.
    pub fn mark_thread_visited(&mut self, thread_id: &str) {
        self.see_thread_at(thread_id, false, None);
    }

    /// The user has seen all there is in the thread, covering any Hub alert timestamp up to
    /// `min_seen_ms` (e.g. a PR change-request or CI failure flip after the last run).
    pub(crate) fn mark_thread_visited_through(&mut self, thread_id: &str, min_seen_ms: Option<i64>) {
        self.see_thread_at(thread_id, false, min_seen_ms);
    }

    /// Epoch ms when a previously-snoozed thread woke up if the user has not yet visited it since
    /// waking (across both the focused server and pooled remote servers).
    pub fn unseen_snooze_wake_ms_in_env(&self, env_id: &str, thread: &ThreadShell) -> Option<i64> {
        self.unseen_snooze_wake_ms_in_env_at(env_id, thread, crate::protocol::epoch_ms_now())
    }

    pub fn unseen_snooze_wake_ms_in_env_at(
        &self,
        env_id: &str,
        thread: &ThreadShell,
        now_ms: i64,
    ) -> Option<i64> {
        if thread.deleted_at.is_some()
            || !thread.is_listed()
            || thread.is_archived()
            || thread.is_settled()
            || thread.is_snoozed_at(now_ms)
        {
            return None;
        }
        let woke_ms = thread.snooze_woke_at_ms(now_ms)?;
        let seen = self.thread_seen_until_ms_in_env(env_id, thread);
        if seen.is_some_and(|s| s >= woke_ms) {
            None
        } else {
            Some(woke_ms)
        }
    }

    /// Whether a focused-server thread woke from snooze and has not been visited since.
    pub fn is_thread_woke_unseen(&self, thread: &ThreadShell) -> bool {
        self.unseen_snooze_wake_ms_in_env(&self.environment.environment_id, thread)
            .is_some()
    }

    fn see_thread_at(&mut self, thread_id: &str, opened: bool, min_seen_ms: Option<i64>) {
        let env_id = self.environment.environment_id.clone();
        self.preserve_hub_thread_before_visit(&env_id, thread_id);
        let removed_unseen = self.thread_completed_unseen.remove(thread_id);
        let now_wall = crate::protocol::epoch_ms_now();
        let row = self.thread_by_id(thread_id);
        let finished = row.and_then(|t| {
            time_of(&t.latest_run_completed_at).max(result_completed_ms(t))
        });
        let woke = row.and_then(|t| t.snooze_woke_at_ms(now_wall));
        // A clock that is behind the server's must not leave what just finished, woke, or
        // alerted unseen.
        let floor_ms = self
            .adjusted_epoch_ms()
            .max(finished.unwrap_or(0))
            .max(woke.unwrap_or(0))
            .max(min_seen_ms.unwrap_or(0));
        if !self.server_tracks_visits() {
            let prev_local = self
                .persisted
                .thread_last_visited_at
                .get(thread_id)
                .and_then(|s| parse_iso8601_utc_ms(s))
                .unwrap_or(0);
            let at = iso8601_utc_from_epoch_ms(floor_ms.max(prev_local));
            self.persisted.thread_last_visited_at.insert(thread_id.to_owned(), at);
            self.save_persisted();
            self.master_feed.bump();
            return;
        }
        let news = row.is_some_and(|t| {
            let seen = self.seen_until(t);
            seen.is_none()
                || finished > seen
                || woke > seen
                || min_seen_ms.is_some_and(|m| seen.is_none_or(|s| m > s))
        });
        if row.is_some() && (opened || news) && !self.draft_threads.contains(thread_id) {
            let at = iso8601_utc_from_epoch_ms(floor_ms);
            let change = ThreadChange::Visit { at, opened };
            self.show_reading(thread_id, &change);
            self.change_thread(thread_id, change);
            self.master_feed.bump();
        } else if removed_unseen {
            self.master_feed.bump();
        }
    }

    pub fn can_mark_unread(&self, thread: &ThreadShell) -> bool {
        if thread.is_working_or_waiting()
            || thread.is_archived()
            || self.draft_threads.contains(&thread.id)
            || has_nothing_to_show(thread)
        {
            return false;
        }
        if self.server_tracks_visits() {
            self.can_organize_threads() && thread.latest_run_completed_at.is_some()
        } else {
            true
        }
    }

    /// Whether the thread currently counts as unread, including when settled or snoozed.
    pub fn is_thread_unread(&self, thread: &ThreadShell) -> bool {
        self.has_unseen_completion(thread)
            || (thread.is_side_chat() && self.is_side_chat_done_unseen(thread))
            || (!thread.is_working_or_waiting()
                && !thread.is_archived()
                && !self.draft_threads.contains(&thread.id)
                && result_completed_ms(thread).is_some()
                && (self.thread_completed_unseen.contains(&thread.id)
                    || (self.server_tracks_visits() && is_marked_unread(thread))))
    }

    pub fn can_toggle_thread_unread(&self, thread: &ThreadShell) -> bool {
        if self.is_thread_unread(thread) {
            !self.draft_threads.contains(&thread.id)
                && (!self.server_tracks_visits() || self.can_organize_threads())
        } else {
            self.can_mark_unread(thread)
        }
    }

    pub fn mark_thread_read(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let Some(is_side_chat) = self
            .thread_by_id(thread_id)
            .filter(|t| self.is_thread_unread(t))
            .map(ThreadShell::is_side_chat)
        else {
            return;
        };
        if self.server_tracks_visits() && !self.can_organize_threads() {
            return;
        }
        let env_id = self.environment.environment_id.clone();
        let min_seen_ms = self.latest_hub_decide_event_ms(&env_id, thread_id);
        self.mark_thread_visited_through(thread_id, min_seen_ms);
        self.master_feed.bump();
        self.sync_dock_badge();
        self.set_notice_banner(if is_side_chat {
            "Marked side chat read"
        } else {
            "Marked thread read"
        });
    }

    pub fn mark_thread_unread(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let Some(is_side_chat) = self
            .thread_by_id(thread_id)
            .filter(|t| self.can_mark_unread(t))
            .map(ThreadShell::is_side_chat)
        else {
            return;
        };
        if self.server_tracks_visits() {
            self.show_reading(thread_id, &ThreadChange::MarkUnread);
            self.change_thread(thread_id, ThreadChange::MarkUnread);
        } else {
            self.thread_completed_unseen.insert(thread_id.to_owned());
            self.persisted.thread_last_visited_at.remove(thread_id);
            self.save_persisted();
        }
        let env_id = self.environment.environment_id.clone();
        self.revive_dismissed_hub_thread(&env_id, thread_id);
        self.master_feed.bump();
        self.sync_dock_badge();
        self.set_notice_banner(if is_side_chat {
            "Marked side chat unread"
        } else {
            "Marked thread unread"
        });
    }

    /// Whether a thread on `env_id` (focused or pooled) can be marked unread right now.
    pub fn can_mark_unread_in_env(&self, env_id: &str, thread: &ThreadShell) -> bool {
        let env = super::master_feed::norm_env_id(env_id);
        if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
            return self.can_mark_unread(thread);
        }
        let Some(other) = self.other_servers.get(&env) else {
            return false;
        };
        if thread.is_working_or_waiting()
            || thread.is_archived()
            || other.live.draft_threads.contains(&thread.id)
            || has_nothing_to_show(thread)
        {
            return false;
        }
        if other.tracks_visits() {
            other.can_organize() && thread.latest_run_completed_at.is_some()
        } else {
            true
        }
    }

    /// Whether a thread counts as unread in the Hub feed (including never-visited threads,
    /// unseen snooze wakes, and unseen Hub Decide alerts) on either the focused server or a
    /// pooled remote server.
    pub fn is_hub_thread_unread(&self, env_id: &str, thread: &ThreadShell) -> bool {
        self.is_thread_unread_in_env(env_id, thread)
            || self.unseen_snooze_wake_ms_in_env(env_id, thread).is_some()
            || self
                .latest_hub_decide_event_ms(env_id, &thread.id)
                .is_some_and(|ms| {
                    self.thread_seen_until_ms_in_env(env_id, thread)
                        .is_none_or(|seen| ms > seen)
                })
    }

    /// Whether the user can toggle unread/read for a Hub thread on `env_id`.
    pub fn can_toggle_hub_thread_unread(&self, env_id: &str, thread: &ThreadShell) -> bool {
        if self.is_hub_thread_unread(env_id, thread) {
            let env = super::master_feed::norm_env_id(env_id);
            if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
                !self.draft_threads.contains(&thread.id)
                    && (!self.server_tracks_visits() || self.can_organize_threads())
            } else {
                self.other_servers.get(&env).is_some_and(|other| {
                    !other.live.draft_threads.contains(&thread.id)
                        && (!other.tracks_visits() || other.can_organize())
                })
            }
        } else {
            self.can_mark_unread_in_env(env_id, thread)
        }
    }

    /// Marks a Hub thread read on either the focused server or a pooled remote server.
    pub fn mark_thread_read_in_env(&mut self, env_id: &str, thread_id: &str) -> bool {
        self.close_thread_context_menu();
        let env = super::master_feed::norm_env_id(env_id);
        if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
            let Some(is_side_chat) = self
                .thread_by_id(thread_id)
                .filter(|t| {
                    self.is_hub_thread_unread(&env, t)
                        && !self.draft_threads.contains(&t.id)
                        && (!self.server_tracks_visits() || self.can_organize_threads())
                })
                .map(ThreadShell::is_side_chat)
            else {
                return false;
            };
            self.mark_folded_hub_events_read(&env, thread_id);
            let min_seen_ms = self.latest_hub_decide_event_ms(&env, thread_id);
            self.mark_thread_visited_through(thread_id, min_seen_ms);
            self.master_feed.bump();
            self.sync_dock_badge();
            self.set_notice_banner(if is_side_chat {
                "Marked side chat read"
            } else {
                "Marked thread read"
            });
            return true;
        }
        let Some(is_side_chat) = self
            .other_servers
            .get(&env)
            .filter(|other| !other.tracks_visits() || other.can_organize())
            .and_then(|other| {
                other
                    .thread(thread_id)
                    .filter(|t| {
                        !other.live.draft_threads.contains(&t.id)
                            && self.is_hub_thread_unread(&env, t)
                    })
                    .map(ThreadShell::is_side_chat)
            })
        else {
            return false;
        };
        self.mark_folded_hub_events_read(&env, thread_id);
        self.mark_thread_visited_elsewhere(&env, thread_id);
        self.set_notice_banner(if is_side_chat {
            "Marked side chat read"
        } else {
            "Marked thread read"
        });
        true
    }

    /// Marks a Hub thread unread on either the focused server or a pooled remote server.
    pub fn mark_thread_unread_in_env(&mut self, env_id: &str, thread_id: &str) -> bool {
        let env = super::master_feed::norm_env_id(env_id);
        if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
            let can = self
                .thread_by_id(thread_id)
                .is_some_and(|t| self.can_mark_unread(t));
            if !can {
                return false;
            }
            self.mark_thread_unread(thread_id);
            true
        } else {
            self.mark_thread_unread_elsewhere(&env, thread_id)
        }
    }

    /// Toggles unread/read on a Hub thread across both the focused server and pooled servers.
    pub fn toggle_hub_thread_unread(&mut self, env_id: &str, thread_id: &str) -> bool {
        let env = super::master_feed::norm_env_id(env_id);
        let Some(is_unread) = self
            .thread_in_env(&env, thread_id)
            .map(|t| self.is_hub_thread_unread(&env, t))
        else {
            return false;
        };
        if is_unread {
            self.mark_thread_read_in_env(&env, thread_id)
        } else {
            self.mark_thread_unread_in_env(&env, thread_id)
        }
    }

    pub fn toggle_thread_unread(&mut self, thread_id: &str) {
        let Some(thread) = self.thread_by_id(thread_id) else {
            return;
        };
        if self.is_thread_unread(thread) {
            self.mark_thread_read(thread_id);
        } else {
            self.mark_thread_unread(thread_id);
        }
    }

    fn active_right_panel_only_side_chat_id(&self) -> Option<&str> {
        if self.active_tab != super::WorkspaceTab::Chat || !self.is_right_panel_open() {
            return None;
        }
        match self.active_right_panel_surface().map(|sf| &sf.kind) {
            Some(super::RightPanelSurfaceKind::SideChat { thread_id, .. }) => {
                Some(thread_id.as_str())
            }
            _ => None,
        }
    }

    /// The thread targeted by `⇧⌘U` and the Command Palette's Mark unread/read action:
    /// the active side chat when focused or maximized in the right panel, otherwise the
    /// selected main thread.
    pub fn unread_target_thread_id(&self) -> Option<&str> {
        self.unread_target_thread_id_with_focus(false)
    }

    pub fn unread_target_thread_id_with_focus(&self, right_panel_focused: bool) -> Option<&str> {
        if let Some(side_id) = self.active_right_panel_only_side_chat_id()
            && (self.is_right_panel_maximized()
                || right_panel_focused
                || self
                    .side_chat_composers
                    .get(side_id)
                    .is_some_and(|ed| ed.focused))
        {
            return Some(side_id);
        }
        self.selected_thread.as_deref()
    }

    pub fn toggle_active_thread_unread(&mut self) {
        self.toggle_active_thread_unread_with_focus(false);
    }

    pub fn toggle_active_thread_unread_with_focus(&mut self, right_panel_focused: bool) {
        let Some(tid) = self
            .unread_target_thread_id_with_focus(right_panel_focused)
            .map(str::to_owned)
        else {
            return;
        };
        self.toggle_thread_unread(&tid);
    }

    /// Shows a thread as read or unread, as the server will have it.
    pub(super) fn show_reading(&mut self, thread_id: &str, change: &ThreadChange) {
        let Some(row) = self.thread_by_id_mut(thread_id) else { return };
        match change {
            ThreadChange::Visit { at, .. } => {
                if time_of(&row.last_visited_at) < parse_iso8601_utc_ms(at) {
                    row.last_visited_at = Some(Box::<str>::from(at.as_str()));
                }
                self.thread_completed_unseen.remove(thread_id);
            }
            ThreadChange::MarkUnread => {
                if let Some(finished) = result_completed_ms(row) {
                    row.last_visited_at = Some(iso8601_utc_from_epoch_ms(finished - 1).into_boxed_str());
                }
                self.thread_completed_unseen.insert(thread_id.to_owned());
            }
            _ => {}
        }
    }

    /// A thread's run is over: the user has seen that if they are looking at it.
    pub(super) fn note_finished_run(&mut self, thread_id: &str) {
        if self.is_looking_at(thread_id) {
            self.mark_thread_visited(thread_id);
        } else {
            let env_id = self.environment.environment_id.clone();
            let quiet = self.thread_by_id(thread_id).is_some_and(|t| {
                has_nothing_to_show(t) || self.is_hub_feeder_automation_thread(&env_id, t)
            });
            if !quiet {
                self.thread_completed_unseen.insert(thread_id.to_owned());
            }
        }
    }

    /// The user came back to a window: what finished in it meanwhile is seen now.
    pub(super) fn see_threads_on_screen(&mut self) {
        let side_chat = self.active_right_panel_side_chat_id().map(str::to_owned);
        let master = self
            .is_master_surface_visible()
            .then(|| self.master_thread_id().map(str::to_owned))
            .flatten();
        for thread_id in self
            .selected_thread
            .clone()
            .into_iter()
            .chain(side_chat)
            .chain(master)
        {
            // One the user marked unread stays that way until it is opened again.
            let marked_unread = self.thread_by_id(&thread_id).is_some_and(is_marked_unread);
            let unseen = self.thread_completed_unseen.contains(&thread_id);
            if unseen && !marked_unread && self.is_looking_at(&thread_id) {
                self.mark_thread_visited(&thread_id);
            }
        }
    }

    /// Follows what the server says about a thread being seen, on this device or another.
    pub(super) fn follow_read_state(&mut self, thread_id: &str) {
        if !self.server_tracks_visits() || self.queued_change(thread_id, true).is_some() {
            return;
        }
        let Some(row) = self.thread_by_id(thread_id) else { return };
        let first_look = row.last_visited_at.is_none() && self.is_looking_at(thread_id);
        match self.finished_after_last_visit(row) {
            _ if first_look => self.mark_thread_visited(thread_id),
            Some(true) if row.is_working_or_waiting() => {}
            Some(true) if self.is_looking_at(thread_id) && !is_marked_unread(row) => {
                self.mark_thread_visited(thread_id);
            }
            Some(true) => {
                self.thread_completed_unseen.insert(thread_id.to_owned());
            }
            Some(false) => {
                self.thread_completed_unseen.remove(thread_id);
            }
            None => {}
        }
    }

    pub(super) fn follow_all_read_states(&mut self) {
        if !self.server_tracks_visits() {
            return;
        }
        self.hand_over_visits();
        let (unseen, seen): (Vec<_>, Vec<_>) = self
            .threads
            .iter()
            .filter(|t| !t.is_working_or_waiting())
            .filter_map(|t| Some((t.id.clone(), self.finished_after_last_visit(t)?)))
            .partition(|(_, unseen)| *unseen);
        self.thread_completed_unseen.extend(unseen.into_iter().map(|(id, _)| id));
        for (id, _) in seen {
            self.thread_completed_unseen.remove(&id);
        }
        if let Some(selected) = self.selected_thread.clone() {
            self.follow_read_state(&selected);
        }
        if let Some(side) = self.active_right_panel_side_chat_id().map(str::to_owned) {
            self.follow_read_state(&side);
        }
    }

    /// Tells a server that has just learned to keep track of visits about the ones r3 kept.
    fn hand_over_visits(&mut self) {
        if self.persisted.thread_last_visited_at.is_empty() {
            return;
        }
        let mut told: Vec<(String, String)> = Vec::new();
        let mut kept = std::mem::take(&mut self.persisted.thread_last_visited_at);
        for thread in self.threads.iter().chain(&self.archived_threads) {
            if let Some(at) = kept.remove(&thread.id)
                && thread.last_visited_at.is_none()
                && thread.is_in_inbox()
                && thread.latest_run_completed_at.is_some()
            {
                told.push((thread.id.clone(), at));
            }
        }
        self.persisted.thread_last_visited_at = kept;
        for (thread_id, at) in told {
            let change = ThreadChange::Visit { at, opened: false };
            self.show_reading(&thread_id, &change);
            self.change_thread(&thread_id, change);
        }
        self.save_persisted();
    }
}

/// The server marks a thread unread by putting the visit just before the end of its latest result.
pub(super) fn is_marked_unread(thread: &ThreadShell) -> bool {
    match (result_completed_ms(thread), time_of(&thread.last_visited_at)) {
        (Some(finished), Some(seen)) => finished - seen == 1,
        _ => false,
    }
}

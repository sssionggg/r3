#![forbid(unsafe_code)]

//! Settling, snoozing, archiving and reading threads, also without a connection.
//!
//! A change shows here at once and stays queued until the server confirms it. The queue is kept on
//! disk while the server can't be reached. Once it can, and the list of threads is up to date, each
//! change is made there too, unless the thread has moved on since.

use std::cell::Cell;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{AppState, ConnectionState};
use crate::client::ClientCommand;
use crate::protocol::{
    ThreadChange, ThreadPlace, ThreadShell, now_iso8601_utc, parse_iso8601_utc_ms,
};
use crate::storage::QueuedThreadChange;

/// An older server doesn't say when the list of threads is up to date.
const CATCH_UP_LIMIT: Duration = Duration::from_secs(5);
const QUEUE_LIMIT: usize = 200;

#[derive(Debug, Default)]
pub struct ThreadChangeSync {
    /// Commands on their way over the current connection.
    sent: HashSet<String>,
    /// Set while the list of threads may still miss what happened during a lost connection.
    catching_up_since: Option<Instant>,
    /// Whether the file on disk has changes in its queue.
    pub(super) on_disk: Cell<bool>,
}

impl ThreadChangeSync {
    pub(super) fn remove_sent(&mut self, command_id: &str) {
        self.sent.remove(command_id);
    }
}

enum Verdict {
    Send,
    /// The server has it, or it no longer means anything.
    Drop,
    /// The thread changed since. What the server has wins, and the user hears about it.
    Overtaken,
}

impl AppState {
    pub(super) fn socket_is_live(&self) -> bool {
        matches!(self.connection, ConnectionState::Connected { ws_live: true, .. })
    }

    /// Whether a change can wait for a server that is not connected right now.
    fn can_wait_for_server(&self) -> bool {
        self.bridge.is_some()
            && !matches!(self.connection, ConnectionState::Disconnected)
            && !self.environment.environment_id.is_empty()
    }

    /// Whether threads can be settled, snoozed and archived: on the server, or here until it hears.
    pub fn can_organize_threads(&self) -> bool {
        const SCOPE: &str = "orchestration:operate";
        self.can(SCOPE)
            || (!self.connection.is_live()
                && self.can_wait_for_server()
                && !self.auth_session.unknown
                && (!self.auth_session.authenticated || self.auth_session.grants_scope(SCOPE)))
    }

    pub(super) fn queued_change(&self, thread_id: &str, reading: bool) -> Option<&QueuedThreadChange> {
        self.persisted
            .queued_thread_changes
            .iter()
            .find(|q| self.is_queued_for(q, thread_id, reading))
    }

    fn is_queued_for(&self, queued: &QueuedThreadChange, thread_id: &str, reading: bool) -> bool {
        queued.thread_id == thread_id
            && queued.change.is_about_reading() == reading
            && queued.environment_id == self.environment.environment_id
    }

    /// Makes a change to a thread here at once, and on the server as soon as it can hear of it.
    pub(super) fn change_thread(&mut self, thread_id: &str, change: ThreadChange) {
        let reading = change.is_about_reading();
        let row = self.thread_by_id(thread_id).map(|t| (t.place(), t.progress()));
        // The server doesn't know a draft until its first message.
        let to_server = !self.draft_threads.contains(thread_id)
            && self.bridge.is_some()
            && (self.socket_is_live() || self.can_wait_for_server());
        let earlier = self
            .persisted
            .queued_thread_changes
            .iter()
            .position(|q| self.is_queued_for(q, thread_id, reading))
            .filter(|_| to_server)
            .map(|at| self.persisted.queued_thread_changes.remove(at));
        let waiting = earlier.as_ref().is_some_and(|q| !self.thread_changes.sent.contains(&q.command_id));
        // A connected server moves a thread between the lists itself.
        let server_moves_it = to_server
            && self.socket_is_live()
            && !waiting
            && matches!(change, ThreadChange::Archive | ThreadChange::Restore);
        if !reading
            && !server_moves_it
            && let Some((place, _)) = &row
        {
            let now = now_iso8601_utc();
            self.put_thread(thread_id, change.moved(place, &now));
            if matches!(change, ThreadChange::Snooze { .. })
                && let Some(thr) = self.thread_by_id_mut(thread_id)
            {
                thr.snoozed_at = Some(now.into());
            }
        }
        if !to_server {
            return;
        }
        let after = self.thread_by_id(thread_id).map(ThreadShell::place).unwrap_or_default();
        let tried = earlier.as_ref().is_some_and(|q| q.tried);
        let before = earlier.and_then(|q| q.before).or(row);
        let back_where_it_was = waiting
            && !tried
            && !reading
            && before.as_ref().is_some_and(|(place, _)| *place == after);
        if !back_where_it_was {
            let queue = &mut self.persisted.queued_thread_changes;
            if queue.len() >= QUEUE_LIMIT {
                queue.remove(0);
            }
            queue.push(QueuedThreadChange {
                environment_id: self.environment.environment_id.clone(),
                thread_id: thread_id.to_owned(),
                command_id: Uuid::new_v4().to_string(),
                change,
                before,
                after,
                tried,
            });
            if self.socket_is_live() && !(waiting && self.thread_changes.catching_up_since.is_some()) {
                self.send_queued_change(self.persisted.queued_thread_changes.len() - 1);
                return;
            }
        }
        self.save_persisted();
    }

    fn send_queued_change(&mut self, at: usize) {
        let queued = &mut self.persisted.queued_thread_changes[at];
        let Some(bridge) = self.bridge.as_ref() else { return };
        queued.tried = true;
        self.thread_changes.sent.insert(queued.command_id.clone());
        bridge.send(ClientCommand::ChangeThread {
            command_id: queued.command_id.clone(),
            thread_id: queued.thread_id.clone(),
            change: queued.change.clone(),
        });
    }

    /// Keeps a thread somewhere else, in the list that belongs to.
    fn put_thread(&mut self, thread_id: &str, place: ThreadPlace) {
        let Some(row) = self.thread_by_id_mut(thread_id) else { return };
        let moves = row.is_archived() != place.archived_at.is_some();
        row.set_place(place);
        let archived = row.is_archived();
        let misplaced = self.threads.iter().any(|t| t.id == thread_id) == archived;
        if !moves && !misplaced {
            return;
        }
        let Some(row) = self.thread_by_id(thread_id).cloned() else { return };
        self.threads.retain(|t| t.id != thread_id);
        self.archived_threads.retain(|t| t.id != thread_id);
        if archived {
            self.archived_threads.insert(0, row);
            if self.selected_thread.as_deref() == Some(thread_id) {
                self.leave_removed_thread();
            }
        } else {
            self.threads.insert(0, row);
        }
    }

    pub(super) fn thread_change_finished(&mut self, command_id: &str, result: Result<(), String>) {
        self.thread_changes.sent.remove(command_id);
        // One that a later change replaced says nothing about how the thread is now.
        let queue = &mut self.persisted.queued_thread_changes;
        let Some(at) = queue.iter().position(|q| q.command_id == command_id) else {
            return;
        };
        let done = queue.remove(at);
        if self.thread_changes.on_disk.get() {
            self.save_persisted();
        }
        if let Err(error) = result
            && !done.change.is_about_reading()
        {
            if matches!(done.change, ThreadChange::Settle | ThreadChange::Archive) {
                self.invalidate_park_undo_for_env_threads(None, std::slice::from_ref(&done.thread_id));
            }
            let name = self.quoted_title(&done.thread_id);
            let how = done.change.participle();
            self.set_error_banner(format!("{name} couldn’t be {how}: {error}"));
            // It is where the user put it, and not where the server has it.
            self.send_live(ClientCommand::RefreshShell);
        }
    }

    fn quoted_title(&self, thread_id: &str) -> String {
        match self.thread_by_id(thread_id).map(|t| t.title.trim()) {
            Some(title) if !title.is_empty() => format!("“{title}”"),
            _ => "The thread".to_owned(),
        }
    }

    /// A connection opened, or closed when not `live`.
    pub(super) fn thread_changes_socket(&mut self, live: bool) {
        self.thread_changes.sent.clear();
        self.thread_changes.catching_up_since = live.then(Instant::now);
        if !live && !self.persisted.queued_thread_changes.is_empty() {
            self.save_persisted();
        }
    }

    pub fn poll_thread_changes(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(since) = self.thread_changes.catching_up_since else {
            return false;
        };
        let left = CATCH_UP_LIMIT.saturating_sub(since.elapsed());
        if left.is_zero() {
            return self.make_queued_changes(false);
        }
        if !self.persisted.queued_thread_changes.is_empty() {
            tx.wake_after(left);
        }
        false
    }

    /// Shows queued changes in a list of threads saved before they were made.
    pub(super) fn show_queued_changes(&mut self) {
        for queued in self.queued_here() {
            if !queued.change.is_about_reading()
                && self
                    .thread_by_id(&queued.thread_id)
                    .is_some_and(|t| queued.before.as_ref().is_some_and(|(place, _)| t.place() == *place))
            {
                self.put_thread(&queued.thread_id, queued.after);
            }
        }
    }

    fn queued_here(&self) -> Vec<QueuedThreadChange> {
        self.persisted
            .queued_thread_changes
            .iter()
            .filter(|q| q.environment_id == self.environment.environment_id)
            .cloned()
            .collect()
    }

    /// Makes the queued changes on the server, now that the list of threads is up to date.
    /// `whole_list` is set when the server just sent all of it. Returns whether anything was queued.
    pub(super) fn make_queued_changes(&mut self, whole_list: bool) -> bool {
        if !self.socket_is_live() {
            self.show_queued_changes();
            return false;
        }
        self.thread_changes.catching_up_since = None;
        let mut waiting = self.queued_here();
        waiting.retain(|q| !self.thread_changes.sent.contains(&q.command_id));
        if waiting.is_empty() {
            return false;
        }
        let mut overtaken: Vec<String> = Vec::new();
        for queued in waiting {
            let verdict = if queued.change.is_about_reading() {
                self.reading_verdict(&queued)
            } else {
                self.place_verdict(&queued, whole_list)
            };
            let at = self
                .persisted
                .queued_thread_changes
                .iter()
                .position(|q| q.command_id == queued.command_id);
            let Some(at) = at else { continue };
            if matches!(verdict, Verdict::Send) {
                if queued.change.is_about_reading() {
                    self.show_reading(&queued.thread_id, &queued.change);
                } else {
                    self.put_thread(&queued.thread_id, queued.after);
                }
                self.send_queued_change(at);
                continue;
            }
            self.persisted.queued_thread_changes.remove(at);
            // Nothing the server said replaced where the thread was put, so take that back.
            if let Some((before, _)) = queued.before
                && self.thread_by_id(&queued.thread_id).is_some_and(|t| t.place() == queued.after)
            {
                self.put_thread(&queued.thread_id, before);
            }
            if matches!(verdict, Verdict::Overtaken) {
                overtaken.push(queued.thread_id);
            }
        }
        self.save_persisted();
        match overtaken.as_slice() {
            [] => {}
            [thread_id] => {
                let name = self.quoted_title(thread_id);
                self.set_notice_banner(format!(
                    "{name} changed while you were offline, so r3 left it as it is now."
                ));
            }
            many => self.set_notice_banner(format!(
                "{} threads changed while you were offline, so r3 left them as they are now.",
                many.len()
            )),
        }
        true
    }

    fn place_verdict(&self, queued: &QueuedThreadChange, whole_list: bool) -> Verdict {
        let listed = self.threads.iter().any(|t| t.id == queued.thread_id);
        let Some(row) = self.thread_by_id(&queued.thread_id).filter(|_| listed || !whole_list) else {
            // The archive is only listed when asked for, so that thread may well be there.
            return if queued.change == ThreadChange::Restore { Verdict::Send } else { Verdict::Drop };
        };
        if let ThreadChange::Snooze { until } = &queued.change
            && parse_iso8601_utc_ms(until).is_none_or(|at| at <= self.adjusted_epoch_ms())
        {
            return Verdict::Drop;
        }
        let place = row.place();
        let untouched_here = place == queued.after;
        if !untouched_here && queued.change.is_done_in(&place) {
            return Verdict::Drop;
        }
        let same = match &queued.before {
            Some((before, progress)) => {
                (untouched_here || place == *before) && row.progress() == *progress
            }
            None => true,
        };
        if same { Verdict::Send } else { Verdict::Overtaken }
    }

    fn reading_verdict(&self, queued: &QueuedThreadChange) -> Verdict {
        let Some(row) = self.thread_by_id(&queued.thread_id) else {
            return Verdict::Drop;
        };
        let wanted = match &queued.change {
            ThreadChange::Visit { at, .. } => {
                let seen = row.last_visited_at.as_deref().and_then(parse_iso8601_utc_ms);
                seen <= parse_iso8601_utc_ms(at)
            }
            _ => queued
                .before
                .as_ref()
                .is_none_or(|(_, progress)| {
                    progress.latest_run_id.as_deref() == row.latest_run_id.as_deref()
                }),
        };
        if wanted { Verdict::Send } else { Verdict::Drop }
    }
}

#[cfg(test)]
impl ThreadChangeSync {
    pub(super) fn pretend_waited(&mut self) {
        self.catching_up_since = Instant::now().checked_sub(CATCH_UP_LIMIT);
    }
}

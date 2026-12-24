#![forbid(unsafe_code)]

//! What the banners said, for reading after they went away.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rune::Tx;

use super::{AppState, WorkspaceTab};
use crate::protocol::epoch_secs_now;

/// How many are kept. The oldest go first.
pub const NOTIFICATIONS_KEPT: usize = 50;

const COPIED_FOR: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Notice,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    /// Names its row, also when newer ones push it down.
    pub id: u64,
    pub at_secs: i64,
    pub severity: Severity,
    pub message: String,
    /// The thread it is about, where r3 knows.
    pub thread_id: Option<String>,
    /// How often in a row it was said.
    pub times: u32,
}

/// The banners of this session, newest first. They aren't written to disk.
#[derive(Debug, Default)]
pub struct Notifications {
    entries: VecDeque<Notification>,
    unread_errors: usize,
    next_id: u64,
    /// What each banner said last, to notice one that was put up without `record`.
    seen: [Option<String>; 2],
    /// The thread that what is happening now is about.
    about: Option<String>,
    /// The one just copied, and when its button stops saying so.
    copied: Option<(u64, Instant)>,
}

impl Notifications {
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &Notification> {
        self.entries.iter()
    }

    pub fn get(&self, id: u64) -> Option<&Notification> {
        self.entries.iter().find(|n| n.id == id)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Errors that came up since the list was last opened.
    pub fn unread_errors(&self) -> usize {
        self.unread_errors
    }

    pub fn mark_read(&mut self) {
        self.unread_errors = 0;
    }

    pub fn copied(&self) -> Option<u64> {
        self.copied.map(|(id, _)| id)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.unread_errors = 0;
    }

    fn record(&mut self, severity: Severity, message: &str, thread_id: Option<String>, at_secs: i64) {
        self.seen[severity as usize] = Some(message.to_owned());
        if message.trim().is_empty() {
            return;
        }
        let repeats = self.entries.front_mut().filter(|n| {
            n.severity == severity && n.message == message && n.thread_id == thread_id
        });
        let is_error = severity == Severity::Error;
        if let Some(last) = repeats {
            last.at_secs = at_secs;
            last.times = last.times.saturating_add(1);
            // Said again after it was read, it is news again.
            self.unread_errors = self.unread_errors.max(usize::from(is_error));
            return;
        }
        self.entries.push_front(Notification {
            id: self.next_id,
            at_secs,
            severity,
            message: message.to_owned(),
            thread_id,
            times: 1,
        });
        self.next_id += 1;
        self.entries.truncate(NOTIFICATIONS_KEPT);
        if is_error {
            self.unread_errors += 1;
        }
        let errors = self.entries.iter().filter(|n| n.severity == Severity::Error).count();
        self.unread_errors = self.unread_errors.min(errors);
    }
}

impl AppState {
    /// Keeps what a banner says (redacting any embedded credentials before retention).
    pub(super) fn record_notification(&mut self, severity: Severity, message: &str) {
        let about = self.notifications.about.clone();
        let safe = crate::protocol::redact_sensitive_text(message);
        self.notifications.record(severity, &safe, about, epoch_secs_now());
    }

    /// Runs `f`, whose banners are about `thread_id`, whichever thread is on screen.
    pub(super) fn about_thread(&mut self, thread_id: &str, f: impl FnOnce(&mut Self)) {
        self.note_banners();
        let before = self.notifications.about.replace(thread_id.to_owned());
        f(self);
        // It may put banners up without their setters, and then they are not kept yet.
        self.note_banners();
        self.notifications.about = before;
    }

    /// Keeps banners that were put up without their setters.
    pub(super) fn note_banners(&mut self) {
        for severity in [Severity::Error, Severity::Notice] {
            let banner = match severity {
                Severity::Error => &self.error_banner,
                Severity::Notice => &self.notice_banner,
            };
            if *banner == self.notifications.seen[severity as usize] {
                continue;
            }
            match banner.clone() {
                Some(message) => self.record_notification(severity, &message),
                None => self.notifications.seen[severity as usize] = None,
            }
        }
    }

    pub fn copy_notification(&mut self, id: u64, tx: &mut Tx) {
        let Some(message) = self.notifications.get(id).map(|n| n.message.clone()) else { return };
        tx.copy(message);
        // A banner would add to the very list it was copied from.
        self.notifications.copied = Some((id, Instant::now() + COPIED_FOR));
        tx.wake_after(COPIED_FOR + Duration::from_millis(20));
    }

    pub(super) fn poll_copied_notification(&mut self, now: Instant) -> bool {
        self.notifications.copied.take_if(|(_, until)| now >= *until).is_some()
    }

    /// Whether the thread a notification is about can still be opened.
    pub fn notification_thread<'a>(&self, notification: &'a Notification) -> Option<&'a str> {
        let id = notification.thread_id.as_deref()?;
        self.thread_by_id(id).filter(|t| t.deleted_at.is_none())?;
        Some(id)
    }

    /// Opens a thread from a dialog that lists some, wherever that thread shows.
    pub fn open_listed_thread(&mut self, thread_id: &str) {
        self.close_modals();
        self.open_resolved_thread_in_current_env(thread_id.to_owned(), false);
        if !self.on_threads_page() {
            self.switch_tab(WorkspaceTab::Chat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_thing_twice_in_a_row_is_kept_once() {
        let mut n = Notifications::default();
        n.record(Severity::Error, "No route", None, 10);
        n.record(Severity::Error, "No route", None, 20);
        assert_eq!(n.entries().len(), 1);
        let only = n.entries().next().unwrap();
        assert_eq!((only.times, only.at_secs), (2, 20));
        assert_eq!(n.unread_errors(), 1);

        n.record(Severity::Notice, "Copied", None, 30);
        n.record(Severity::Error, "No route", None, 40);
        assert_eq!(n.entries().len(), 3, "only what was said in a row counts as the same");
        assert_eq!(n.unread_errors(), 2);
    }

    #[test]
    fn an_error_said_again_after_reading_is_unread() {
        let mut n = Notifications::default();
        n.record(Severity::Error, "No route", None, 10);
        n.mark_read();
        n.record(Severity::Error, "No route", None, 20);
        assert_eq!((n.entries().len(), n.unread_errors()), (1, 1));
        n.record(Severity::Notice, "Copied", None, 30);
        assert_eq!(n.unread_errors(), 1, "a notice needs no attention");
    }

    #[test]
    fn the_newest_fifty_stay() {
        let mut n = Notifications::default();
        for i in 0..80 {
            n.record(Severity::Error, &format!("Error {i}"), None, i);
        }
        assert_eq!(n.entries().len(), NOTIFICATIONS_KEPT);
        assert_eq!(n.entries().next().unwrap().message, "Error 79");
        assert_eq!(n.entries().last().unwrap().message, "Error 30");
        assert_eq!(n.unread_errors(), NOTIFICATIONS_KEPT, "never more than there are to read");
    }
}

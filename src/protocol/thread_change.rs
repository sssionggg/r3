#![forbid(unsafe_code)]

//! Changes to where a thread is kept (inbox, settled, snoozed, archived) and to whether it was
//! read, which can wait for the server while r3 is offline.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ThreadShell, parse_iso8601_utc_ms};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ThreadChange {
    Settle,
    Unsettle,
    Snooze { until: String },
    Wake,
    Archive,
    Restore,
    /// The user saw everything up to `at`. `opened` also counts it as one opening of the thread.
    Visit { at: String, opened: bool },
    MarkUnread,
}

/// Where a thread is kept.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ThreadPlace {
    pub settled_override: Option<String>,
    pub settled_at: Option<String>,
    pub unsettled_at: Option<String>,
    pub snoozed_until: Option<String>,
    pub archived_at: Option<String>,
}

/// What a thread was last doing. When that differs, there is something new in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ThreadProgress {
    pub latest_run_id: Option<String>,
    pub status: String,
    pub item_count: usize,
    pub request_id: Option<String>,
}

impl ThreadPlace {
    pub fn is_settled(&self) -> bool {
        match self.settled_override.as_deref() {
            Some("settled") => true,
            Some("active") => false,
            _ => self.settled_at.is_some(),
        }
    }
}

impl ThreadShell {
    pub fn place(&self) -> ThreadPlace {
        ThreadPlace {
            settled_override: self.settled_override.as_deref().map(str::to_owned),
            settled_at: self.settled_at.as_deref().map(str::to_owned),
            unsettled_at: self.unsettled_at.as_deref().map(str::to_owned),
            snoozed_until: self.snoozed_until.as_deref().map(str::to_owned),
            archived_at: self.archived_at.as_deref().map(str::to_owned),
        }
    }

    pub fn set_place(&mut self, place: ThreadPlace) {
        self.settled_override = place.settled_override.map(String::into_boxed_str);
        self.settled_at = place.settled_at.map(String::into_boxed_str);
        self.unsettled_at = place.unsettled_at.map(String::into_boxed_str);
        self.snoozed_until = place.snoozed_until.map(super::ThinStr::from);
        if self.snoozed_until.is_none() {
            self.snoozed_at = None;
        }
        self.archived_at = place.archived_at.map(String::into_boxed_str);
    }

    pub fn progress(&self) -> ThreadProgress {
        ThreadProgress {
            latest_run_id: self.latest_run_id.as_deref().map(str::to_owned),
            status: self.status.clone(),
            item_count: self.item_count as usize,
            request_id: self.pending_runtime_request.as_ref().map(|r| r.request_id.clone()),
        }
    }
}

impl ThreadChange {
    /// About being read, rather than about where the thread is kept.
    pub fn is_about_reading(&self) -> bool {
        matches!(self, Self::Visit { .. } | Self::MarkUnread)
    }

    /// Where the thread is kept once this is done.
    pub fn moved(&self, from: &ThreadPlace, now: &str) -> ThreadPlace {
        let mut to = from.clone();
        match self {
            Self::Settle => {
                to.settled_override = Some("settled".to_owned());
                to.settled_at = Some(now.to_owned());
                to.snoozed_until = None;
            }
            Self::Unsettle => {
                to.settled_override = Some("active".to_owned());
                to.settled_at = None;
            }
            Self::Snooze { until } => to.snoozed_until = Some(until.clone()),
            Self::Wake => to.snoozed_until = None,
            Self::Archive => to.archived_at = Some(now.to_owned()),
            Self::Restore => to.archived_at = None,
            Self::Visit { .. } | Self::MarkUnread => {}
        }
        to
    }

    /// Whether a thread kept there needs none of this any more.
    pub fn is_done_in(&self, place: &ThreadPlace) -> bool {
        match self {
            Self::Settle => place.is_settled(),
            Self::Unsettle => !place.is_settled(),
            Self::Snooze { until } => place.snoozed_until.as_deref().is_some_and(|at| {
                at == until || parse_iso8601_utc_ms(at) == parse_iso8601_utc_ms(until)
            }),
            Self::Wake => place.snoozed_until.is_none(),
            Self::Archive => place.archived_at.is_some(),
            Self::Restore => place.archived_at.is_none(),
            Self::Visit { .. } | Self::MarkUnread => false,
        }
    }

    /// What it does to a thread, as in "couldn’t be settled".
    pub fn participle(&self) -> &'static str {
        match self {
            Self::Settle => "settled",
            Self::Unsettle => "moved back to the inbox",
            Self::Snooze { .. } => "snoozed",
            Self::Wake => "woken",
            Self::Archive => "archived",
            Self::Restore => "restored",
            Self::Visit { .. } => "marked read",
            Self::MarkUnread => "marked unread",
        }
    }

    /// The server does a command once however often it hears of the same `command_id`.
    pub fn to_wire(&self, command_id: &str, thread_id: &str) -> Value {
        let (kind, extra) = match self {
            Self::Settle => ("thread.settle", json!({})),
            Self::Unsettle => ("thread.unsettle", json!({ "reason": "user" })),
            Self::Snooze { until } => ("thread.snooze", json!({ "snoozedUntil": until })),
            Self::Wake => ("thread.unsnooze", json!({ "reason": "user" })),
            Self::Archive => ("thread.archive", json!({})),
            Self::Restore => ("thread.unarchive", json!({})),
            Self::Visit { at, opened: true } => {
                ("thread.visit", json!({ "visitedAt": at, "opened": true }))
            }
            Self::Visit { at, opened: false } => ("thread.visit", json!({ "visitedAt": at })),
            Self::MarkUnread => ("thread.mark-unread", json!({})),
        };
        let mut command =
            json!({ "type": kind, "commandId": command_id, "threadId": thread_id });
        if let (Some(command), Value::Object(extra)) = (command.as_object_mut(), extra) {
            command.extend(extra);
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-24T10:00:00Z";

    #[test]
    fn a_change_is_done_where_it_leads() {
        let kept = [
            ThreadPlace::default(),
            ThreadPlace {
                settled_override: Some("settled".to_owned()),
                snoozed_until: Some("2030-01-01T00:00:00Z".to_owned()),
                archived_at: Some(NOW.to_owned()),
                ..Default::default()
            },
        ];
        for change in [
            ThreadChange::Settle,
            ThreadChange::Unsettle,
            ThreadChange::Snooze { until: "2029-01-01T00:00:00Z".to_owned() },
            ThreadChange::Wake,
            ThreadChange::Archive,
            ThreadChange::Restore,
        ] {
            for from in &kept {
                assert!(change.is_done_in(&change.moved(from, NOW)), "{change:?} from {from:?}");
            }
        }
        let until = ThreadChange::Snooze { until: "2029-01-01T00:00:00Z".to_owned() };
        assert!(until.is_done_in(&ThreadPlace {
            snoozed_until: Some("2029-01-01T00:00:00.000Z".to_owned()),
            ..Default::default()
        }));
    }

    #[test]
    fn a_change_says_what_the_server_expects() {
        let wire = |change: ThreadChange| change.to_wire("cmd", "thr");
        assert_eq!(
            wire(ThreadChange::Unsettle),
            json!({ "type": "thread.unsettle", "commandId": "cmd", "threadId": "thr", "reason": "user" })
        );
        assert_eq!(
            wire(ThreadChange::Snooze { until: NOW.to_owned() }),
            json!({ "type": "thread.snooze", "commandId": "cmd", "threadId": "thr", "snoozedUntil": NOW })
        );
        assert_eq!(
            wire(ThreadChange::Visit { at: NOW.to_owned(), opened: true }),
            json!({ "type": "thread.visit", "commandId": "cmd", "threadId": "thr", "visitedAt": NOW, "opened": true })
        );
        assert_eq!(
            wire(ThreadChange::MarkUnread),
            json!({ "type": "thread.mark-unread", "commandId": "cmd", "threadId": "thr" })
        );
    }
}

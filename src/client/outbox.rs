#![forbid(unsafe_code)]

//! What the user asked for and the server has not confirmed yet: messages, changes to the queue, and
//! files to open or save.
//!
//! It waits here through a lost connection and goes out again on the next socket. That is safe for
//! a command because the server answers a repeated `commandId` from its receipt instead of running
//! it twice, and for a file because reading or writing the same text again changes nothing. What
//! cannot be delivered goes back to where it came from. Mirrors `startThreadTurn` and `resendAfterSocketLoss`
//! in `packages/client-runtime/src/operations/commands.ts`.

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::protocol::redact_sensitive_text;

use super::{ClientEvent, EventSink, FileSaveFailure, PendingRpc, QueueChange, Session};

/// How long something that never left may wait for a connection.
const UNSENT_WAIT: Duration = Duration::from_secs(15);
/// Stops a message that kills its socket from doing so forever.
const MAX_ATTEMPTS: u8 = 3;

enum Delivery {
    /// Never written to a socket.
    Unsent { give_up_at: Instant },
    /// Written to the current socket.
    Sent { req_id: String },
    /// Written to a socket that closed before the answer, so the server may have it.
    Lost,
}

struct Outbound {
    /// The request id's prefix and the RPC method.
    rpc: (&'static str, &'static str),
    payload: Value,
    pending: PendingRpc,
    delivery: Delivery,
    attempts: u8,
}

/// Dropping it, as every end of a session does, hands back what is left.
pub(super) struct Outbox {
    messages: Vec<Outbound>,
    sink: EventSink,
}

impl Outbox {
    pub(super) fn new(sink: EventSink) -> Self {
        Self {
            messages: Vec::new(),
            sink,
        }
    }

    #[cfg(unix)]
    pub(super) fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// The server answered.
    pub(super) fn settle(&mut self, req_id: &str) {
        self.messages
            .retain(|m| !matches!(&m.delivery, Delivery::Sent { req_id: id } if id == req_id));
    }

    pub(super) fn has_sent(&self, req_id: &str) -> bool {
        self.messages
            .iter()
            .any(|m| matches!(&m.delivery, Delivery::Sent { req_id: id } if id == req_id))
    }

    /// Hands back what never left once its oldest message has waited long enough. All of it goes
    /// together, so that a later message cannot arrive without the one before it.
    pub(super) fn give_up_unsent(&mut self, now: Instant) {
        let expired = |m: &Outbound| {
            matches!(m.delivery, Delivery::Unsent { give_up_at } if give_up_at <= now)
        };
        if self.messages.iter().any(expired) {
            self.hand_back(|m| matches!(m.delivery, Delivery::Unsent { .. }));
        }
    }

    /// Latest first: each one lands above what its composer holds, so the first ends up on top.
    fn hand_back(&mut self, which: impl Fn(&Outbound) -> bool) {
        for idx in (0..self.messages.len()).rev() {
            if which(&self.messages[idx]) {
                let message = self.messages.remove(idx);
                let failure = match message.delivery {
                    Delivery::Unsent { .. } => SendFailure::NotSent,
                    Delivery::Sent { .. } | Delivery::Lost => SendFailure::Unconfirmed,
                };
                if let Some(event) = message.pending.send_failure(failure) {
                    self.report(event);
                }
            }
        }
    }

    pub(super) fn report(&self, event: ClientEvent) {
        self.sink.emit(event);
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        self.hand_back(|_| true);
    }
}

/// Why something the user wrote comes back.
pub(super) enum SendFailure {
    /// The server refused it, with its reason when it gave one.
    Rejected(Option<String>),
    /// It never left.
    NotSent,
    /// It left, but no answer came back.
    Unconfirmed,
}

impl SendFailure {
    /// Says it to the user. `not_sent` and `unconfirmed` complete a sentence.
    pub(super) fn say(&self, rejected: &str, not_sent: &str, unconfirmed: &str) -> String {
        match self {
            Self::Rejected(Some(reason)) => redact_sensitive_text(reason),
            Self::Rejected(None) => rejected.to_owned(),
            Self::NotSent => format!("Couldn’t reach the server, so {not_sent}."),
            Self::Unconfirmed => format!("The connection dropped before {unconfirmed}."),
        }
    }
}

impl PendingRpc {
    /// The event that gives what the user wrote back or ends what the app waits on, or `None` when
    /// nobody has to hear of it.
    pub(super) fn send_failure(&self, failure: SendFailure) -> Option<ClientEvent> {
        let say = |rejected: &str, not_sent: &str, unconfirmed: &str| {
            failure.say(rejected, not_sent, unconfirmed)
        };
        Some(match self.clone() {
            Self::LaunchThread {
                requested_thread_id,
                ..
            } => ClientEvent::ThreadLaunchFailed {
                thread_id: requested_thread_id,
                error: say(
                    "Could not start the thread.",
                    "the thread wasn’t started",
                    "the server confirmed the new thread. Check the sidebar before starting it again",
                ),
            },
            Self::SendMessage {
                thread_id,
                message_id,
                draft,
            } => ClientEvent::MessageDispatchFailed {
                thread_id,
                message_id,
                draft,
                error: say(
                    "Could not send message.",
                    "your message wasn’t sent",
                    "the server confirmed your message. Check the thread before sending it again",
                ),
            },
            Self::EditQueuedRun {
                thread_id,
                previous,
                draft,
            } => ClientEvent::QueuedRunEditFailed {
                thread_id,
                previous,
                draft,
                error: say(
                    "Could not save your edit.",
                    "your edit wasn’t saved",
                    "the server confirmed your edit. Check the queued message before editing it again",
                ),
            },
            Self::ChangeQueue { thread_id, change } => {
                let not_sent = match change.as_ref() {
                    QueueChange::Start(_) => "the queued message wasn’t started",
                    QueueChange::Cancel(_) => "the queued message wasn’t removed",
                    QueueChange::Steer { .. } => "the queued message wasn’t sent to the active run",
                    QueueChange::Resume => "the queue wasn’t resumed",
                };
                ClientEvent::QueueChangeFailed {
                    thread_id,
                    change,
                    error: say(
                        "Could not change the queue.",
                        not_sent,
                        "the server confirmed your change to the queue. Check it before trying again",
                    ),
                }
            }
            Self::ReadProjectFile { cwd, relative_path } => ClientEvent::ProjectFileLoadFailed {
                cwd,
                relative_path,
                error: say(
                    "Could not read file.",
                    "the file wasn’t opened. Try again",
                    "the file loaded. Open it again",
                ),
            },
            Self::ForkSideChat {
                source_thread_id,
                initial_prompt,
                from_composer,
                ..
            } => ClientEvent::SideChatFailed {
                source_thread_id,
                prompt: initial_prompt.filter(|_| from_composer),
                error: say(
                    "Could not start a side chat.",
                    "the side chat wasn’t started",
                    "the server confirmed the side chat. Check the sidebar before starting it again",
                ),
            },
            Self::CheckProjectFile(save) | Self::WriteProjectFile(save) => {
                let error = say(
                    "Could not save the file.",
                    "the file wasn’t saved",
                    "the server confirmed the save, so save it again",
                );
                ClientEvent::ProjectFileSaveFailed {
                    save,
                    failure: FileSaveFailure::Other(error),
                }
            }
            other => return other.awaited_failure(failure),
        })
    }
}

impl Session {
    /// Sends something the user wrote, now or once the connection is back.
    pub(super) fn send_confirmed(
        &mut self,
        rpc: (&'static str, &'static str),
        payload: Value,
        pending: PendingRpc,
    ) {
        let now = Instant::now();
        self.outbox.messages.push(Outbound {
            rpc,
            payload,
            pending,
            delivery: Delivery::Unsent {
                give_up_at: now + UNSENT_WAIT,
            },
            attempts: 0,
        });
        if self.ws.is_none() {
            // The user is waiting, so the backoff starts over.
            self.reconnect_attempts = 0;
            self.reconnect_at = Some(now);
        }
        self.flush_outbox();
    }

    /// Forgets reads of files that the user has moved on from, so that a late answer cannot replace
    /// the open one.
    pub(super) fn drop_file_reads(&mut self) {
        let is_read = |m: &Outbound| matches!(m.pending, PendingRpc::ReadProjectFile { .. });
        let (reads, rest): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.outbox.messages).into_iter().partition(is_read);
        self.outbox.messages = rest;
        for read in reads {
            if let Delivery::Sent { req_id } = read.delivery {
                self.pending_rpcs.remove(&req_id);
                self.interrupt_stream(req_id);
            }
        }
    }

    /// Sends again whatever the last socket took without an answer, then everything that waited.
    pub(super) fn resend_outbox(&mut self) {
        for message in &mut self.outbox.messages {
            if let Delivery::Sent { req_id } = &message.delivery {
                self.pending_rpcs.remove(req_id);
                message.delivery = Delivery::Lost;
            }
        }
        self.outbox
            .hand_back(|m| matches!(m.delivery, Delivery::Lost) && m.attempts >= MAX_ATTEMPTS);
        self.flush_outbox();
    }

    fn flush_outbox(&mut self) {
        for idx in 0..self.outbox.messages.len() {
            if self.ws.is_none()
                || matches!(self.outbox.messages[idx].delivery, Delivery::Sent { .. })
            {
                continue;
            }
            self.outbox.messages[idx].attempts += 1;
            let (prefix, method) = self.outbox.messages[idx].rpc;
            let pending = self.outbox.messages[idx].pending.clone();
            let payload = std::mem::take(&mut self.outbox.messages[idx].payload);
            let sent = self.call_rpc_ref(prefix, method, &payload, Some(pending));
            self.outbox.messages[idx].payload = payload;
            self.outbox.messages[idx].delivery = match sent {
                Ok(req_id) => Delivery::Sent { req_id },
                Err(_) => {
                    self.abandon_socket();
                    self.outbox.report(ClientEvent::WsStatus(false));
                    Delivery::Lost
                }
            };
        }
    }

    /// Closes a socket that no longer works and connects again without waiting.
    pub(super) fn abandon_socket(&mut self) {
        if let Some(mut ws) = self.ws.take() {
            super::http::set_nonblocking(&ws, false);
            let _ = ws.close(None);
        }
        self.reset_ws_transport_state();
        self.reconnect_attempts = 0;
        self.reconnect_at = Some(Instant::now());
    }
}

/// Sends a change to the repository in `cwd`, which ends with `message` when it works. It never
/// goes out twice, as a second commit or push would not be the same one.
pub(super) fn send_vcs_action(
    session: Option<&mut Session>,
    (prefix, method): (&'static str, &'static str),
    payload: Value,
    (cwd, message): (String, String),
    sink: &EventSink,
) {
    let pending = PendingRpc::VcsMutated { cwd: cwd.clone(), message, left_on: None };
    let sent = session.is_some_and(|s| s.call_rpc(prefix, method, payload, Some(pending)).is_ok());
    if !sent {
        let error = "Couldn’t reach the server, so nothing was changed.".to_owned();
        sink.emit(ClientEvent::VcsActionFinished { cwd, result: Err(error) });
    }
}

/// Sends over `session`, or hands what the user wrote straight back when the session has ended.
pub(super) fn send_or_hand_back(
    session: Option<&mut Session>,
    rpc: (&'static str, &'static str),
    payload: Value,
    pending: PendingRpc,
    sink: &EventSink,
) {
    if let Some(session) = session {
        session.send_confirmed(rpc, payload, pending);
    } else if let Some(event) = pending.send_failure(SendFailure::NotSent) {
        sink.emit(event);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::*;
    use crate::client::{ComposerKind, MessageDraft};

    fn message(text: &str, give_up_at: Option<Instant>) -> Outbound {
        Outbound {
            rpc: ("cmd", "orchestration.dispatchCommand"),
            payload: Value::Null,
            pending: PendingRpc::SendMessage {
                thread_id: "thr-1".to_owned(),
                message_id: String::new(),
                draft: Box::new(MessageDraft::text_only(ComposerKind::Main, text.to_owned())),
            },
            delivery: match give_up_at {
                Some(give_up_at) => Delivery::Unsent { give_up_at },
                None => Delivery::Lost,
            },
            attempts: 0,
        }
    }

    #[test]
    fn unsent_messages_give_up_together_and_sent_ones_keep_waiting() {
        let (tx, rx) = mpsc::channel();
        let mut outbox = Outbox::new(EventSink::new(tx, Arc::default()));
        let now = Instant::now();
        outbox.messages = vec![
            message("sent", None),
            message("first", Some(now + UNSENT_WAIT)),
            message("second", Some(now + UNSENT_WAIT * 2)),
        ];
        let returned = || -> Vec<String> {
            rx.try_iter()
                .filter_map(|ev| match ev {
                    ClientEvent::MessageDispatchFailed { draft, .. } => Some(draft.text),
                    _ => None,
                })
                .collect()
        };
        outbox.give_up_unsent(now);
        assert!(returned().is_empty());
        outbox.give_up_unsent(now + UNSENT_WAIT);
        assert_eq!(returned(), ["second", "first"]);
        drop(outbox);
        assert_eq!(returned(), ["sent"]);
    }
}

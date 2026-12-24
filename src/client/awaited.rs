#![forbid(unsafe_code)]

//! Requests the app shows as under way until it hears back: lists, details, actions on a pull
//! request, and forms.
//!
//! Every one of them ends in an event, also when it never left or its connection closed first, so
//! nothing stays on "Loading…" or "Merging…" for good. None goes out twice: asking again for a
//! merge or a new task is up to the user.

use serde_json::Value;

use super::outbox::SendFailure;
use super::{ClientEvent, EventSink, PendingRpc, Session};

impl PendingRpc {
    /// Whether a closed connection has to end the request, as nothing sends it again.
    fn is_awaited(&self) -> bool {
        matches!(
            self,
            Self::PullRequests { .. }
                | Self::PullRequestDetail { .. }
                | Self::PullRequestActivity { .. }
                | Self::Issues { .. }
                | Self::IssueDetail { .. }
                | Self::UsageSummary { .. }
                | Self::ProviderLimits
                | Self::GetTurnItem { .. }
        ) || self.changes_something()
    }

    /// Whether the user has to hear that it may have gone through, even after leaving the server.
    fn changes_something(&self) -> bool {
        matches!(
            self,
            Self::PullRequestAction { .. }
                | Self::SaveScheduledTask
                | Self::RunScheduledTask { .. }
                | Self::AnswerWorkflowQuestion { .. }
                | Self::GuestShareCreated { .. }
                | Self::CloseGuestShare { .. }
                | Self::ForceStop { .. }
        )
    }

    /// The event that ends the request without an answer, or `None` when the app is not waiting.
    pub(super) fn awaited_failure(self, failure: SendFailure) -> Option<ClientEvent> {
        let could_not_load = |what: &str| {
            let not_sent = format!("{what} couldn’t load");
            let unconfirmed = format!("{} loaded", what.to_lowercase());
            failure.say(&format!("{what} couldn’t load."), &not_sent, &unconfirmed)
        };
        Some(match self {
            Self::PullRequests { refresh_epoch, .. } => ClientEvent::PullRequestsFailed {
                refresh_epoch,
                error: could_not_load("Pull requests"),
            },
            Self::Issues { refresh_epoch, .. } => ClientEvent::IssuesFailed {
                refresh_epoch,
                error: could_not_load("Issues"),
            },
            Self::IssueDetail { key, generation } => ClientEvent::IssueDetailFailed {
                key,
                generation,
                error: could_not_load("The issue"),
            },
            Self::GetTurnItem { item_id } => ClientEvent::TurnItemLoaded {
                item_id,
                result: Err(could_not_load("This")),
            },
            Self::ForceStop { thread_id } => ClientEvent::ForceStopFinished {
                thread_id,
                result: Err(failure.say(
                    "The server refused.",
                    "nothing was stopped",
                    "the server confirmed it",
                )),
            },
            Self::PullRequestDetail { key } => ClientEvent::PullRequestDetailFailed {
                key,
                error: could_not_load("The pull request"),
            },
            Self::PullRequestActivity { key } => ClientEvent::PullRequestActivityFailed {
                key,
                error: could_not_load("Comments and commits"),
            },
            Self::PullRequestAction { key, .. } => ClientEvent::PullRequestActionFailed {
                key,
                error: failure.say(
                    "The pull request couldn’t be changed.",
                    "nothing was changed on the pull request",
                    "the server confirmed the change. Check the pull request before trying again",
                ),
            },
            Self::UsageSummary { recap_id: Some(id), .. } => {
                ClientEvent::RecapUsageLoaded { id, summary: None }
            }
            Self::UsageSummary { recap_id: None, bounds } => {
                ClientEvent::UsageSummaryFailed { bounds, error: could_not_load("Usage") }
            }
            Self::ProviderLimits => {
                ClientEvent::ProviderLimitsRefreshed(Err(could_not_load("Limits")))
            }
            Self::SaveScheduledTask => ClientEvent::ScheduledTaskSaved(Err(failure.say(
                "The task couldn’t be saved.",
                "the task wasn’t saved",
                "the server confirmed the task. Check the list before saving it again",
            ))),
            Self::RunScheduledTask { id } => ClientEvent::ScheduledTaskStarted {
                id,
                result: Err(failure.say(
                    "The task couldn’t be started.",
                    "the task wasn’t started",
                    "the server confirmed the run. Check its threads before starting it again",
                )),
            },
            Self::AnswerWorkflowQuestion { run_id, name } => {
                ClientEvent::WorkflowQuestionAnswered {
                    run_id,
                    name,
                    result: Err(failure.say(
                        "The workflow didn’t take the answer.",
                        "your answer wasn’t sent",
                        "the server confirmed your answer. Check the workflow before answering again",
                    )),
                }
            }
            Self::GuestShareCreated { thread_id } => ClientEvent::GuestShareCreated {
                thread_id,
                result: Err(failure.say(
                    "Could not create guest link.",
                    "the guest link wasn’t created",
                    "the server confirmed the guest link. Refresh before trying again",
                )),
            },
            Self::CloseGuestShare { thread_id } => ClientEvent::GuestShareClosed {
                thread_id,
                result: Err(failure.say(
                    "Could not revoke guest link.",
                    "the guest link wasn’t revoked",
                    "the server confirmed revoking the guest link. Try revoking again to be sure",
                )),
            },
            _ => return None,
        })
    }
}

impl Session {
    /// Ends the requests that the closed socket can no longer answer.
    pub(super) fn fail_awaited(&mut self) {
        self.fail_requests(PendingRpc::is_awaited);
    }

    fn fail_requests(&mut self, which: impl Fn(&PendingRpc) -> bool) {
        let mut lost: Vec<String> = self
            .pending_rpcs
            .iter()
            .filter(|(_, rpc)| which(rpc))
            .map(|(id, _)| id.clone())
            .collect();
        lost.sort();
        for id in lost {
            if let Some(event) = self
                .pending_rpcs
                .remove(&id)
                .and_then(|rpc| rpc.awaited_failure(SendFailure::Unconfirmed))
            {
                self.outbox.report(event);
            }
        }
    }
}

/// Leaving a server resets what was loading from it, but not what was being changed on it.
impl Drop for Session {
    fn drop(&mut self) {
        self.fail_requests(PendingRpc::changes_something);
    }
}

/// Sends a request the app waits on, which fails right away when it cannot leave.
pub(super) fn request(
    session: Option<&mut Session>,
    (prefix, method): (&str, &str),
    payload: Value,
    pending: PendingRpc,
    sink: &EventSink,
) {
    let sent =
        session.is_some_and(|s| s.call_rpc(prefix, method, payload, Some(pending.clone())).is_ok());
    if !sent && let Some(event) = pending.awaited_failure(SendFailure::NotSent) {
        sink.emit(event);
    }
}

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
                | Self::PullRequestFilesViewed { .. }
                | Self::PullRequestReviewGuide { .. }
                | Self::PullRequestArtifacts { .. }
                | Self::Issues { .. }
                | Self::IssueDetail { .. }
                | Self::IssueLinkedThreads { .. }
                | Self::UsageSummary { .. }
                | Self::StatusBarUsage
                | Self::ProviderLimits
                | Self::WrappedHistory
                | Self::HostResources
                | Self::GetTurnItem { .. }
                | Self::PeerLinks
                | Self::ListGuestShares
                | Self::OlderSettledThreads { .. }
                | Self::SearchThread { .. }
                | Self::ThreadHandoffOptions { .. }
                | Self::CheckServerRelease { .. }
                | Self::DatabaseStorage
                | Self::LoadAgentTools { .. }
                | Self::ListScheduledTaskWebhookDeliveries { .. }
                | Self::GetScheduledTaskWebhookDelivery { .. }
                | Self::LoadWorkflowDefinitions
        ) || self.changes_something()
    }

    /// Whether the user has to hear that it may have gone through, even after leaving the server.
    fn changes_something(&self) -> bool {
        matches!(
            self,
            Self::PullRequestAction { .. }
                | Self::SetPullRequestFilesViewed { .. }
                | Self::IssueAction { .. }
                | Self::ThreadIssueLink { .. }
                | Self::SaveScheduledTask
                | Self::RunScheduledTask { .. }
                | Self::RotateScheduledTaskWebhookToken { .. }
                | Self::AnswerWorkflowQuestion { .. }
                | Self::SaveWorkflowDefinition { .. }
                | Self::DeleteWorkflowDefinition { .. }
                | Self::GuestShareCreated { .. }
                | Self::CloseGuestShare { .. }
                | Self::MoveThreadWorkspace { .. }
                | Self::StartThreadHandoff { .. }
                | Self::CancelThreadHandoff { .. }
                | Self::AdoptThreadHandoff { .. }
                | Self::UpdateServerSettings { .. }
                | Self::UpdateProvider { .. }
                | Self::ProviderAuthStart { .. }
                | Self::ProviderAuthCancel { .. }
                | Self::ProviderAuthLogout { .. }
                | Self::UpdateServer { .. }
                | Self::RunStorageCleanup
                | Self::ReclaimDatabaseSpace
                | Self::SetThreadToolOverrides { .. }
                | Self::ForceStop { .. }
                | Self::LinkPeerEnvironment { .. }
                | Self::UnlinkPeerEnvironment { .. }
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
            Self::IssueAction { key, .. } => ClientEvent::IssueActionFailed {
                key,
                error: failure.say(
                    "The issue couldn’t be updated.",
                    "nothing was changed on the issue",
                    "the server confirmed the change. Refresh the issue before trying again",
                ),
            },
            Self::IssueLinkedThreads { key } => ClientEvent::IssueLinkedThreadsLoaded {
                key,
                result: Err(could_not_load("Linked threads")),
            },
            Self::ThreadIssueLink { thread_id, linked } => ClientEvent::ThreadIssueLinkFinished {
                thread_id,
                linked,
                result: Err(failure.say(
                    if linked {
                        "Could not link the thread to this issue."
                    } else {
                        "Could not unlink the thread from this issue."
                    },
                    "nothing changed",
                    "the server confirmed the change",
                )),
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
            Self::PullRequestFilesViewed {
                key,
                head_generation,
            } => ClientEvent::PullRequestFilesViewedLoaded {
                key,
                head_generation,
                result: Err(could_not_load("Viewed file states")),
            },
            Self::SetPullRequestFilesViewed {
                key,
                head_generation,
                files,
            } => ClientEvent::PullRequestFilesViewedSaved {
                key,
                head_generation,
                files,
                result: Err(failure.say(
                    "Could not save viewed file state.",
                    "nothing changed",
                    "the server confirmed it",
                )),
            },
            Self::PullRequestReviewGuide {
                key,
                head_generation,
            } => ClientEvent::PullRequestReviewGuideLoaded {
                key,
                head_generation,
                result: Err(could_not_load("Review guide")),
            },
            Self::PullRequestArtifacts {
                key,
                page,
                head_generation,
            } => ClientEvent::PullRequestArtifactsLoaded {
                key,
                page,
                head_generation,
                result: Err(could_not_load("Pull request artifacts")),
            },
            Self::UsageSummary { recap_id: Some(id), .. } => {
                ClientEvent::RecapUsageLoaded { id, summary: None }
            }
            Self::UsageSummary { recap_id: None, bounds } => {
                ClientEvent::UsageSummaryFailed { bounds, error: could_not_load("Usage") }
            }
            Self::StatusBarUsage => ClientEvent::StatusBarUsageLoaded(None),
            Self::ProviderLimits => {
                ClientEvent::ProviderLimitsRefreshed(Err(could_not_load("Limits")))
            }
            Self::WrappedHistory => {
                ClientEvent::WrappedHistoryLoaded(Err(could_not_load("Year in review")))
            }
            Self::HostResources => ClientEvent::HostResourcesLoaded(None),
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
            Self::RotateScheduledTaskWebhookToken { id } => {
                ClientEvent::ScheduledTaskWebhookTokenRotated {
                    id,
                    result: Err(failure.say(
                        "The webhook token couldn’t be rotated.",
                        "the webhook token wasn’t rotated",
                        "the server confirmed rotating the webhook token",
                    )),
                }
            }
            Self::ListScheduledTaskWebhookDeliveries { id } => {
                ClientEvent::ScheduledTaskWebhookDeliveriesLoaded {
                    id,
                    result: Err(could_not_load("Webhook deliveries")),
                }
            }
            Self::GetScheduledTaskWebhookDelivery { id, delivery_id } => {
                ClientEvent::ScheduledTaskWebhookDeliveryLoaded {
                    id,
                    delivery_id,
                    result: Err(could_not_load("Webhook delivery")),
                }
            }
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
            Self::LoadWorkflowDefinitions => {
                ClientEvent::WorkflowDefinitionsLoaded(Err(could_not_load("Workflow definitions")))
            }
            Self::SaveWorkflowDefinition { name } => ClientEvent::WorkflowDefinitionSaved {
                name,
                result: Err(failure.say(
                    "The workflow definition couldn’t be saved.",
                    "the file wasn’t saved",
                    "the server confirmed saving the workflow definition",
                )),
            },
            Self::DeleteWorkflowDefinition { name } => ClientEvent::WorkflowDefinitionDeleted {
                name,
                result: Err(failure.say(
                    "The workflow definition couldn’t be deleted.",
                    "the file wasn’t deleted",
                    "the server confirmed deleting the workflow definition",
                )),
            },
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
            Self::ListGuestShares => {
                ClientEvent::GuestSharesLoaded(Err(could_not_load("Shared threads")))
            }
            Self::OlderSettledThreads { .. } => {
                ClientEvent::OlderSettledThreadsFailed(could_not_load("Older settled threads"))
            }
            Self::SearchThread {
                request_id,
                thread_id,
                query,
            } => ClientEvent::ThreadInFindResult {
                request_id,
                thread_id,
                query,
                result: Err(could_not_load("Thread search")),
            },
            Self::MoveThreadWorkspace {
                thread_id,
                destination_label,
            } => ClientEvent::ThreadWorkspaceMoved {
                thread_id,
                destination_label,
                result: Err(failure.say(
                    "Could not change the workspace.",
                    "the thread wasn’t moved",
                    "the server confirmed the move. Refresh before trying again",
                )),
            },
            Self::ThreadHandoffOptions { thread_id } => ClientEvent::ThreadHandoffOptionsLoaded {
                thread_id,
                result: Err(could_not_load("Linked machines")),
            },
            Self::StartThreadHandoff { thread_id } => ClientEvent::ThreadHandoffStarted {
                thread_id,
                result: Err(failure.say(
                    "Could not move the thread.",
                    "the move wasn’t started",
                    "the server confirmed the move. Check the thread before trying again",
                )),
            },
            Self::CancelThreadHandoff { thread_id } => ClientEvent::ThreadHandoffCancelled {
                thread_id,
                result: Err(failure.say(
                    "Could not cancel the move.",
                    "the move wasn’t cancelled",
                    "the server confirmed cancelling the move",
                )),
            },
            Self::AdoptThreadHandoff { thread_id } => ClientEvent::ThreadHandoffAdopted {
                thread_id,
                result: Err(failure.say(
                    "Could not make it a normal thread.",
                    "nothing changed",
                    "the server confirmed it",
                )),
            },
            Self::UpdateServerSettings { .. } => ClientEvent::ServerSettingsUpdated {
                result: Err(failure.say(
                    "Could not save host settings.",
                    "the setting wasn’t saved",
                    "the server confirmed saving the setting",
                )),
            },
            Self::UpdateProvider { instance_id } => ClientEvent::ProviderUpdateFinished {
                instance_id,
                result: Err(failure.say(
                    "Could not update the provider.",
                    "the update didn’t start",
                    "the server confirmed the provider update",
                )),
            },
            Self::ProviderAuthStart { instance_id } => ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result: Err(failure.say(
                    "Could not start sign-in.",
                    "sign-in didn’t start",
                    "the server confirmed sign-in",
                )),
            },
            Self::ProviderAuthCancel { instance_id } => ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result: Err(failure.say(
                    "Could not cancel sign-in.",
                    "sign-in wasn’t cancelled",
                    "the server confirmed cancelling sign-in",
                )),
            },
            Self::ProviderAuthLogout { instance_id } => ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result: Err(failure.say(
                    "Could not sign out of the provider.",
                    "you weren’t signed out",
                    "the server confirmed signing out",
                )),
            },
            Self::CheckServerRelease { spec } => ClientEvent::ServerReleaseChecked {
                spec,
                result: Err(could_not_load("Server release info")),
            },
            Self::UpdateServer { .. } => ClientEvent::ServerSelfUpdateStarted {
                result: Err(failure.say(
                    "Could not update the server.",
                    "the server update didn’t start",
                    "the server started updating",
                )),
            },
            Self::RunStorageCleanup => ClientEvent::StorageCleanupFinished(Err(failure.say(
                "Could not run storage cleanup.",
                "storage cleanup didn’t run",
                "the server finished cleaning up storage",
            ))),
            Self::DatabaseStorage => {
                ClientEvent::DatabaseStorageLoaded(Err(could_not_load("Database storage status")))
            }
            Self::ReclaimDatabaseSpace => ClientEvent::DatabaseSpaceReclaimed(Err(failure.say(
                "Could not reclaim database space.",
                "the database wasn’t compacted",
                "the server finished compacting the database",
            ))),
            Self::LoadAgentTools { thread_id } => ClientEvent::AgentToolsLoaded {
                thread_id,
                result: Err(could_not_load("Thread tools")),
            },
            Self::SetThreadToolOverrides { thread_id } => {
                ClientEvent::ThreadToolOverridesUpdated {
                    thread_id,
                    result: Err(failure.say(
                        "Could not update thread tools.",
                        "nothing changed",
                        "the server confirmed the tool change",
                    )),
                }
            }
            Self::PeerLinks => ClientEvent::PeerLinksFailed(could_not_load("Linked environments")),
            Self::LinkPeerEnvironment { request_id } => ClientEvent::PeerLinkCreated {
                request_id,
                result: Err(failure.say(
                    "Could not link environment.",
                    "the environment wasn’t linked",
                    "the server confirmed the link. Refresh linked environments before trying again",
                )),
            },
            Self::UnlinkPeerEnvironment { environment_id } => ClientEvent::PeerLinkRemoved {
                environment_id,
                result: Err(failure.say(
                    "Could not unlink environment.",
                    "the environment link wasn’t removed",
                    "the server confirmed removing the link. Refresh linked environments before trying again",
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

    /// Drains all non-outbox `pending_rpcs` after a socket drop so large in-flight payloads (such
    /// as `CreateAttachmentUploadUrl { bytes }`) and UI loading spinners are never orphaned.
    pub(super) fn drain_orphaned_rpcs(&mut self) {
        let mut keys: Vec<String> = self
            .pending_rpcs
            .keys()
            .filter(|id| !self.outbox.has_sent(id))
            .cloned()
            .collect();
        keys.sort();
        for id in keys {
            let Some(rpc) = self.pending_rpcs.remove(&id) else {
                continue;
            };
            let coalesced = self.clear_in_flight_read(&id);
            for rpc in std::iter::once(rpc).chain(coalesced) {
                let event = match rpc {
                    PendingRpc::CreateAttachmentUploadUrl { local_id, .. } => {
                        Some(ClientEvent::AttachmentUploadFailed {
                            local_id,
                            error: "The connection dropped before the attachment upload could start."
                                .to_owned(),
                        })
                    }
                    PendingRpc::CreateAssetUrl { cache_key } => {
                        Some(ClientEvent::AssetImageFailed {
                            cache_key,
                            error: "The connection dropped before the image loaded.".to_owned(),
                        })
                    }
                    PendingRpc::CreateAssetHtmlUrl { attachment_id } => {
                        Some(ClientEvent::AssetHtmlFailed {
                            attachment_id,
                            error: "The connection dropped before the HTML artifact loaded."
                                .to_owned(),
                        })
                    }
                    PendingRpc::GetThreadDiff { thread_id }
                    | PendingRpc::ReviewDiffPreview { thread_id, .. } => {
                        Some(ClientEvent::ThreadDiffFailed {
                            thread_id,
                            error: "The connection dropped before the changes loaded.".to_owned(),
                        })
                    }
                    PendingRpc::ScopedDiff { thread_id, scope } => {
                        Some(ClientEvent::ScopedDiffFinished {
                            thread_id,
                            scope,
                            result: Err(
                                "The connection dropped before the changes loaded.".to_owned()
                            ),
                        })
                    }
                    PendingRpc::VcsMutated { cwd, .. } => Some(ClientEvent::VcsActionFinished {
                        cwd,
                        result: Err(
                            "The connection dropped before the server confirmed the Git action."
                                .to_owned(),
                        ),
                    }),
                    PendingRpc::PullRequestStack { key } => {
                        Some(ClientEvent::PullRequestStackFailed {
                            key,
                            error: "The connection dropped before the stack loaded.".to_owned(),
                        })
                    }
                    PendingRpc::PullRequestPreview { key } => {
                        Some(ClientEvent::PullRequestPreviewFailed { key })
                    }
                    PendingRpc::PullRequestSummary { .. } => None,
                    PendingRpc::BranchCommits { cwd } => {
                        Some(ClientEvent::BranchCommitsFinished {
                            cwd,
                            result: Err(
                                "The connection dropped before the commits loaded.".to_owned()
                            ),
                        })
                    }
                    PendingRpc::OpenBrowserTab { thread_id } => {
                        Some(ClientEvent::BrowserTabOpened {
                            thread_id,
                            result: Err(
                                "The connection dropped before the page opened.".to_owned()
                            ),
                        })
                    }
                    PendingRpc::ListProjectEntries {
                        cwd,
                        directory_path: None,
                    } => Some(ClientEvent::ProjectIndexFailed { cwd }),
                    PendingRpc::ListProjectEntries {
                        cwd,
                        directory_path: Some(directory_path),
                    } => Some(ClientEvent::ProjectFolderFailed {
                        cwd,
                        directory_path,
                    }),
                    PendingRpc::SearchProjectEntries { cwd, query } => {
                        Some(ClientEvent::ProjectEntriesFound {
                            cwd,
                            query,
                            result: Err(
                                "The connection dropped before the search finished.".to_owned()
                            ),
                        })
                    }
                    PendingRpc::SearchThreads { query, origin } => {
                        Some(ClientEvent::ThreadSearchFailed { query, origin })
                    }
                    PendingRpc::ForkThread {
                        source_thread_id,
                        for_pr,
                        prefill,
                        ..
                    } => Some(ClientEvent::ThreadForkFailed {
                        source_thread_id,
                        for_pr,
                        prefill,
                        error: "The connection dropped before the server confirmed the fork."
                            .to_owned(),
                    }),
                    PendingRpc::EnsureScratchProject { request_id } => {
                        Some(ClientEvent::ScratchProjectResolved {
                            request_id,
                            result: Err(
                                "The connection dropped before the scratch folder opened."
                                    .to_owned(),
                            ),
                        })
                    }
                    PendingRpc::ProjectCreated {
                        project_id,
                        title,
                        workspace_root,
                    } => Some(ClientEvent::ProjectCreated {
                        project_id,
                        title,
                        workspace_root,
                        result: Err(
                            "The connection dropped before the project was added.".to_owned()
                        ),
                    }),
                    PendingRpc::DiscoverSourceControl => {
                        Some(ClientEvent::SourceControlDiscovered(Err(
                            "The connection dropped before provider status loaded.".to_owned(),
                        )))
                    }
                    PendingRpc::CreateNewProject {
                        request_id,
                        name,
                        publish_provider,
                        publish_owner,
                    } => Some(ClientEvent::NewProjectCreated {
                        request_id,
                        name,
                        publish_provider,
                        publish_owner,
                        result: Err(
                            "The connection dropped before the project was created.".to_owned()
                        ),
                    }),
                    PendingRpc::PublishSourceControlRepository { provider } => {
                        Some(ClientEvent::RepositoryPublished {
                            provider,
                            result: Err(
                                "The connection dropped before the repository was published."
                                    .to_owned(),
                            ),
                        })
                    }
                    PendingRpc::LookupSourceControlRepository {
                        request_id,
                        provider,
                    } => Some(ClientEvent::RepositoryLookedUp {
                        request_id,
                        provider,
                        result: Err(
                            "The connection dropped before repository lookup finished.".to_owned()
                        ),
                    }),
                    PendingRpc::StartProjectClone { request_id } => {
                        Some(ClientEvent::ProjectCloneStarted {
                            request_id,
                            result: Err(
                                "The connection dropped before cloning started.".to_owned()
                            ),
                        })
                    }
                    _ => None,
                };
                if let Some(event) = event {
                    self.outbox.report(event);
                }
            }
        }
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
            let primary = self.pending_rpcs.remove(&id);
            let coalesced = self.clear_in_flight_read(&id);
            for rpc in primary.into_iter().chain(coalesced) {
                if let Some(event) = rpc.awaited_failure(SendFailure::Unconfirmed) {
                    self.outbox.report(event);
                }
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

/// Sends an awaited read request, coalescing onto an identical in-flight read when one exists.
pub(super) fn request_deduped(
    session: Option<&mut Session>,
    (prefix, method): (&str, &str),
    payload: Value,
    pending: PendingRpc,
    sink: &EventSink,
) {
    let sent = session
        .is_some_and(|s| s.call_deduped_read(prefix, method, payload, pending.clone()).is_ok());
    if !sent && let Some(event) = pending.awaited_failure(SendFailure::NotSent) {
        sink.emit(event);
    }
}

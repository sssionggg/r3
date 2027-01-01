#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::protocol::{
    AgentToolsList, ArchivedShellSnapshot, AuthAccessSnapshot, AuthClientSession, AuthPairingLink,
    BrowserNews, BrowserTab, BrowserTabList, CommandOutputFrame, DatabaseStorageStatus, DiffScope,
    FilesystemBrowseErrorInfo, FilesystemBrowseResult, ForceStopOutcome, GitActionEnd,
    GuestShareListResult, GuestShareResult, HostPressure, HostResourcesSnapshot, IssueDetail,
    IssueLinkedThreadsResult,
    IssueListResult, LocalSite,
    MergeOutcome, OlderSettledThreadsPage, PeerLinkSummary, ProjectCloneStartResult,
    ProjectCreateNewResult, ProjectEntriesResult, ProjectFileReadResult,
    ProjectSearchContentsResult, ProjectShell, PromptSuggestion, ProviderAuthState,
    PullRequestActionSummary,
    PullRequestActivity, PullRequestArtifacts, PullRequestChecks, PullRequestDetail,
    PullRequestEntry, PullRequestFilesViewedResult, PullRequestListResult, PullRequestPreview,
    PullRequestRefresh, PullRequestReviewGuideResult, PullRequestStack,
    RpcAckEnvelope, RunStopChange, ScheduledTaskGetWebhookDeliveryResult,
    ScheduledTaskListResult, ScheduledTaskListWebhookDeliveriesResult, SearchThreadsResult,
    ServerConfigSnapshot, ServerNpmRelease, ServerProvider, ServerSelfUpdateResult, ShellSnapshot,
    SourceControlDiscoveryResult, SourceControlRepositoryInfo, StorageCleanupReport,
    TerminalListNews, ThreadDetailSnapshot, ThreadDiffResponse, ThreadHandoff,
    ThreadHandoffOptionsResult, ThreadProjection, ThreadSearchInThreadResult, ThreadShell,
    TimelineItem, TurnItemDetail, UsageSummary, VcsListRefsResult, VcsStatus,
    WorkflowDefinitionChangeResult, WorkflowDefinitionFiles, WorkflowRunsSnapshot,
    WorktreeSetupSnapshot, WrappedHistory, apply_discovery_update_json, apply_server_provider_check_stamps_json,
    apply_server_provider_deltas_json, expand_compact_server_config, expand_shell_wire_value,
    expand_snapshot_unchanged_config_json, parse_iso8601_utc_ms, redact_sensitive_text,
    resolve_ack_window,
};
use crate::storage::save_cached_server_config;

use super::http::{
    apply_http_auth, build_fresh_http_agent, build_fresh_upload_agent, fetch_thread, now_epoch_ms,
    read_http_error,
};
use super::outbox::SendFailure;
use super::worker::load_and_subscribe_thread;
use super::{
    ClientEvent, ComposerKind, EventSink, FileSaveFailure, MessageDraft, PendingRpc, Session,
    emit_thread_projection, file_save,
};

pub(super) fn handle_ws_message(session: &mut Session, text: &str, sink: &EventSink) {
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let envelopes: Vec<Value> = match parsed {
        Value::Array(items) => items,
        other => vec![other],
    };

    for mut env in envelopes {
        let Some(tag) = env.get("_tag").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };
        let req_id = env
            .get("requestId")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_default();

        match tag.as_str() {
            "Chunk" => {
                if !req_id.is_empty() && session.should_send_ack(&req_id) {
                    let _ = session.send_ws_json(&RpcAckEnvelope::new(&req_id));
                }
                let Some(values) = env.get_mut("values").and_then(Value::as_array_mut) else {
                    continue;
                };
                let values = std::mem::take(values);
                if session.config_sub_id.as_deref() == Some(req_id.as_str()) {
                    for val in values {
                        handle_server_config_stream_item(session, val, sink);
                    }
                } else if session.shell_sub_id.as_deref() == Some(req_id.as_str()) {
                    for val in values {
                        handle_shell_stream_item(session, val, sink);
                    }
                } else if session.thread_sub_id.as_deref() == Some(req_id.as_str()) {
                    let thread_id = session.subscribed_thread_id.clone().unwrap_or_default();
                    for val in values {
                        handle_thread_stream_item(session, &thread_id, val, sink);
                    }
                } else if let Some(side_tid) = session.side_thread_subs.get(&req_id).cloned() {
                    for val in values {
                        handle_thread_stream_item(session, &side_tid, val, sink);
                    }
                } else if let Some(item_id) = session.watched_item(&req_id) {
                    for frame in values.iter().filter_map(CommandOutputFrame::from_wire) {
                        sink.emit(ClientEvent::CommandOutputArrived {
                            item_id: item_id.clone(),
                            frame,
                        });
                    }
                } else if session.terminal_sub_id.as_deref() == Some(req_id.as_str()) {
                    let (tid, term_id) = session.terminal_target.clone().unwrap_or_default();
                    for val in &values {
                        handle_terminal_stream_item(&tid, &term_id, val, sink);
                    }
                } else if session.terminals_sub_id.as_deref() == Some(req_id.as_str()) {
                    let news = values.iter().filter_map(TerminalListNews::from_wire).collect();
                    sink.emit(ClientEvent::TerminalsListed(news));
                } else if session.browser_tabs_sub_id.as_deref() == Some(req_id.as_str()) {
                    let news = values.iter().filter_map(BrowserNews::from_wire).collect();
                    sink.emit(ClientEvent::BrowserTabsChanged(news));
                } else if session.local_sites_sub_id.as_deref() == Some(req_id.as_str()) {
                    if let Some(sites) = values.last().and_then(LocalSite::list_from_wire) {
                        sink.emit(ClientEvent::LocalSites(sites));
                    }
                } else if session.auth_access_sub_id.as_deref() == Some(req_id.as_str()) {
                    for val in values {
                        handle_auth_access_stream_item(val, sink);
                    }
                } else if session.workflows_sub_id.as_deref() == Some(req_id.as_str()) {
                    for val in values {
                        let event = match serde_json::from_value::<WorkflowRunsSnapshot>(val) {
                            Ok(snap) => ClientEvent::WorkflowsLoaded(snap),
                            Err(err) => ClientEvent::WorkflowsFailed(format!(
                                "Invalid workflow list: {err}"
                            )),
                        };
                        sink.emit(event);
                    }
                } else if session.scheduled_tasks_sub_id.as_deref() == Some(req_id.as_str()) {
                    for val in values {
                        let event = match serde_json::from_value::<ScheduledTaskListResult>(val) {
                            Ok(res) => ClientEvent::ScheduledTasksLoaded(res),
                            Err(err) => ClientEvent::ScheduledTasksFailed(format!(
                                "Invalid task list: {err}"
                            )),
                        };
                        sink.emit(event);
                    }
                } else if let Some(watched) = session.repo_of_stream(&req_id) {
                    let cwd = watched.cwd.clone();
                    let mut refs_moved = false;
                    let mut latest = None;
                    for update in values.iter().filter_map(|val| watched.feed.apply(val)) {
                        refs_moved |= update.refs_moved;
                        latest = Some(update.status);
                    }
                    if refs_moved {
                        session.list_vcs_refs(&cwd);
                    }
                    if let Some(status) = latest {
                        sink.emit(ClientEvent::VcsStatusLoaded {
                            cwd,
                            status: Box::new(status),
                        });
                    }
                } else if session.pr_refresh_sub_id.as_deref() == Some(req_id.as_str()) {
                    for refresh in values.iter().filter_map(PullRequestRefresh::from_wire) {
                        let news = refresh.since(session.last_pr_refresh.as_ref());
                        session.last_pr_refresh = Some(refresh);
                        if let Some(news) = news {
                            sink.emit(ClientEvent::PullRequestsChanged(Box::new(news)));
                        }
                    }
                } else if let Some(PendingRpc::VcsMutated { message, left_on, .. }) =
                    session.pending_rpcs.get_mut(&req_id)
                {
                    for end in values.iter().filter_map(GitActionEnd::from_wire) {
                        match end {
                            GitActionEnd::Done(what) => *message = what,
                            GitActionEnd::FailedOnNewBranch(branch) => *left_on = Some(branch),
                        }
                    }
                } else if session.worktree_setup_sub_id.as_deref() == Some(req_id.as_str()) {
                    let wt_tid = session.worktree_setup_thread_id.clone().unwrap_or_default();
                    for val in values {
                        let snap = if val.is_null() {
                            None
                        } else {
                            serde_json::from_value::<WorktreeSetupSnapshot>(val).ok()
                        };
                        let resolved_tid = snap
                            .as_ref()
                            .map(|s| s.thread_id.clone())
                            .filter(|id| !id.is_empty())
                            .unwrap_or_else(|| wt_tid.clone());
                        if !resolved_tid.is_empty() {
                            sink.emit(ClientEvent::WorktreeSetupUpdated {
                                thread_id: resolved_tid,
                                snapshot: snap.map(Box::new),
                            });
                        }
                    }
                } else if session.prompt_suggestion_sub_id.as_deref() == Some(req_id.as_str())
                    && let Some(ps_tid) = session.prompt_suggestion_thread_id.clone()
                {
                    for val in values {
                        let suggestion = if val.is_null() {
                            None
                        } else {
                            serde_json::from_value::<PromptSuggestion>(val)
                                .ok()
                                .filter(|s| !s.text.trim().is_empty())
                        };
                        sink.emit(ClientEvent::PromptSuggestionUpdated {
                            thread_id: ps_tid.clone(),
                            suggestion,
                        });
                    }
                } else if let Some(auth_iid) = session
                    .provider_auth_instance_for_stream(&req_id)
                    .map(str::to_owned)
                {
                    let mut should_unsub = false;
                    for val in values {
                        if let Ok(state) = serde_json::from_value::<ProviderAuthState>(val) {
                            if !state.is_active() {
                                should_unsub = true;
                            }
                            sink.emit(ClientEvent::ProviderAuthStateLoaded {
                                instance_id: auth_iid.clone(),
                                result: Ok(Box::new(state)),
                            });
                        }
                    }
                    if should_unsub {
                        session.unsubscribe_provider_auth(&auth_iid);
                    }
                }
            }
            "Exit" => {
                session.clear_stream_tracking(&req_id);
                let was_interrupted = session.interrupted_req_ids.remove(&req_id);
                let pending = session.pending_rpcs.remove(&req_id);
                let coalesced = session.clear_in_flight_read(&req_id);
                session.outbox.settle(&req_id);
                let was_config_sub = session.config_sub_id.as_deref() == Some(req_id.as_str());
                if was_config_sub {
                    session.config_sub_id = None;
                }
                let was_shell_sub = session.shell_sub_id.as_deref() == Some(req_id.as_str());
                if was_shell_sub {
                    session.shell_sub_id = None;
                }
                let was_terminal_sub = session.terminal_sub_id.as_deref() == Some(req_id.as_str());
                if was_terminal_sub {
                    session.terminal_sub_id = None;
                }
                let watched_item = session.watched_item(&req_id);
                if let Some(item_id) = &watched_item {
                    session.watched_commands.remove(item_id);
                }
                if session.prompt_suggestion_sub_id.as_deref() == Some(req_id.as_str()) {
                    session.prompt_suggestion_sub_id = None;
                    let ended_tid = session.prompt_suggestion_thread_id.take();
                    if !was_interrupted
                        && let Some(thread_id) = ended_tid
                    {
                        sink.emit(ClientEvent::PromptSuggestionStreamEnded { thread_id });
                    }
                    continue;
                }
                if session.end_quiet_feed(&req_id) {
                    continue;
                }
                let Some(exit) = env.get_mut("exit") else {
                    continue;
                };
                if let Some(item_id) = watched_item
                    && exit.get("_tag").and_then(Value::as_str) == Some("Failure")
                {
                    sink.emit(ClientEvent::CommandOutputFailed {
                        item_id,
                        error: failure_text(exit, "Could not load the output."),
                    });
                    continue;
                }
                match exit.get("_tag").and_then(Value::as_str) {
                    Some("Success") => {
                        let val = exit.get_mut("value").map(Value::take).unwrap_or(Value::Null);
                        if was_config_sub && !session.config_received_initial {
                            // Legacy server or mock endpoint closed `subscribeServerConfig`
                            // without sending a snapshot; fall back cleanly to `server.getConfig`.
                            let _ = session.call_rpc(
                                "cfg",
                                "server.getConfig",
                                json!({}),
                                Some(PendingRpc::ServerGetConfig),
                            );
                        }
                        if was_shell_sub
                            && !was_interrupted
                            && !session.needs_shell_http_refresh
                            && !session.shell_http_in_flight
                            && !session.shell_resub_attempted
                        {
                            // Unexpected clean exit of the live shell stream (without `snapshot-required`).
                            session.shell_resub_attempted = true;
                            if session.shell_received_initial {
                                let _ = session.subscribe_shell();
                            } else {
                                let _ = session.subscribe_shell_full();
                            }
                        }
                        if let Some(p) = pending {
                            if coalesced.is_empty() {
                                handle_rpc_success(session, p, val, sink);
                            } else {
                                handle_rpc_success(session, p, val.clone(), sink);
                                for extra in coalesced {
                                    handle_rpc_success(session, extra, val.clone(), sink);
                                }
                            }
                        }
                    }
                    Some("Failure") => {
                        if was_shell_sub
                            && !was_interrupted
                            && !session.needs_shell_http_refresh
                            && !session.shell_http_in_flight
                        {
                            if !session.shell_resub_attempted {
                                session.shell_resub_attempted = true;
                                if session.shell_received_initial {
                                    let _ = session.subscribe_shell();
                                } else {
                                    let _ = session.subscribe_shell_full();
                                }
                            } else {
                                session.abandon_socket();
                                sink.emit(ClientEvent::WsStatus(false));
                            }
                            continue;
                        }
                        handle_rpc_failure(
                            session,
                            &req_id,
                            was_interrupted,
                            pending,
                            exit,
                            was_config_sub,
                            was_terminal_sub,
                            sink,
                        );
                        for extra in coalesced {
                            handle_rpc_failure(
                                session,
                                &req_id,
                                was_interrupted,
                                Some(extra),
                                exit,
                                false,
                                false,
                                sink,
                            );
                        }
                    }
                    _ => {}
                }
            }
            "Pong" => {}
            _ => {}
        }
    }
}

fn failure_text(exit: &Value, fallback: &str) -> String {
    let raw = extract_rpc_failure_detail(exit).unwrap_or_else(|| fallback.to_owned());
    redact_sensitive_text(&raw)
}

#[allow(clippy::too_many_arguments)]
fn handle_rpc_failure(
    session: &mut Session,
    req_id: &str,
    was_interrupted: bool,
    pending: Option<PendingRpc>,
    exit: &Value,
    was_config_sub: bool,
    was_terminal_sub: bool,
    sink: &EventSink,
) {
    if was_terminal_sub
        && !was_interrupted
        && let Some((thread_id, terminal_id)) = session.terminal_target.clone()
    {
        // The error itself is reported below.
        sink.emit(ClientEvent::TerminalStatus {
            thread_id,
            terminal_id,
            status: "closed".to_owned(),
        });
    }
    if was_config_sub && !was_interrupted && !session.config_received_initial {
        let _ = session.call_rpc(
            "cfg",
            "server.getConfig",
            json!({}),
            Some(PendingRpc::ServerGetConfig),
        );
        return;
    }
    let is_sub = |id: &Option<String>| id.as_deref() == Some(req_id);
    let feed_failed = if is_sub(&session.workflows_sub_id) {
        session.workflows_sub_id = None;
        Some(ClientEvent::WorkflowsFailed as fn(String) -> ClientEvent)
    } else if is_sub(&session.scheduled_tasks_sub_id) {
        session.scheduled_tasks_sub_id = None;
        Some(ClientEvent::ScheduledTasksFailed as fn(String) -> ClientEvent)
    } else {
        None
    };
    if let Some(failed) = feed_failed {
        sink.emit(failed(failure_text(
            exit,
            "The server stopped sending this list.",
        )));
        return;
    }
    match pending {
        Some(PendingRpc::ServerProbe { .. }) => {
            // Wake probe failed on an otherwise live socket: treat as stale transport.
            session.wake_probe_deadline = None;
        }
        Some(PendingRpc::RuntimeResponse(key)) => {
            sink.emit(ClientEvent::RuntimeResponseFinished {
                key,
                result: Err(failure_text(exit, "The server rejected the response")),
            });
        }
        Some(PendingRpc::EnsureScratchProject { request_id }) => {
            sink.emit(ClientEvent::ScratchProjectResolved {
                request_id,
                result: Err(failure_text(
                    exit,
                    "Could not open a scratch folder on this server.",
                )),
            });
        }
        Some(PendingRpc::ProjectCreated {
            project_id,
            title,
            workspace_root,
        }) => {
            let fallback = format!("Could not add project \"{title}\".");
            sink.emit(ClientEvent::ProjectCreated {
                project_id,
                title,
                workspace_root,
                result: Err(failure_text(exit, &fallback)),
            });
        }
        Some(PendingRpc::DiscoverSourceControl) => {
            sink.emit(ClientEvent::SourceControlDiscovered(Err(failure_text(
                exit,
                "Provider status unavailable.",
            ))));
        }
        Some(PendingRpc::BrowseFilesystem { request_id }) => {
            sink.emit(ClientEvent::FilesystemBrowsed {
                request_id,
                result: Err(extract_filesystem_browse_error(exit)),
            });
        }
        Some(PendingRpc::CreateNewProject {
            request_id,
            name,
            publish_provider,
            publish_owner,
        }) => {
            sink.emit(ClientEvent::NewProjectCreated {
                request_id,
                name,
                publish_provider,
                publish_owner,
                result: Err(failure_text(exit, "Could not create the project.")),
            });
        }
        Some(PendingRpc::PublishSourceControlRepository { provider }) => {
            sink.emit(ClientEvent::RepositoryPublished {
                provider,
                result: Err(failure_text(exit, "Could not publish the repository.")),
            });
        }
        Some(PendingRpc::LookupSourceControlRepository {
            request_id,
            provider,
        }) => {
            sink.emit(ClientEvent::RepositoryLookedUp {
                request_id,
                provider,
                result: Err(failure_text(exit, "Repository lookup failed.")),
            });
        }
        Some(PendingRpc::StartProjectClone { request_id }) => {
            sink.emit(ClientEvent::ProjectCloneStarted {
                request_id,
                result: Err(failure_text(exit, "Could not start cloning repository.")),
            });
        }
        Some(PendingRpc::CreateAttachmentUploadUrl { local_id, .. }) => {
            sink.emit(ClientEvent::AttachmentUploadFailed {
                local_id,
                error: failure_text(exit, "Attachment upload could not start"),
            });
        }
        Some(PendingRpc::PullRequestInvalidate { detail_only_key }) => {
            // Older servers may not implement `pullRequests.invalidate`; continue
            // with the fresh read regardless so Refresh always responds.
            sink.emit(ClientEvent::PullRequestsInvalidated { detail_only_key });
        }
        Some(PendingRpc::ForceStop { thread_id }) => {
            sink.emit(ClientEvent::ForceStopFinished {
                thread_id,
                result: Err(failure_text(exit, "The server refused.")),
            });
        }
        Some(PendingRpc::ThreadChange { command_id }) => {
            sink.emit(ClientEvent::ThreadChangeFinished {
                command_id,
                result: Err(failure_text(exit, "The server refused.")),
            });
        }
        Some(PendingRpc::GetTurnItem { item_id }) => {
            sink.emit(ClientEvent::TurnItemLoaded {
                item_id,
                result: Err(failure_text(exit, "The server didn’t answer.")),
            });
        }
        Some(PendingRpc::ScopedDiff { thread_id, scope }) => {
            sink.emit(ClientEvent::ScopedDiffFinished {
                thread_id,
                scope,
                result: Err(failure_text(exit, "Could not load the changes.")),
            });
        }
        Some(PendingRpc::SearchProjectEntries { cwd, query }) => {
            sink.emit(ClientEvent::ProjectEntriesFound {
                cwd,
                query,
                result: Err(failure_text(exit, "Could not look for files.")),
            });
        }
        Some(PendingRpc::ListProjectEntries { cwd, directory_path: None }) => {
            sink.emit(ClientEvent::ProjectIndexFailed { cwd });
            if !was_interrupted
                && let Some(detail) = extract_rpc_failure_detail(exit)
            {
                sink.emit(ClientEvent::Error(redact_sensitive_text(&detail)));
            }
        }
        Some(PendingRpc::BrowserTabs { .. }) => {}
        Some(PendingRpc::OpenBrowserTab { thread_id }) => {
            sink.emit(ClientEvent::BrowserTabOpened {
                thread_id,
                result: Err(failure_text(exit, "Could not open the page.")),
            });
        }
        Some(PendingRpc::BranchCommits { cwd }) => {
            sink.emit(ClientEvent::BranchCommitsFinished {
                cwd,
                result: Err(failure_text(exit, "Could not list the commits.")),
            });
        }
        Some(
            PendingRpc::GetThreadDiff { thread_id }
            | PendingRpc::ReviewDiffPreview { thread_id, .. },
        ) => {
            sink.emit(ClientEvent::ThreadDiffFailed {
                thread_id,
                error: failure_text(exit, "Could not load the changes."),
            });
        }
        Some(PendingRpc::PullRequestStack { key }) => {
            sink.emit(ClientEvent::PullRequestStackFailed {
                key,
                error: failure_text(exit, "Failed to check pull request stack"),
            });
        }
        Some(PendingRpc::PullRequestPreview { key }) => {
            sink.emit(ClientEvent::PullRequestPreviewFailed { key });
        }
        Some(PendingRpc::PullRequestSummary { .. }) => {}
        Some(PendingRpc::RefreshVcsStatus { cwd }) => {
            sink.emit(ClientEvent::VcsStatusFailed {
                cwd,
                error: failure_text(exit, "Could not read the Git status."),
            });
        }
        Some(PendingRpc::VcsMutated { cwd, left_on, .. }) => {
            // A commit can land before the push after it fails.
            session.refresh_vcs(&cwd);
            let mut error = failure_text(exit, "The Git action failed.");
            if let Some(branch) = left_on {
                error = format!("{error}\nYou are on the new branch {branch} now.");
            }
            sink.emit(ClientEvent::VcsActionFinished { cwd, result: Err(error) });
        }
        Some(PendingRpc::ListProjectEntries {
            cwd,
            directory_path: Some(directory_path),
        }) => {
            sink.emit(ClientEvent::ProjectFolderFailed {
                cwd,
                directory_path,
            });
        }
        Some(PendingRpc::SearchThreads { query }) => {
            sink.emit(ClientEvent::ThreadSearchFailed { query });
        }
        Some(PendingRpc::WriteProjectFile(save)) if file_save::is_changed_on_disk(exit) => {
            sink.emit(ClientEvent::ProjectFileSaveFailed {
                save,
                failure: FileSaveFailure::ChangedOnDisk,
            });
        }
        Some(PendingRpc::ForkThread {
            source_thread_id,
            for_pr,
            prefill,
            ..
        }) => {
            sink.emit(ClientEvent::ThreadForkFailed {
                source_thread_id,
                for_pr,
                prefill,
                error: failure_text(exit, "Could not fork thread."),
            });
        }
        Some(PendingRpc::RegenerateThreadTitle {
            thread_id,
            command_id,
        }) => {
            sink.emit(ClientEvent::ThreadTitleRegenerationFailed {
                thread_id,
                command_id,
                error: failure_text(exit, "Failed to regenerate thread title."),
            });
        }
        Some(PendingRpc::RefreshProviderWorkspaceSnapshot {
            environment_id,
            instance_id,
            cwd,
            fresh,
            token,
        }) => {
            sink.emit(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id,
                instance_id,
                cwd,
                fresh,
                token,
                snapshot: None,
                failed: true,
            });
        }
        Some(PendingRpc::PeerLinks) => {
            sink.emit(ClientEvent::PeerLinksFailed(failure_text(
                exit,
                "Could not load linked environments.",
            )));
        }
        Some(PendingRpc::LinkPeerEnvironment { request_id }) => {
            sink.emit(ClientEvent::PeerLinkCreated {
                request_id,
                result: Err(failure_text(exit, "Could not link environment.")),
            });
        }
        Some(PendingRpc::UnlinkPeerEnvironment { environment_id }) => {
            sink.emit(ClientEvent::PeerLinkRemoved {
                environment_id,
                result: Err(failure_text(exit, "Could not unlink environment.")),
            });
        }
        Some(PendingRpc::CreateAssetUrl { cache_key }) => {
            sink.emit(ClientEvent::AssetImageFailed {
                cache_key,
                error: failure_text(exit, "Could not load image preview."),
            });
        }
        Some(PendingRpc::CreateAssetHtmlUrl { attachment_id }) => {
            sink.emit(ClientEvent::AssetHtmlFailed {
                attachment_id,
                error: failure_text(exit, "Could not fetch HTML artifact URL."),
            });
        }
        // The checks shown stay as they are until the next read; pre-created worktrees and
        // best-effort compatibility commands fail silently.
        Some(
            PendingRpc::ListVcsRefs { .. }
                | PendingRpc::PullRequestChecks { .. }
                | PendingRpc::CreateWorktreeAhead { .. }
                | PendingRpc::SilentCommand,
        ) => {}
        other => {
            if let Some(ref p) = other
                && let Some(event) =
                    p.send_failure(SendFailure::Rejected(extract_rpc_failure_detail(exit)))
            {
                let refused_thread = (extract_rpc_failure_code(exit).as_deref()
                    == Some(crate::protocol::ORCHESTRATION_V2_BACKGROUND_WORK_RUNNING_CODE))
                .then(|| match p {
                    PendingRpc::SendMessage { thread_id, .. }
                    | PendingRpc::EditQueuedRun { thread_id, .. }
                    | PendingRpc::ChangeQueue { thread_id, .. } => Some(thread_id.clone()),
                    PendingRpc::LaunchThread { requested_thread_id, .. } => {
                        requested_thread_id.clone()
                    }
                    _ => None,
                })
                .flatten();
                sink.emit(event);
                if let Some(thread_id) = refused_thread {
                    sink.emit(ClientEvent::BackgroundWorkRefusal { thread_id });
                }
                if let PendingRpc::ChangeQueue { thread_id, .. } = p {
                    // The refusal can mean that the message already left the queue.
                    spawn_thread_snapshot_refresh(session, thread_id, sink);
                }
                return;
            }
            if !was_interrupted
                && let Some(detail) = extract_rpc_failure_detail(exit)
            {
                sink.emit(ClientEvent::Error(redact_sensitive_text(&detail)));
            }
        }
    }
}

fn extract_error_text(val: &Value, keys: &[&str], include_tag: bool) -> Option<String> {
    keys.iter()
        .find_map(|k| {
            val.get(*k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| val.as_str().filter(|s| !s.trim().is_empty()))
        .or_else(|| {
            include_tag
                .then(|| val.get("_tag").and_then(Value::as_str))
                .flatten()
        })
        .map(str::to_owned)
}

/// Extracts a human-readable error message from an Effect RPC `Exit.Failure` payload.
/// Returns `None` when the cause consists solely of `Interrupt` reasons (normal stream teardown
/// when switching threads, projects, or re-subscribing).
pub(super) fn extract_rpc_failure_detail(exit: &Value) -> Option<String> {
    let cause = exit.get("cause")?;
    let reasons: Vec<&Value> = if let Some(arr) = cause.as_array() {
        arr.iter().collect()
    } else if let Some(arr) = cause.get("reasons").and_then(Value::as_array) {
        arr.iter().collect()
    } else if cause.is_object() {
        vec![cause]
    } else {
        Vec::new()
    };

    let mut saw_interrupt = false;
    for reason in &reasons {
        if reason.get("_tag").and_then(Value::as_str) == Some("Interrupt") {
            saw_interrupt = true;
            continue;
        }
        if let Some(msg) = reason
            .get("error")
            .and_then(|v| extract_error_text(v, &["message", "detail", "reason"], true))
            .or_else(|| {
                reason
                    .get("defect")
                    .and_then(|v| extract_error_text(v, &["message", "detail"], false))
            })
        {
            return Some(msg);
        }
    }

    if saw_interrupt {
        return None;
    }

    Some("RPC request failed".to_owned())
}

/// Extracts the machine-readable `code` from an Effect RPC `Exit.Failure` payload, if any
/// (e.g. `OrchestrationV2DispatchCommandError.code == "background_work_running"`).
pub(super) fn extract_rpc_failure_code(exit: &Value) -> Option<String> {
    let cause = exit.get("cause")?;
    let reasons: Vec<&Value> = if let Some(arr) = cause.as_array() {
        arr.iter().collect()
    } else if let Some(arr) = cause.get("reasons").and_then(Value::as_array) {
        arr.iter().collect()
    } else if cause.is_object() {
        vec![cause]
    } else {
        Vec::new()
    };
    for reason in reasons {
        if let Some(code) = reason
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Some(code.to_owned());
        }
    }
    None
}

fn extract_filesystem_browse_error(exit: &Value) -> FilesystemBrowseErrorInfo {
    let mut failure = None;
    let mut path_missing = false;
    if let Some(cause) = exit.get("cause") {
        let reasons: Vec<&Value> = if let Some(arr) = cause.as_array() {
            arr.iter().collect()
        } else if let Some(arr) = cause.get("reasons").and_then(Value::as_array) {
            arr.iter().collect()
        } else if cause.is_object() {
            vec![cause]
        } else {
            Vec::new()
        };
        for reason in reasons {
            if let Some(err) = reason.get("error") {
                if failure.is_none() {
                    failure = err
                        .get("failure")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                }
                if err.get("pathMissing").and_then(Value::as_bool) == Some(true) {
                    path_missing = true;
                }
            }
        }
    }
    FilesystemBrowseErrorInfo {
        failure,
        path_missing,
        message: failure_text(exit, "Could not browse directory."),
    }
}

pub(super) struct AssetDownloadSpec {
    pub(super) timeout_secs: u64,
    pub(super) max_bytes: u64,
    pub(super) invalid_url_err: &'static str,
    pub(super) empty_err: &'static str,
    pub(super) too_large_err: &'static str,
    pub(super) priority: bool,
}

const ASSET_DOWNLOAD_WORKERS: usize = 4;
const MAX_QUEUED_ASSET_DOWNLOADS: usize = 64;
const MAX_PRIORITY_QUEUED_ASSET_DOWNLOADS: usize = MAX_QUEUED_ASSET_DOWNLOADS + 16;

type AssetDownloadJob = Box<dyn FnOnce() + Send + 'static>;

fn try_enqueue_asset_download_job(
    priority: bool,
    build: impl FnOnce() -> AssetDownloadJob,
) -> bool {
    static POOL: OnceLock<Arc<(Mutex<VecDeque<AssetDownloadJob>>, Condvar)>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let shared = Arc::new((Mutex::new(VecDeque::<AssetDownloadJob>::new()), Condvar::new()));
        for i in 0..ASSET_DOWNLOAD_WORKERS {
            let shared_worker = Arc::clone(&shared);
            let _ = thread::Builder::new()
                .name(format!("r3-asset-dl-{i}"))
                .spawn(move || {
                    let (lock, cvar) = &*shared_worker;
                    loop {
                        let next = {
                            let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
                            while queue.is_empty() {
                                queue = cvar.wait(queue).unwrap_or_else(|e| e.into_inner());
                            }
                            queue.pop_front()
                        };
                        if let Some(task) = next {
                            task();
                        }
                    }
                });
        }
        shared
    });
    let (lock, cvar) = &**pool;
    let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
    let limit = if priority {
        MAX_PRIORITY_QUEUED_ASSET_DOWNLOADS
    } else {
        MAX_QUEUED_ASSET_DOWNLOADS
    };
    if queue.len() >= limit {
        return false;
    }
    let job = build();
    if priority {
        queue.push_front(job);
    } else {
        queue.push_back(job);
    }
    drop(queue);
    cvar.notify_one();
    true
}

fn spawn_asset_download(
    session: &Session,
    val: &Value,
    spec: AssetDownloadSpec,
    sink: &EventSink,
    on_result: impl FnOnce(Result<Vec<u8>, String>) -> ClientEvent + Send + 'static,
) {
    let relative_url = val
        .get("relativeUrl")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !relative_url.starts_with("/api/assets/") || relative_url.contains("..") {
        sink.emit(on_result(Err(spec.invalid_url_err.to_owned())));
        return;
    }
    let url = format!("{}{}", session.base_url.trim_end_matches('/'), relative_url);
    let agent = session.agent.clone();
    let auth = session.auth.clone();
    let sink_job = sink.clone();
    let gen_counter = Arc::clone(&session.asset_download_gen);
    let expected_gen = gen_counter.load(std::sync::atomic::Ordering::Acquire);
    let mut on_result = Some(on_result);
    let queued = try_enqueue_asset_download_job(spec.priority, || {
        let on_result = on_result.take().expect("job builder runs once");
        Box::new(move || {
            let stale = || {
                gen_counter.load(std::sync::atomic::Ordering::Acquire) != expected_gen
            };
            if stale() {
                return;
            }
            let fetched = fetch_asset_bytes(&agent, &auth, &url, spec, &stale);
            if stale() {
                return;
            }
            sink_job.emit(on_result(fetched.map_err(|e| redact_sensitive_text(&e))));
        })
    });
    if !queued
        && let Some(on_result) = on_result
    {
        sink.emit(on_result(Err(
            "Too many asset downloads in flight.".to_owned(),
        )));
    }
}

pub(super) fn fetch_asset_bytes(
    session_agent: &ureq::Agent,
    auth: &super::SessionAuth,
    url: &str,
    spec: AssetDownloadSpec,
    stale: &impl Fn() -> bool,
) -> Result<Vec<u8>, String> {
    // `ureq` 2.x fails immediately without retrying when a pooled idle socket has been reset
    // (`server_closed()?` propagates `ECONNRESET`/`ETIMEDOUT` or `BrokenPipe`/`UnexpectedEof`).
    // Attempt 0 reuses the session agent; attempt 1 immediately redials on a fresh non-pooled
    // agent; attempt 2 retries once more after a short backoff for transient LAN/server hiccups.
    const MAX_ATTEMPTS: usize = 3;
    const RETRY_BACKOFF_MS: u64 = 250;

    let mut last_err = String::new();
    for attempt in 0..MAX_ATTEMPTS {
        if stale() {
            return Err("Download cancelled.".to_owned());
        }
        if attempt >= 2 {
            thread::sleep(Duration::from_millis(RETRY_BACKOFF_MS));
            if stale() {
                return Err("Download cancelled.".to_owned());
            }
        }

        let fresh_agent;
        let active_agent = if attempt == 0 {
            session_agent
        } else {
            fresh_agent = build_fresh_http_agent(8, spec.timeout_secs);
            &fresh_agent
        };
        let req = active_agent
            .get(url)
            .timeout(Duration::from_secs(spec.timeout_secs));
        let authed = apply_http_auth(req, "GET", url, auth).map_err(|e| e.message())?;
        match authed.call() {
            Ok(resp) => {
                let mut buf = Vec::new();
                let mut reader = std::io::Read::take(resp.into_reader(), spec.max_bytes + 1);
                match std::io::Read::read_to_end(&mut reader, &mut buf) {
                    Ok(_) => {
                        if buf.is_empty() {
                            return Err(spec.empty_err.to_owned());
                        }
                        if (buf.len() as u64) > spec.max_bytes {
                            return Err(spec.too_large_err.to_owned());
                        }
                        return Ok(buf);
                    }
                    Err(io_err) => {
                        last_err = format!("Network error reading asset: {io_err}");
                        if attempt + 1 < MAX_ATTEMPTS {
                            continue;
                        }
                        return Err(last_err);
                    }
                }
            }
            Err(err) => {
                let retryable = match &err {
                    ureq::Error::Transport(_) => true,
                    ureq::Error::Status(code, _) => {
                        matches!(*code, 408 | 429 | 500 | 502 | 503 | 504)
                    }
                };
                last_err = read_http_error(err);
                if retryable && attempt + 1 < MAX_ATTEMPTS {
                    continue;
                }
                return Err(last_err);
            }
        }
    }
    Err(last_err)
}

/// Uploads attachment bytes to a signed `/api/attachments/upload/<token>` endpoint.
///
/// Uses a fresh non-pooled agent with upload-sized write/read timeouts on every attempt: `ureq`
/// 2.x never retries a non-empty `POST` on a stale pooled keep-alive socket, and upstream
/// `storeAttachmentUpload` is idempotent for identical bytes (same size + SHA-256 returns `204`).
/// Auth headers (including single-use DPoP proofs) are freshly signed on every attempt.
pub(super) fn upload_attachment_bytes(
    auth: &super::SessionAuth,
    upload_url: &str,
    mime_type: &str,
    bytes: &[u8],
) -> Result<(), String> {
    const MAX_ATTEMPTS: usize = 3;
    const RETRY_BACKOFF_MS: u64 = 250;

    let content_length = bytes.len().to_string();
    let mut last_err = String::new();
    for attempt in 0..MAX_ATTEMPTS {
        if attempt >= 2 {
            thread::sleep(Duration::from_millis(RETRY_BACKOFF_MS));
        }
        let fresh_agent = build_fresh_upload_agent(8, 60, 120);
        let req = fresh_agent
            .post(upload_url)
            .set("Content-Type", mime_type)
            .set("Content-Length", &content_length);
        let authed = apply_http_auth(req, "POST", upload_url, auth).map_err(|e| e.message())?;
        match authed.send_bytes(bytes) {
            Ok(_) => return Ok(()),
            Err(err) => {
                let retryable = match &err {
                    ureq::Error::Transport(_) => true,
                    ureq::Error::Status(code, _) => {
                        matches!(*code, 408 | 429 | 500 | 502 | 503 | 504 | 520..=526 | 530)
                    }
                };
                last_err = redact_sensitive_text(&read_http_error(err));
                if retryable && attempt + 1 < MAX_ATTEMPTS {
                    continue;
                }
                return Err(last_err);
            }
        }
    }
    Err(last_err)
}

pub(super) fn handle_rpc_success(
    session: &mut Session,
    pending: PendingRpc,
    mut val: Value,
    sink: &EventSink,
) {
    match pending {
        PendingRpc::ServerGetConfig => {
            save_cached_server_config(&session.environment_id, &val);
            emit_server_config_snapshot(session, &val, true, sink);
            session.wire_config_json = Some(val);
        }
        PendingRpc::RefreshProviderWorkspaceSnapshot {
            environment_id,
            instance_id,
            cwd,
            fresh,
            token,
        } => {
            let snapshot = val
                .as_object_mut()
                .and_then(|o| o.remove("providers"))
                .and_then(|p| serde_json::from_value::<Vec<crate::protocol::ServerProvider>>(p).ok())
                .and_then(|providers| {
                    providers
                        .into_iter()
                        .find(|p| p.instance_id == instance_id)
                        .and_then(|p| p.workspace_snapshots.into_iter().find(|s| s.cwd == cwd))
                });
            sink.emit(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id,
                instance_id,
                cwd,
                fresh,
                token,
                snapshot: snapshot.map(Box::new),
                failed: false,
            });
        }
        PendingRpc::ServerProbe { requested_at_ms } => {
            session.wake_probe_deadline = None;
            if let Some(server_time_str) = val.get("serverTime").and_then(Value::as_str)
                && let Some(server_ms) = parse_iso8601_utc_ms(server_time_str)
            {
                let received_at_ms = now_epoch_ms() as i64;
                let midpoint = requested_at_ms + (received_at_ms - requested_at_ms) / 2;
                let offset = server_ms - midpoint;
                sink.emit(ClientEvent::ServerClockOffsetUpdated(offset));
            }
        }
        PendingRpc::ArchivedThreads => {
            if let Ok(snap) = serde_json::from_value::<ArchivedShellSnapshot>(val) {
                sink.emit(ClientEvent::ArchivedThreadsLoaded(snap.threads));
            }
        }
        PendingRpc::OlderSettledThreads { limit } => {
            let mut val = val;
            expand_shell_wire_value(&mut val);
            match serde_json::from_value::<OlderSettledThreadsPage>(val) {
                Ok(mut page) => {
                    for thr in &mut page.threads {
                        thr.normalize_compact();
                    }
                    let exhausted = limit > 0 && page.threads.len() < limit;
                    sink.emit(ClientEvent::OlderSettledThreadsLoaded {
                        threads: page.threads,
                        exhausted,
                    });
                }
                Err(err) => {
                    sink.emit(ClientEvent::OlderSettledThreadsFailed(format!(
                        "Invalid older settled threads reply: {err}"
                    )));
                }
            }
        }
        PendingRpc::SearchThread {
            request_id,
            thread_id,
            query,
        } => {
            let result = serde_json::from_value::<ThreadSearchInThreadResult>(val)
                .map_err(|err| format!("Invalid thread search reply: {err}"));
            sink.emit(ClientEvent::ThreadInFindResult {
                request_id,
                thread_id,
                query,
                result,
            });
        }
        PendingRpc::LaunchThread {
            requested_thread_id,
            link_pr,
            background,
        } => {
            let mut val = val;
            let tid = val
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or(requested_thread_id);
            if let Some(tid) = tid {
                let mut parsed_projection = false;
                if let Some(proj_val) = val.get_mut("projection").map(Value::take)
                    && let Ok(mut proj) = serde_json::from_value::<ThreadProjection>(proj_val)
                {
                    proj.restore_deduped_bodies();
                    parsed_projection = true;
                    emit_thread_projection(
                        &session.environment_id,
                        &tid,
                        &proj,
                        None,
                        false,
                        sink,
                    );
                }
                let after_seq = parsed_projection
                    .then(|| val.get("sequence").and_then(Value::as_u64))
                    .flatten();
                if let Some(seq) = after_seq {
                    session
                        .thread_sequences
                        .entry(tid.clone())
                        .and_modify(|s| *s = (*s).max(seq))
                        .or_insert(seq);
                    sink.emit(ClientEvent::ThreadSequenceUpdated {
                        thread_id: tid.clone(),
                        sequence: seq,
                    });
                }
                sink.emit(ClientEvent::ThreadLaunched(tid.clone()));
                if background {
                    if session.ws.is_some() {
                        let _ = session.subscribe_side_thread(&tid, after_seq);
                    }
                } else if session.ws.is_some() {
                    let _ = session.subscribe_thread(&tid, after_seq);
                } else {
                    load_and_subscribe_thread(session, &tid, sink);
                }
                if let Some(pr) = link_pr.as_ref() {
                    session.link_thread_pr(
                        &tid,
                        pr.host.as_deref(),
                        &pr.repository,
                        pr.number,
                        &pr.url,
                    );
                }
            }
        }
        PendingRpc::RuntimeResponse(key) => {
            sink.emit(ClientEvent::RuntimeResponseFinished {
                key,
                result: Ok(()),
            });
        }
        PendingRpc::SendMessage { .. }
        | PendingRpc::EditQueuedRun { .. }
        | PendingRpc::ChangeQueue { .. }
        | PendingRpc::RegenerateThreadTitle { .. } => {}
        PendingRpc::ForkThread {
            source_thread_id,
            target_thread_id,
            select_after,
            for_pr,
            worktree_on_first_send,
            prefill,
        } => {
            if select_after && session.ws.is_some() {
                let _ = session.subscribe_thread(&target_thread_id, None);
            }
            if let Some(pr) = for_pr.as_ref() {
                session.link_thread_pr(
                    &target_thread_id,
                    pr.host.as_deref(),
                    &pr.repository,
                    pr.number,
                    &pr.url,
                );
            }
            sink.emit(ClientEvent::ThreadForked {
                source_thread_id,
                target_thread_id,
                select_after,
                for_pr,
                worktree_on_first_send,
                prefill,
            });
        }
        PendingRpc::ForkSideChat {
            source_thread_id,
            target_thread_id,
            title,
            initial_prompt,
            model_selection,
            runtime_mode,
            ..
        } => {
            // Subscribe only AFTER `thread.fork` succeeded on the server so the thread exists
            // and streams its snapshot + live updates without unsubscribing the parent thread.
            let _ = session.subscribe_side_thread(&target_thread_id, None);
            if let Some(mode) = runtime_mode
                && !mode.is_empty()
            {
                let _ = session.dispatch_thread_cmd(
                    "thread.runtime-mode.set",
                    &target_thread_id,
                    json!({ "runtimeMode": mode }),
                    None,
                );
            }
            if let Some(prompt) = initial_prompt
                && !prompt.trim().is_empty()
            {
                let title_seed = crate::protocol::truncate_title_seed(&prompt, 100);
                let message_id = Uuid::new_v4().to_string();
                let mut msg_cmd = json!({
                    "type": "message.dispatch",
                    "createdBy": "user",
                    "creationSource": "web",
                    "commandId": Uuid::new_v4().to_string(),
                    "threadId": target_thread_id,
                    "messageId": message_id,
                    "text": prompt,
                    "titleSeed": title_seed,
                    "attachments": [],
                    "dispatchMode": { "type": "start_immediately" },
                });
                if let Some(ms) = model_selection
                    && !ms.model.is_empty()
                    && let Some(obj) = msg_cmd.as_object_mut()
                {
                    obj.insert("modelSelection".to_owned(), ms.to_wire_json());
                }
                session.send_confirmed(
                    ("cmd", "orchestration.dispatchCommand"),
                    msg_cmd,
                    PendingRpc::SendMessage {
                        thread_id: target_thread_id.clone(),
                        message_id,
                        draft: Box::new(MessageDraft::text_only(ComposerKind::SideChat, prompt)),
                    },
                );
            }
            sink.emit(ClientEvent::SideChatReady {
                source_thread_id,
                side_thread_id: target_thread_id,
                title,
            });
        }
        PendingRpc::ScopedDiff { thread_id, scope } => {
            let result = match &scope {
                DiffScope::Turn(_) => merge_thread_turn_diff(val)
                    .ok_or_else(|| "Could not read the changes the server sent.".to_owned()),
                _ => scope.patch_in(&val).ok_or_else(|| {
                    "This server can’t show these changes on their own. Updating it may help."
                        .to_owned()
                }),
            };
            sink.emit(ClientEvent::ScopedDiffFinished { thread_id, scope, result });
        }
        PendingRpc::SearchProjectEntries { cwd, query } => {
            let result = serde_json::from_value::<ProjectEntriesResult>(val)
                .map(|found| found.entries)
                .map_err(|_| "Could not read the files the server sent.".to_owned());
            sink.emit(ClientEvent::ProjectEntriesFound { cwd, query, result });
        }
        PendingRpc::BrowserTabs { thread_id } => {
            if let Some(list) = BrowserTabList::from_wire(&val) {
                sink.emit(ClientEvent::BrowserTabs { thread_id, list });
            }
        }
        PendingRpc::OpenBrowserTab { thread_id } => {
            let result = BrowserTab::from_wire(&val)
                .map(Box::new)
                .ok_or_else(|| "This server can't open pages itself.".to_owned());
            sink.emit(ClientEvent::BrowserTabOpened { thread_id, result });
        }
        PendingRpc::BranchCommits { cwd } => {
            let result = serde_json::from_value(val)
                .map_err(|_| "Could not read the commits the server sent.".to_owned());
            sink.emit(ClientEvent::BranchCommitsFinished { cwd, result });
        }
        PendingRpc::ForceStop { thread_id } => {
            sink.emit(ClientEvent::ForceStopFinished {
                thread_id,
                result: Ok(ForceStopOutcome::from_wire(&val)),
            });
        }
        PendingRpc::ThreadChange { command_id } => {
            sink.emit(ClientEvent::ThreadChangeFinished { command_id, result: Ok(()) });
        }
        PendingRpc::GetTurnItem { item_id } => {
            sink.emit(ClientEvent::TurnItemLoaded {
                item_id,
                result: Ok(TurnItemDetail::from_wire(&val).map(Box::new)),
            });
        }
        PendingRpc::GetThreadDiff { thread_id } => {
            let event = match merge_thread_turn_diff(val) {
                Some(diff) => ClientEvent::ThreadDiffLoaded { thread_id, diff },
                None => ClientEvent::ThreadDiffFailed {
                    thread_id,
                    error: "Could not read the changes the server sent.".to_owned(),
                },
            };
            sink.emit(event);
        }
        PendingRpc::ReviewDiffPreview {
            thread_id,
            fallback_turn_count,
        } => {
            let sources = val.get("sources").and_then(Value::as_array);
            let mut chosen_diff: Option<String> = None;
            if let Some(arr) = sources {
                for preferred_kind in ["branch-range", "working-tree"] {
                    if let Some(d) = arr.iter().find_map(|s| {
                        (s.get("kind").and_then(Value::as_str) == Some(preferred_kind))
                            .then(|| s.get("diff").and_then(Value::as_str))
                            .flatten()
                            .filter(|d| !d.trim().is_empty())
                    }) {
                        chosen_diff = Some(d.to_owned());
                        break;
                    }
                }
                if chosen_diff.is_none() {
                    chosen_diff = arr.iter().find_map(|s| {
                        s.get("diff")
                            .and_then(Value::as_str)
                            .filter(|d| !d.trim().is_empty())
                            .map(str::to_owned)
                    });
                }
            }
            if chosen_diff.is_none()
                && fallback_turn_count > 0
                && session
                    .call_rpc(
                        "diff",
                        "orchestration.getFullThreadDiff",
                        json!({
                            "threadId": thread_id,
                            "toTurnCount": fallback_turn_count,
                        }),
                        Some(PendingRpc::GetThreadDiff {
                            thread_id: thread_id.clone(),
                        }),
                    )
                    .is_ok()
            {
                return;
            }
            // An empty patch counts too: it clears changes that were reverted.
            let diff = chosen_diff.unwrap_or_default();
            sink.emit(ClientEvent::ThreadDiffLoaded { thread_id, diff });
        }
        PendingRpc::ListProjectEntries {
            cwd,
            directory_path,
        } => {
            if let Ok(res) = serde_json::from_value::<ProjectEntriesResult>(val) {
                sink.emit(ClientEvent::ProjectEntriesLoaded {
                    cwd,
                    directory_path,
                    entries: res.entries,
                });
            }
        }
        PendingRpc::ReadProjectFile { cwd, relative_path } => {
            if let Ok(res) = serde_json::from_value::<ProjectFileReadResult>(val) {
                sink.emit(ClientEvent::ProjectFileLoaded {
                    cwd,
                    relative_path: if res.relative_path.is_empty() {
                        relative_path
                    } else {
                        res.relative_path
                    },
                    contents: res.contents,
                    truncated: res.truncated,
                    read_only: res.read_only,
                });
            }
        }
        PendingRpc::CheckProjectFile(save) => {
            let failure = match serde_json::from_value::<ProjectFileReadResult>(val) {
                Ok(disk) if file_save::may_replace(&save, &disk) => {
                    let (rpc, payload, pending) = file_save::write_request(save);
                    session.send_confirmed(rpc, payload, pending);
                    return;
                }
                Ok(_) => FileSaveFailure::ChangedOnDisk,
                Err(_) => FileSaveFailure::Other("Could not read the file to save.".to_owned()),
            };
            sink.emit(ClientEvent::ProjectFileSaveFailed { save, failure });
        }
        PendingRpc::WriteProjectFile(save) => {
            let notice = format!("Saved {}", save.relative_path);
            sink.emit(ClientEvent::ProjectFileSaved(save));
            sink.emit(ClientEvent::Notice(notice));
        }
        PendingRpc::SearchProjectContents { cwd, query } => {
            if let Ok(res) = serde_json::from_value::<ProjectSearchContentsResult>(val) {
                sink.emit(ClientEvent::ProjectSearchLoaded {
                    cwd,
                    query,
                    matches: res.matches,
                });
            }
        }
        PendingRpc::RefreshVcsStatus { cwd } => {
            if let Ok(status) = serde_json::from_value::<VcsStatus>(val) {
                sink.emit(ClientEvent::VcsStatusLoaded {
                    cwd,
                    status: Box::new(status),
                });
            }
        }
        PendingRpc::PullRequestChecks { key } => {
            if let Ok(checks) = serde_json::from_value::<Option<PullRequestChecks>>(val) {
                sink.emit(ClientEvent::PullRequestChecksLoaded { key, checks });
            }
        }
        PendingRpc::ListVcsRefs { cwd } => {
            if let Ok(res) = serde_json::from_value::<VcsListRefsResult>(val) {
                sink.emit(ClientEvent::VcsRefsLoaded {
                    cwd,
                    refs: res.into_refs(),
                });
            }
        }
        PendingRpc::CreateWorktreeAhead { .. } | PendingRpc::SilentCommand => {}
        PendingRpc::VcsMutated { cwd, message, .. } => {
            session.refresh_vcs(&cwd);
            sink.emit(ClientEvent::VcsActionFinished {
                cwd,
                result: Ok(message),
            });
        }
        PendingRpc::EnsureScratchProject { request_id } => {
            let result = val
                .get("projectId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| "The server did not return a scratch project.".to_owned());
            sink.emit(ClientEvent::ScratchProjectResolved { request_id, result });
        }
        PendingRpc::ProjectCreated {
            project_id,
            title,
            workspace_root,
        } => {
            sink.emit(ClientEvent::ProjectCreated {
                project_id,
                title,
                workspace_root,
                result: Ok(()),
            });
        }
        PendingRpc::DiscoverSourceControl => {
            let result = serde_json::from_value::<SourceControlDiscoveryResult>(val)
                .map_err(|err| format!("Invalid source control discovery: {err}"));
            sink.emit(ClientEvent::SourceControlDiscovered(result));
        }
        PendingRpc::BrowseFilesystem { request_id } => {
            let result = serde_json::from_value::<FilesystemBrowseResult>(val).map_err(|err| {
                FilesystemBrowseErrorInfo {
                    failure: None,
                    path_missing: false,
                    message: format!("Invalid directory listing: {err}"),
                }
            });
            sink.emit(ClientEvent::FilesystemBrowsed { request_id, result });
        }
        PendingRpc::CreateNewProject {
            request_id,
            name,
            publish_provider,
            publish_owner,
        } => {
            let result = serde_json::from_value::<ProjectCreateNewResult>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid create-project reply: {err}"));
            sink.emit(ClientEvent::NewProjectCreated {
                request_id,
                name,
                publish_provider,
                publish_owner,
                result,
            });
        }
        PendingRpc::PublishSourceControlRepository { provider } => {
            let name_with_owner = val
                .get("repository")
                .and_then(|r| r.get("nameWithOwner"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| "Published repository.".to_owned());
            sink.emit(ClientEvent::RepositoryPublished {
                provider,
                result: Ok(name_with_owner),
            });
        }
        PendingRpc::LookupSourceControlRepository {
            request_id,
            provider,
        } => {
            let result = serde_json::from_value::<SourceControlRepositoryInfo>(val)
                .map_err(|err| format!("Invalid repository lookup reply: {err}"));
            sink.emit(ClientEvent::RepositoryLookedUp {
                request_id,
                provider,
                result,
            });
        }
        PendingRpc::StartProjectClone { request_id } => {
            let result = serde_json::from_value::<ProjectCloneStartResult>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid clone reply: {err}"));
            sink.emit(ClientEvent::ProjectCloneStarted { request_id, result });
        }
        PendingRpc::GuestShareCreated { thread_id } => {
            let result = serde_json::from_value::<GuestShareResult>(val)
                .map_err(|err| format!("Invalid guest link reply: {err}"));
            sink.emit(ClientEvent::GuestShareCreated { thread_id, result });
        }
        PendingRpc::CloseGuestShare { thread_id } => {
            sink.emit(ClientEvent::GuestShareClosed {
                thread_id,
                result: Ok(()),
            });
        }
        PendingRpc::ListGuestShares => {
            let result = serde_json::from_value::<GuestShareListResult>(val)
                .map(|r| r.shares)
                .map_err(|err| format!("Invalid shared threads reply: {err}"));
            sink.emit(ClientEvent::GuestSharesLoaded(result));
        }
        PendingRpc::MoveThreadWorkspace {
            thread_id,
            destination_label,
        } => {
            let project_id = val
                .get("projectId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let cwd = val
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let result = if project_id.is_empty() {
                Err("Server did not return a destination project ID.".to_owned())
            } else {
                Ok((project_id, cwd))
            };
            sink.emit(ClientEvent::ThreadWorkspaceMoved {
                thread_id,
                destination_label,
                result,
            });
        }
        PendingRpc::ThreadHandoffOptions { thread_id } => {
            let result = serde_json::from_value::<ThreadHandoffOptionsResult>(val)
                .map_err(|err| format!("Invalid handoff options reply: {err}"));
            sink.emit(ClientEvent::ThreadHandoffOptionsLoaded { thread_id, result });
        }
        PendingRpc::StartThreadHandoff { thread_id } => {
            let result = serde_json::from_value::<ThreadHandoff>(val)
                .map_err(|err| format!("Invalid handoff start reply: {err}"));
            sink.emit(ClientEvent::ThreadHandoffStarted { thread_id, result });
        }
        PendingRpc::CancelThreadHandoff { thread_id } => {
            sink.emit(ClientEvent::ThreadHandoffCancelled {
                thread_id,
                result: Ok(()),
            });
        }
        PendingRpc::AdoptThreadHandoff { thread_id } => {
            sink.emit(ClientEvent::ThreadHandoffAdopted {
                thread_id,
                result: Ok(()),
            });
        }
        PendingRpc::UpdateServerSettings { notice } => {
            let settings_val = if val.get("_tag").and_then(Value::as_str)
                == Some("SparseServerSettings")
            {
                val.get("settings").cloned()
            } else if val.is_object() {
                Some(val)
            } else {
                None
            };
            if let Some(settings) = settings_val {
                update_and_emit_config_field(session, "settings", settings, sink);
            }
            sink.emit(ClientEvent::ServerSettingsUpdated {
                result: Ok(notice),
            });
        }
        PendingRpc::UpdateProvider { instance_id } => {
            let providers = val
                .get("providers")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<ServerProvider>>(v).ok());
            if let Some(raw_providers) = val.get("providers").filter(|v| v.is_array()).cloned() {
                update_and_emit_config_field(session, "providers", raw_providers, sink);
            }
            sink.emit(ClientEvent::ProviderUpdateFinished {
                instance_id,
                result: Ok(providers),
            });
        }
        PendingRpc::ProviderAuthStart { instance_id } => {
            let result = serde_json::from_value::<ProviderAuthState>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid provider auth reply: {err}"));
            if let Ok(st) = &result {
                if st.is_active() {
                    let _ = session.subscribe_provider_auth(&instance_id);
                } else {
                    session.unsubscribe_provider_auth(&instance_id);
                }
            }
            sink.emit(ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result,
            });
        }
        PendingRpc::ProviderAuthCancel { instance_id }
        | PendingRpc::ProviderAuthLogout { instance_id } => {
            let result = serde_json::from_value::<ProviderAuthState>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid provider auth reply: {err}"));
            if let Ok(st) = &result
                && !st.is_active()
            {
                session.unsubscribe_provider_auth(&instance_id);
            }
            sink.emit(ClientEvent::ProviderAuthStateLoaded {
                instance_id,
                result,
            });
        }
        PendingRpc::CheckServerRelease { spec } => {
            let result = if val.is_null() {
                Ok(None)
            } else {
                serde_json::from_value::<ServerNpmRelease>(val)
                    .map(Some)
                    .map_err(|err| format!("Invalid server release reply: {err}"))
            };
            sink.emit(ClientEvent::ServerReleaseChecked { spec, result });
        }
        PendingRpc::UpdateServer { target_version } => {
            let result = serde_json::from_value::<ServerSelfUpdateResult>(val).or_else(|_| {
                Ok(ServerSelfUpdateResult {
                    target_version,
                    method: String::new(),
                })
            });
            sink.emit(ClientEvent::ServerSelfUpdateStarted { result });
        }
        PendingRpc::RunStorageCleanup => {
            let result = serde_json::from_value::<StorageCleanupReport>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid storage cleanup reply: {err}"));
            sink.emit(ClientEvent::StorageCleanupFinished(result));
        }
        PendingRpc::DatabaseStorage => {
            let result = if val.is_null() {
                Ok(None)
            } else {
                serde_json::from_value::<DatabaseStorageStatus>(val)
                    .map(|s| Some(Box::new(s)))
                    .map_err(|err| format!("Invalid database storage reply: {err}"))
            };
            sink.emit(ClientEvent::DatabaseStorageLoaded(result));
        }
        PendingRpc::ReclaimDatabaseSpace => {
            sink.emit(ClientEvent::DatabaseSpaceReclaimed(Ok(())));
        }
        PendingRpc::LoadAgentTools { thread_id } => {
            let result = serde_json::from_value::<AgentToolsList>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid agent tools reply: {err}"));
            sink.emit(ClientEvent::AgentToolsLoaded { thread_id, result });
        }
        PendingRpc::SetThreadToolOverrides { thread_id } => {
            sink.emit(ClientEvent::ThreadToolOverridesUpdated {
                thread_id,
                result: Ok(()),
            });
        }
        PendingRpc::PeerLinks => {
            let parsed = val
                .get("links")
                .cloned()
                .and_then(|v| serde_json::from_value::<Vec<PeerLinkSummary>>(v).ok())
                .or_else(|| serde_json::from_value::<Vec<PeerLinkSummary>>(val).ok());
            match parsed {
                Some(links) => sink.emit(ClientEvent::PeerLinksLoaded(links)),
                None => sink.emit(ClientEvent::PeerLinksFailed(
                    "Invalid linked environments response.".to_owned(),
                )),
            }
        }
        PendingRpc::LinkPeerEnvironment { request_id } => {
            let result = serde_json::from_value::<PeerLinkSummary>(val)
                .map(|mut summary| {
                    if summary.status.is_empty() {
                        summary.status = "reachable".to_owned();
                    }
                    Box::new(summary)
                })
                .map_err(|err| format!("Invalid peer link reply: {err}"));
            sink.emit(ClientEvent::PeerLinkCreated { request_id, result });
        }
        PendingRpc::UnlinkPeerEnvironment { environment_id } => {
            let removed = val.get("removed").and_then(Value::as_bool).unwrap_or(true);
            let ended_there = val.get("endedThere").and_then(Value::as_bool).unwrap_or(true);
            sink.emit(ClientEvent::PeerLinkRemoved {
                environment_id,
                result: Ok(crate::protocol::PeerLinkUnlinkOutcome {
                    removed,
                    ended_there,
                }),
            });
        }
        PendingRpc::PullRequests {
            state,
            project_id,
            project_ids,
            limit,
            page,
            merge,
            refresh_epoch,
        } => {
            // Only auto-continue pagination during an active PR-page refresh (`refresh_epoch > 0`)
            // so quiet background/connect/palette refreshes never chain multiple GitHub search
            // queries; cap global searches at 1 continuation page (~198 open PRs) and single-project
            // searches at 2 pages.
            let max_continuation_pages: u8 = if project_id.is_some() { 2 } else { 1 };
            let event = match serde_json::from_value::<PullRequestListResult>(val) {
                Ok(result) => {
                    let next_page = (state == "open"
                        && refresh_epoch > 0
                        && page < max_continuation_pages
                        && result.truncated
                        && !result.next_cursors.is_empty())
                    .then(|| {
                        Box::new(super::ClientCommand::LoadPullRequests {
                            state,
                            project_id,
                            project_ids,
                            limit,
                            cursors: result.next_cursors.clone(),
                            page: page.saturating_add(1),
                            merge: true,
                            refresh_epoch,
                        })
                    });
                    ClientEvent::PullRequestsLoaded {
                        result,
                        merge,
                        refresh_epoch,
                        next_page,
                    }
                }
                Err(err) => ClientEvent::PullRequestsFailed {
                    refresh_epoch,
                    error: format!("Invalid pull request list: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::PullRequestInvalidate { detail_only_key } => {
            sink.emit(ClientEvent::PullRequestsInvalidated { detail_only_key });
        }
        PendingRpc::PullRequestDetail { key } => {
            let event = match serde_json::from_value::<PullRequestDetail>(val) {
                Ok(detail) => ClientEvent::PullRequestDetailLoaded {
                    key,
                    detail: Box::new(detail),
                },
                Err(err) => ClientEvent::PullRequestDetailFailed {
                    key,
                    error: format!("Invalid pull request detail: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::PullRequestStack { key } => {
            let event = match serde_json::from_value::<Option<PullRequestStack>>(val) {
                Ok(stack) => ClientEvent::PullRequestStackLoaded { key, stack },
                Err(err) => ClientEvent::PullRequestStackFailed {
                    key,
                    error: format!("Invalid pull request stack: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::PullRequestPreview { key } => {
            let event = match serde_json::from_value::<PullRequestPreview>(val) {
                Ok(preview) => ClientEvent::PullRequestPreviewLoaded {
                    key,
                    preview: Box::new(preview),
                },
                Err(_) => ClientEvent::PullRequestPreviewFailed { key },
            };
            sink.emit(event);
        }
        PendingRpc::PullRequestSummary { key } => {
            if let Ok(summary) = serde_json::from_value::<PullRequestEntry>(val)
                && summary.number > 0
            {
                sink.emit(ClientEvent::PullRequestSummaryLoaded {
                    key,
                    summary: Box::new(summary),
                });
            }
        }
        PendingRpc::PullRequestActivity { key } => {
            let event = match serde_json::from_value::<PullRequestActivity>(val) {
                Ok(activity) => ClientEvent::PullRequestActivityLoaded { key, activity },
                Err(err) => ClientEvent::PullRequestActivityFailed {
                    key,
                    error: format!("Invalid pull request activity: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::PullRequestAction {
            key,
            message,
            merges,
        } => {
            let summary = PullRequestEntry::deserialize(&val)
                .ok()
                .filter(|e| e.number > 0)
                .map(Box::new);
            let merge = merges.map(|_| {
                let action_summary =
                    serde_json::from_value::<Option<PullRequestActionSummary>>(val);
                MergeOutcome::of(action_summary.ok().flatten().as_ref())
            });
            let message = match (merge, merges) {
                (Some(outcome), Some(number)) => outcome.notice(number),
                _ => message,
            };
            sink.emit(ClientEvent::PullRequestActionDone {
                key,
                message,
                summary,
                merge,
            });
        }
        PendingRpc::PullRequestFilesViewed {
            key,
            head_generation,
        } => {
            let result = serde_json::from_value::<PullRequestFilesViewedResult>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid viewed files reply: {err}"));
            sink.emit(ClientEvent::PullRequestFilesViewedLoaded {
                key,
                head_generation,
                result,
            });
        }
        PendingRpc::SetPullRequestFilesViewed {
            key,
            head_generation,
            files,
        } => {
            sink.emit(ClientEvent::PullRequestFilesViewedSaved {
                key,
                head_generation,
                files,
                result: Ok(()),
            });
        }
        PendingRpc::PullRequestReviewGuide {
            key,
            head_generation,
        } => {
            let result = serde_json::from_value::<PullRequestReviewGuideResult>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid review guide reply: {err}"));
            sink.emit(ClientEvent::PullRequestReviewGuideLoaded {
                key,
                head_generation,
                result,
            });
        }
        PendingRpc::PullRequestArtifacts {
            key,
            page,
            head_generation,
        } => {
            let result = serde_json::from_value::<PullRequestArtifacts>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid pull request artifacts reply: {err}"));
            sink.emit(ClientEvent::PullRequestArtifactsLoaded {
                key,
                page,
                head_generation,
                result,
            });
        }
        PendingRpc::SearchThreads { query } => {
            let event = match serde_json::from_value::<SearchThreadsResult>(val) {
                Ok(res) => ClientEvent::ThreadSearchResults {
                    query,
                    matches: res.matches,
                    threads: res.threads,
                },
                Err(_) => ClientEvent::ThreadSearchFailed { query },
            };
            sink.emit(event);
        }
        PendingRpc::Issues {
            merge,
            refresh_epoch,
        } => {
            let event = match serde_json::from_value::<IssueListResult>(val) {
                Ok(result) => ClientEvent::IssuesLoaded {
                    result,
                    merge,
                    refresh_epoch,
                },
                Err(err) => ClientEvent::IssuesFailed {
                    refresh_epoch,
                    error: format!("Invalid issue list: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::IssueDetail { key, generation } => {
            let event = match serde_json::from_value::<IssueDetail>(val) {
                Ok(detail) => ClientEvent::IssueDetailLoaded {
                    key,
                    generation,
                    detail: Box::new(detail),
                },
                Err(err) => ClientEvent::IssueDetailFailed {
                    key,
                    generation,
                    error: format!("Invalid issue: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::IssueAction { key, notice } => {
            sink.emit(ClientEvent::IssueActionDone { key, notice });
        }
        PendingRpc::IssueLinkedThreads { key } => {
            let result = serde_json::from_value::<IssueLinkedThreadsResult>(val)
                .map(|r| r.threads)
                .map_err(|err| format!("Invalid linked threads reply: {err}"));
            sink.emit(ClientEvent::IssueLinkedThreadsLoaded { key, result });
        }
        PendingRpc::ThreadIssueLink { thread_id, linked } => {
            sink.emit(ClientEvent::ThreadIssueLinkFinished {
                thread_id,
                linked,
                result: Ok(()),
            });
        }
        PendingRpc::UsageSummary { recap_id, bounds } => {
            let summary = serde_json::from_value::<UsageSummary>(val);
            let event = match (recap_id, summary) {
                (Some(id), summary) => ClientEvent::RecapUsageLoaded {
                    id,
                    summary: summary.ok().map(Box::new),
                },
                (None, Ok(summary)) => ClientEvent::UsageSummaryLoaded(Box::new(summary)),
                (None, Err(err)) => ClientEvent::UsageSummaryFailed {
                    bounds,
                    error: format!("Invalid usage summary: {err}"),
                },
            };
            sink.emit(event);
        }
        PendingRpc::StatusBarUsage => {
            let summary = serde_json::from_value::<UsageSummary>(val).ok().map(Box::new);
            sink.emit(ClientEvent::StatusBarUsageLoaded(summary));
        }
        PendingRpc::ProviderLimits => {
            sink.emit(ClientEvent::ProviderLimitsRefreshed(Ok(())));
        }
        PendingRpc::WrappedHistory => {
            let result = serde_json::from_value::<WrappedHistory>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid Wrapped history: {err}"));
            sink.emit(ClientEvent::WrappedHistoryLoaded(result));
        }
        PendingRpc::HostResources => {
            let snapshot = serde_json::from_value::<HostResourcesSnapshot>(val)
                .ok()
                .map(Box::new);
            sink.emit(ClientEvent::HostResourcesLoaded(snapshot));
        }
        PendingRpc::SaveScheduledTask => {
            sink.emit(ClientEvent::ScheduledTaskSaved(Ok(())));
        }
        PendingRpc::RunScheduledTask { id } => {
            let task_val = val.get("task").cloned().unwrap_or(val);
            let task = serde_json::from_value::<crate::protocol::ScheduledTaskSummary>(task_val)
                .ok()
                .map(Box::new);
            sink.emit(ClientEvent::ScheduledTaskStarted {
                id,
                result: Ok(task),
            });
        }
        PendingRpc::RotateScheduledTaskWebhookToken { id } => {
            let task_val = val.get("task").cloned().unwrap_or(val);
            let result = serde_json::from_value::<crate::protocol::ScheduledTaskSummary>(task_val)
                .map(Box::new)
                .map_err(|err| format!("Invalid rotated scheduled task: {err}"));
            sink.emit(ClientEvent::ScheduledTaskWebhookTokenRotated { id, result });
        }
        PendingRpc::ListScheduledTaskWebhookDeliveries { id } => {
            let result = serde_json::from_value::<ScheduledTaskListWebhookDeliveriesResult>(val)
                .map(|r| r.deliveries)
                .map_err(|err| format!("Invalid webhook deliveries list: {err}"));
            sink.emit(ClientEvent::ScheduledTaskWebhookDeliveriesLoaded { id, result });
        }
        PendingRpc::GetScheduledTaskWebhookDelivery { id, delivery_id } => {
            let result = serde_json::from_value::<ScheduledTaskGetWebhookDeliveryResult>(val)
                .map(|r| Box::new(r.delivery))
                .map_err(|err| format!("Invalid webhook delivery detail: {err}"));
            sink.emit(ClientEvent::ScheduledTaskWebhookDeliveryLoaded {
                id,
                delivery_id,
                result,
            });
        }
        PendingRpc::AnswerWorkflowQuestion { run_id, name } => {
            sink.emit(ClientEvent::WorkflowQuestionAnswered {
                run_id,
                name,
                result: Ok(()),
            });
        }
        PendingRpc::LoadWorkflowDefinitions => {
            let result = serde_json::from_value::<WorkflowDefinitionFiles>(val)
                .map(Box::new)
                .map_err(|err| format!("Invalid workflow definitions: {err}"));
            sink.emit(ClientEvent::WorkflowDefinitionsLoaded(result));
        }
        PendingRpc::SaveWorkflowDefinition { name } => {
            let result = serde_json::from_value::<WorkflowDefinitionChangeResult>(val)
                .map_err(|err| format!("Invalid workflow save result: {err}"));
            sink.emit(ClientEvent::WorkflowDefinitionSaved { name, result });
        }
        PendingRpc::DeleteWorkflowDefinition { name } => {
            let result = serde_json::from_value::<WorkflowDefinitionChangeResult>(val)
                .map_err(|err| format!("Invalid workflow delete result: {err}"));
            sink.emit(ClientEvent::WorkflowDefinitionDeleted { name, result });
        }
        PendingRpc::CreateAttachmentUploadUrl {
            local_id,
            mime_type,
            bytes,
        } => {
            let attachment_id = val
                .get("attachmentId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let relative_url = val
                .get("relativeUrl")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if attachment_id.is_empty()
                || !relative_url.starts_with("/api/attachments/upload/")
                || relative_url.contains("..")
            {
                sink.emit(ClientEvent::AttachmentUploadFailed {
                    local_id,
                    error: "Server returned an invalid attachment upload URL.".to_owned(),
                });
                return;
            }
            let upload_url = format!("{}{}", session.base_url.trim_end_matches('/'), relative_url);
            let auth = session.auth.clone();
            let sink = sink.clone();
            thread::spawn(move || {
                match upload_attachment_bytes(&auth, &upload_url, &mime_type, &bytes) {
                    Ok(()) => sink.emit(ClientEvent::AttachmentUploadReady {
                        local_id,
                        attachment_id,
                    }),
                    Err(err) => sink.emit(ClientEvent::AttachmentUploadFailed {
                        local_id,
                        error: redact_sensitive_text(&err),
                    }),
                }
            });
        }
        PendingRpc::CreateAssetUrl { cache_key } => {
            spawn_asset_download(
                session,
                &val,
                AssetDownloadSpec {
                    timeout_secs: 20,
                    max_bytes: 24 * 1024 * 1024,
                    invalid_url_err: "Server returned an invalid image URL.",
                    empty_err: "Image file is empty.",
                    too_large_err: "Image is too large to preview (over 24 MB).",
                    priority: false,
                },
                sink,
                move |res| match res {
                    Ok(bytes) => ClientEvent::AssetImageLoaded { cache_key, bytes },
                    Err(error) => ClientEvent::AssetImageFailed { cache_key, error },
                },
            );
        }
        PendingRpc::CreateAssetHtmlUrl { attachment_id } => {
            // Match server `HtmlRender.ts` `MAX_PAGE_BYTES = 25 MiB` plus bootstrap scripts.
            spawn_asset_download(
                session,
                &val,
                AssetDownloadSpec {
                    timeout_secs: 30,
                    max_bytes: 28 * 1024 * 1024,
                    invalid_url_err: "Server returned an invalid HTML artifact URL.",
                    empty_err: "Artifact HTML response was empty.",
                    too_large_err: "Artifact HTML exceeds the 28 MiB viewer limit.",
                    priority: true,
                },
                sink,
                move |res| match res {
                    Ok(buf) => ClientEvent::AssetHtmlLoaded {
                        attachment_id,
                        html: String::from_utf8(buf)
                            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
                    },
                    Err(error) => ClientEvent::AssetHtmlFailed {
                        attachment_id,
                        error,
                    },
                },
            );
        }
        PendingRpc::Toast(msg) => {
            sink.emit(ClientEvent::Notice(msg));
        }
    }
}

pub(super) fn handle_auth_access_stream_item(mut val: Value, sink: &EventSink) {
    let Some(kind) = val.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    let Some(payload) = val.get_mut("payload").map(Value::take) else {
        return;
    };
    match kind.as_str() {
        "snapshot" => {
            if let Ok(snap) = serde_json::from_value::<AuthAccessSnapshot>(payload) {
                sink.emit(ClientEvent::AuthAccessSnapshotLoaded(snap));
            }
        }
        "clientUpserted" => {
            if let Ok(sess) = serde_json::from_value::<AuthClientSession>(payload) {
                sink.emit(ClientEvent::AuthClientUpserted(Box::new(sess)));
            }
        }
        "clientRemoved" => {
            if let Some(id) = payload.get("sessionId").and_then(Value::as_str) {
                sink.emit(ClientEvent::AuthClientRemoved(id.to_owned()));
            }
        }
        "pairingLinkUpserted" => {
            if let Ok(link) = serde_json::from_value::<AuthPairingLink>(payload) {
                sink.emit(ClientEvent::AuthPairingLinkUpserted(Box::new(link)));
            }
        }
        "pairingLinkRemoved" => {
            if let Some(id) = payload.get("id").and_then(Value::as_str) {
                sink.emit(ClientEvent::AuthPairingLinkRemoved(id.to_owned()));
            }
        }
        _ => {}
    }
}

/// How a terminal that ended reads in its header.
fn exited_status(val: &Value) -> String {
    match val.get("exitCode").and_then(Value::as_i64) {
        Some(code) => format!("exited ({code})"),
        None => "exited".to_owned(),
    }
}

pub(super) fn handle_terminal_stream_item(
    thread_id: &str,
    terminal_id: &str,
    val: &Value,
    sink: &EventSink,
) {
    let Some(kind) = val.get("type").and_then(Value::as_str) else {
        return;
    };
    match kind {
        "snapshot" | "started" | "restarted" => {
            if let Some(snap) = val.get("snapshot") {
                let history = snap
                    .get("history")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let status = match snap
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("running")
                {
                    "exited" => exited_status(snap),
                    status => status.to_owned(),
                };
                sink.emit(ClientEvent::TerminalSnapshot {
                    cwd: snap
                        .get("cwd")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    thread_id: thread_id.to_owned(),
                    terminal_id: terminal_id.to_owned(),
                    history,
                    status,
                });
            }
        }
        "output" => {
            if let Some(data) = val.get("data").and_then(Value::as_str) {
                sink.emit(ClientEvent::TerminalOutput {
                    thread_id: thread_id.to_owned(),
                    terminal_id: terminal_id.to_owned(),
                    data: data.to_owned(),
                });
            }
        }
        "cleared" => {
            sink.emit(ClientEvent::TerminalCleared {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
            });
        }
        "exited" => {
            sink.emit(ClientEvent::TerminalStatus {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
                status: exited_status(val),
            });
        }
        "closed" => {
            sink.emit(ClientEvent::TerminalStatus {
                thread_id: thread_id.to_owned(),
                terminal_id: terminal_id.to_owned(),
                status: "closed".to_owned(),
            });
        }
        "error" => {
            if let Some(msg) = val.get("message").and_then(Value::as_str) {
                sink.emit(ClientEvent::Error(msg.to_owned()));
            }
        }
        _ => {}
    }
}

fn emit_server_config_snapshot(
    session: &mut Session,
    config_json: &Value,
    record_clock: bool,
    sink: &EventSink,
) {
    if record_clock
        && let Some(server_time) = config_json.get("serverTime").and_then(Value::as_str)
        && let Some(server_ms) = parse_iso8601_utc_ms(server_time)
    {
        let offset = server_ms - now_epoch_ms() as i64;
        sink.emit(ClientEvent::ServerClockOffsetUpdated(offset));
    }
    if let Ok(cfg) = ServerConfigSnapshot::deserialize(config_json) {
        if let Some(ref env) = cfg.environment {
            session.effective_ack_window = resolve_ack_window(env.capabilities.ws_ack_window);
        }
        if let Some(stf) = cfg.shell_thread_families {
            session.shell_thread_families = stf;
        }
        if let Some(sos) = cfg.shell_older_settled {
            session.shell_older_settled = sos;
        }
        sink.emit(ClientEvent::ServerConfigLoaded(Box::new(cfg)));
    }
}

fn fallback_full_config_sub(session: &mut Session) {
    if session.config_sub_can_fallback_deltas {
        let _ = session.subscribe_server_config(false);
    }
}

fn update_and_emit_config_field(
    session: &mut Session,
    field: &str,
    value: Value,
    sink: &EventSink,
) {
    let Some(mut cfg_val) = session.wire_config_json.take() else {
        return;
    };
    if let Some(cfg) = cfg_val.as_object_mut() {
        cfg.insert(field.to_owned(), value);
        save_cached_server_config(&session.environment_id, &cfg_val);
        emit_server_config_snapshot(session, &cfg_val, false, sink);
    }
    session.wire_config_json = Some(cfg_val);
}

fn handle_server_config_stream_item(session: &mut Session, mut val: Value, sink: &EventSink) {
    let Some(ev_type) = val.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    match ev_type.as_str() {
        "snapshot" | "compactSnapshot" => {
            let Some(raw_cfg) = val.as_object_mut().and_then(|o| o.remove("config")) else {
                return;
            };
            let expanded = if ev_type == "compactSnapshot" {
                expand_compact_server_config(&raw_cfg)
            } else {
                raw_cfg
            };
            let is_initial = !session.config_received_initial;
            session.config_received_initial = true;
            save_cached_server_config(&session.environment_id, &expanded);
            emit_server_config_snapshot(session, &expanded, is_initial, sink);
            let mut cached = expanded;
            if let Some(obj) = cached.as_object_mut() {
                obj.remove("lastEventLoopStall");
            }
            session.wire_config_json = Some(cached);
        }
        "snapshotUnchanged" => {
            let rebuilt = session
                .wire_config_json
                .as_ref()
                .and_then(|cached| expand_snapshot_unchanged_config_json(cached, &val));
            let Some(mut expanded) = rebuilt else {
                fallback_full_config_sub(session);
                return;
            };
            let is_initial = !session.config_received_initial;
            session.config_received_initial = true;
            emit_server_config_snapshot(session, &expanded, is_initial, sink);
            if let Some(obj) = expanded.as_object_mut() {
                obj.remove("lastEventLoopStall");
            }
            session.wire_config_json = Some(expanded);
        }
        "providerStatuses" => {
            let Some(mut payload) = val.as_object_mut().and_then(|o| o.remove("payload")) else {
                return;
            };
            let Some(Value::Array(mut providers)) =
                payload.as_object_mut().and_then(|o| o.remove("providers"))
            else {
                return;
            };
            if let Some(profiles) = payload
                .get("modelCapabilityProfiles")
                .and_then(Value::as_object)
            {
                crate::protocol::expand_provider_model_capabilities_json(&mut providers, profiles);
            }
            update_and_emit_config_field(session, "providers", Value::Array(providers), sink);
        }
        "providerStatusDeltas" => {
            let Some(payload) = val.get("payload") else {
                return;
            };
            let Some(deltas) = payload.get("providers").and_then(Value::as_array) else {
                return;
            };
            let profiles = payload
                .get("modelCapabilityProfiles")
                .and_then(Value::as_object);
            let prev_providers = session
                .wire_config_json
                .as_ref()
                .and_then(|c| c.get("providers"))
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let Some(rebuilt) = apply_server_provider_deltas_json(prev_providers, deltas, profiles)
            else {
                fallback_full_config_sub(session);
                return;
            };
            update_and_emit_config_field(session, "providers", Value::Array(rebuilt), sink);
        }
        "checkStampsUpdated" => {
            // Update `checkedAt` timestamps inside the worker's cached config baseline WITHOUT
            // emitting `ServerConfigLoaded` so periodic provider polls cause zero UI re-renders.
            if let Some(stamps) = val
                .pointer("/payload/providers")
                .and_then(Value::as_array)
                && !stamps.is_empty()
            {
                let applied = session
                    .wire_config_json
                    .as_mut()
                    .and_then(|c| c.get_mut("providers"))
                    .and_then(Value::as_array_mut)
                    .is_some_and(|providers| {
                        apply_server_provider_check_stamps_json(providers, stamps)
                    });
                if !applied {
                    fallback_full_config_sub(session);
                }
            }
        }
        "discoveryUpdated" => {
            if let Some(payload) = val.get("payload")
                && let Some(mut cfg) = session.wire_config_json.take()
            {
                let prev_editors = cfg.get("availableEditors").cloned();
                apply_discovery_update_json(&mut cfg, payload);
                save_cached_server_config(&session.environment_id, &cfg);
                if cfg.get("availableEditors") != prev_editors.as_ref() {
                    emit_server_config_snapshot(session, &cfg, false, sink);
                }
                session.wire_config_json = Some(cfg);
            }
        }
        "settingsUpdated" => {
            if let Some(settings) = val
                .as_object_mut()
                .and_then(|o| o.get_mut("payload"))
                .and_then(Value::as_object_mut)
                .and_then(|p| p.remove("settings"))
            {
                update_and_emit_config_field(session, "settings", settings, sink);
            }
        }
        "hostPressureUpdated" => {
            if let Some(payload) = val.as_object_mut().and_then(|o| o.remove("payload"))
                && let Ok(pressure) = serde_json::from_value::<HostPressure>(payload)
            {
                sink.emit(ClientEvent::HostPressureUpdated(Box::new(pressure)));
            }
        }
        _ => {}
    }
}

pub(super) fn handle_shell_stream_item(session: &mut Session, mut val: Value, sink: &EventSink) {
    expand_shell_wire_value(&mut val);
    let Some(kind) = val.get("kind").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    if let Some(seq) = val.get("sequence").and_then(Value::as_u64) {
        session.shell_sequence = session.shell_sequence.max(seq);
    }
    match kind.as_str() {
        "snapshot" => {
            // `resolvedRepositoryIdentityRoots` marks a metadata-only project enrichment refresh
            // whose `projects` array is a subset and whose `threads`/`archivedThreads` are empty
            // (see `apps/server/src/orchestration-v2/ShellStream.ts` & `shellReducer.ts`).
            let is_enrichment = val.get("resolvedRepositoryIdentityRoots").is_some();
            if let Some(snap_val) = val.as_object_mut().and_then(|o| o.remove("snapshot"))
                && let Ok(mut snap) = serde_json::from_value::<ShellSnapshot>(snap_val)
            {
                snap.normalize_compact();
                if is_enrichment {
                    session.shell_project_identities = None;
                    if !snap.projects.is_empty() {
                        sink.emit(ClientEvent::ProjectsEnriched(snap.projects));
                    }
                } else {
                    session.shell_received_initial = true;
                    session.shell_resub_attempted = false;
                    session.shell_sequence = snap.snapshot_sequence;
                    if snap.event_log_id.is_some() {
                        session.shell_event_log_id = snap.event_log_id.clone();
                    }
                    session.shell_project_identities = snap
                        .project_identities
                        .clone()
                        .map(|id| (snap.snapshot_sequence, id));
                    sink.emit(ClientEvent::ShellLoaded(snap));
                }
            }
        }
        "snapshot-required" => {
            // Handled asynchronously by the worker loop so the socket stays live while the
            // gzipped HTTP snapshot downloads and falls back cleanly to WS if HTTP fails.
            session.needs_shell_http_refresh = true;
        }
        "synchronized" => {
            session.shell_received_initial = true;
            session.shell_resub_attempted = false;
            if let Some(through_seq) = val.get("throughSequence").and_then(Value::as_u64) {
                session.shell_sequence = session.shell_sequence.max(through_seq);
            }
            if let Some(log_id) = val
                .get("eventLogId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                session.shell_event_log_id = Some(log_id.to_owned());
            }
            sink.emit(ClientEvent::ShellSynchronized);
        }
        "project.updated" => {
            session.shell_project_identities = None;
            if let Some(proj_val) = val.as_object_mut().and_then(|o| o.remove("project"))
                && let Ok(proj) = serde_json::from_value::<ProjectShell>(proj_val)
            {
                sink.emit(ClientEvent::ProjectUpdated(Box::new(proj)));
            }
        }
        "project.removed" => {
            session.shell_project_identities = None;
            if let Some(id) = val.get("projectId").and_then(Value::as_str) {
                sink.emit(ClientEvent::ProjectRemoved(id.to_owned()));
            }
        }
        "thread.updated" => {
            let is_archive_loc = val.get("location").and_then(Value::as_str) == Some("archive");
            if let Some(mut thr_val) = val.as_object_mut().and_then(|o| o.remove("thread")) {
                let last_regen = thr_val
                    .as_object_mut()
                    .and_then(|o| o.remove("lastTitleRegeneration"))
                    .and_then(|v| {
                        serde_json::from_value::<crate::protocol::LastThreadTitleRegeneration>(v)
                            .ok()
                    });
                if let Ok(mut thr) = serde_json::from_value::<ThreadShell>(thr_val) {
                    thr.normalize_compact();
                    if is_archive_loc && thr.archived_at.is_none() {
                        thr.archived_at = Some(Box::<str>::from(thr.updated_at.as_str()));
                    }
                    let thread_id = thr.id.clone();
                    sink.emit(ClientEvent::ThreadUpdated(Box::new(thr)));
                    if let Some(outcome) = last_regen {
                        sink.emit(ClientEvent::ThreadTitleRegenerationOutcome {
                            thread_id,
                            outcome: Box::new(outcome),
                        });
                    }
                }
            }
        }
        "thread.patched" => {
            let id = val
                .get("threadId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let patch = val.as_object_mut().and_then(|o| o.remove("patch"));
            if let (Some(thread_id), Some(patch)) = (id, patch) {
                sink.emit(ClientEvent::ThreadPatched { thread_id, patch });
            }
        }
        "thread.removed" => {
            if let Some(id) = val.get("threadId").and_then(Value::as_str) {
                session.thread_sequences.remove(id);
                sink.emit(ClientEvent::ThreadRemoved(id.to_owned()));
            }
        }
        _ => {}
    }
}

pub(super) fn spawn_thread_snapshot_refresh(
    session: &Session,
    thread_id: &str,
    sink: &EventSink,
) {
    if thread_id.is_empty() {
        return;
    }
    let agent = session.agent.clone();
    let base_url = session.base_url.clone();
    let auth = session.auth.clone();
    let tid = thread_id.to_owned();
    let environment = session.environment_id.clone();
    let sink = sink.clone();
    thread::spawn(move || {
        if let Ok(detail) = fetch_thread(&agent, &base_url, &auth, &tid) {
            sink.emit(ClientEvent::ThreadSequenceUpdated {
                thread_id: tid.clone(),
                sequence: detail.snapshot_sequence,
            });
            emit_thread_projection(
                &environment,
                &tid,
                &detail.projection,
                detail.history_cursor,
                detail.has_more_history,
                &sink,
            );
        }
    });
}

pub(super) fn handle_thread_stream_item(
    session: &mut Session,
    thread_id: &str,
    val: Value,
    sink: &EventSink,
) {
    let Some(kind) = val.get("kind").and_then(Value::as_str).map(str::to_owned) else {
        return;
    };
    if let Some(seq) = val.get("sequence").and_then(Value::as_u64)
        && !thread_id.is_empty()
    {
        session
            .thread_sequences
            .entry(thread_id.to_owned())
            .and_modify(|s| *s = (*s).max(seq))
            .or_insert(seq);
        sink.emit(ClientEvent::ThreadSequenceUpdated {
            thread_id: thread_id.to_owned(),
            sequence: seq,
        });
    }
    match kind.as_str() {
        "snapshot" => match serde_json::from_value::<ThreadDetailSnapshot>(val) {
            Ok(mut snap) => {
                snap.projection.restore_deduped_bodies();
                if !thread_id.is_empty() {
                    session
                        .thread_sequences
                        .entry(thread_id.to_owned())
                        .and_modify(|s| *s = (*s).max(snap.snapshot_sequence))
                        .or_insert(snap.snapshot_sequence);
                    sink.emit(ClientEvent::ThreadSequenceUpdated {
                        thread_id: thread_id.to_owned(),
                        sequence: snap.snapshot_sequence,
                    });
                }
                emit_thread_projection(
                    &session.environment_id,
                    thread_id,
                    &snap.projection,
                    snap.history_cursor,
                    snap.has_more_history,
                    sink,
                );
            }
            Err(err) => {
                sink.emit(ClientEvent::Error(format!(
                    "Invalid thread snapshot: {err}"
                )));
            }
        },
        "event" => {
            let Some(ev) = val.get("event") else {
                return;
            };
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
            let Some(payload) = ev.get("payload") else {
                return;
            };
            match ev_type {
                "turn-item.updated" => {
                    let item_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
                    let item_status = payload.get("status").and_then(Value::as_str).unwrap_or("");
                    let input_intent = payload
                        .get("inputIntent")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let item_id = payload
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let message_id = payload
                        .get("messageId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let run_id = payload
                        .get("runId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);

                    // Cancelled user messages and held queued_turn items must stay out of history.
                    if item_type == "user_message"
                        && (item_status == "cancelled" || input_intent == "queued_turn")
                    {
                        if !item_id.is_empty() || message_id.is_some() {
                            sink.emit(ClientEvent::ThreadItemRemoved {
                                thread_id: thread_id.to_owned(),
                                item_id,
                                message_id,
                            });
                        }
                        return;
                    }

                    if item_type == "user_message"
                        && matches!(input_intent, "steer" | "promoted_queued_to_steer")
                    {
                        let mut ids = Vec::new();
                        if !item_id.is_empty() {
                            ids.push(item_id.clone());
                        }
                        if let Some(mid) = message_id.as_ref()
                            && !mid.is_empty()
                        {
                            ids.push(mid.clone());
                        }
                        if !ids.is_empty() {
                            sink.emit(ClientEvent::SteeredMessagesDetected { ids });
                        }
                    }

                    if let Some(change) = RunStopChange::from_item(payload) {
                        sink.emit(ClientEvent::ThreadRunStopChanged {
                            thread_id: thread_id.to_owned(),
                            change,
                        });
                    }
                    if let Some(item) = TimelineItem::from_turn_item_value(payload, &[]) {
                        sink.emit(ClientEvent::ThreadItemUpserted {
                            thread_id: thread_id.to_owned(),
                            item: Box::new(item),
                            run_id,
                        });
                    }
                }
                "run.created" | "run.updated" => {
                    if let Ok(run) = crate::protocol::ThreadRunRecord::deserialize(payload) {
                        let mut activity = crate::protocol::ThreadActivity::default();
                        activity.run(thread_id, &run);
                        sink.record_activity(&session.environment_id, thread_id, activity);
                    }
                    let run_id = payload
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let status = payload.get("status").and_then(Value::as_str).unwrap_or("");
                    let started_at = payload
                        .get("startedAt")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty());
                    let user_message_id = payload
                        .get("userMessageId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);

                    let is_rolled_back = status == "rolled_back";
                    let is_cancelled_before_start = status == "cancelled" && started_at.is_none();
                    let is_queued = status == "queued";
                    let is_starting = matches!(status, "preparing" | "starting" | "running");

                    if is_queued && !run_id.is_empty() {
                        session.queued_run_ids.insert(run_id.clone());
                    } else if matches!(
                        status,
                        "completed" | "failed" | "interrupted" | "cancelled" | "rolled_back"
                    ) {
                        session.queued_run_ids.remove(&run_id);
                    }

                    if (is_rolled_back || is_cancelled_before_start || is_queued)
                        && (!run_id.is_empty() || user_message_id.is_some())
                    {
                        sink.emit(ClientEvent::ThreadRunRemoved {
                            thread_id: thread_id.to_owned(),
                            run_id: run_id.clone(),
                            user_message_id,
                        });
                    }
                    if is_rolled_back
                        || is_queued
                        || is_cancelled_before_start
                        || (is_starting && session.queued_run_ids.remove(&run_id))
                    {
                        spawn_thread_snapshot_refresh(session, thread_id, sink);
                    }
                }
                "checkpoint.captured" => {
                    let checkpoint_id = payload
                        .get("id")
                        .or_else(|| payload.get("checkpointId"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let stale = payload.get("status").and_then(Value::as_str) == Some("stale");
                    let turn_count = if stale {
                        0
                    } else {
                        payload
                            .get("appRunOrdinal")
                            .and_then(Value::as_u64)
                            .unwrap_or(0) as u32
                    };
                    if !checkpoint_id.is_empty() {
                        sink.emit(ClientEvent::ThreadCheckpointCaptured {
                            thread_id: thread_id.to_owned(),
                            checkpoint_id,
                            turn_count,
                        });
                    }
                }
                "checkpoint.rollback-requested" => {
                    spawn_thread_snapshot_refresh(session, thread_id, sink);
                }
                "message.updated" => {
                    let role = payload.get("role").and_then(Value::as_str).unwrap_or("");
                    if role == "user"
                        && let Ok(msg) = crate::protocol::ConversationMessage::deserialize(payload)
                    {
                        let mut activity = crate::protocol::ThreadActivity::default();
                        activity.message(thread_id, &msg);
                        sink.record_activity(&session.environment_id, thread_id, activity);
                    }
                    let message_id = payload
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let text = payload
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let scheduled_task_id = payload
                        .get("scheduledTaskId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned);
                    if role == "user"
                        && !message_id.is_empty()
                        && let Some(text) = text
                    {
                        sink.emit(ClientEvent::ThreadMessageTextUpdated {
                            thread_id: thread_id.to_owned(),
                            message_id,
                            text: crate::custom::fences::strip_context(&text).to_owned(),
                            scheduled_task_id,
                        });
                    }
                }
                "runtime-request.updated" => {
                    if let Ok(req) = crate::protocol::RuntimeRequestRecord::deserialize(payload)
                        && !req.id.is_empty()
                    {
                        let status = if req.status == "pending"
                            && req.response_capability_type() == Some("not_resumable")
                        {
                            "expired".to_owned()
                        } else {
                            req.status.clone()
                        };
                        let response_mode = (req.response_capability_type() == Some("message"))
                            .then(|| "message".to_owned());
                        let answers = req.formatted_answers();
                        sink.emit(ClientEvent::RuntimeRequestUpdated {
                            thread_id: thread_id.to_owned(),
                            request_id: req.id,
                            status,
                            response_mode,
                            answers,
                        });
                    }
                }
                "subagent.updated" => {
                    if let Ok(subagent) = crate::protocol::ProjectedSubagent::deserialize(payload)
                        && !subagent.id.is_empty()
                    {
                        sink.emit(ClientEvent::ThreadSubagentUpdated {
                            thread_id: thread_id.to_owned(),
                            subagent: Box::new(subagent),
                        });
                    }
                }
                "node.updated" => {
                    let node_kind = payload.get("kind").and_then(Value::as_str).unwrap_or("");
                    let run_id_missing = payload.get("runId").is_none_or(Value::is_null);
                    if node_kind == "root_turn" && run_id_missing {
                        let status = payload
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let started_at = payload
                            .get("startedAt")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let completed_at = payload
                            .get("completedAt")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        if !status.is_empty() {
                            sink.emit(ClientEvent::ThreadRootNodeUpdated {
                                thread_id: thread_id.to_owned(),
                                status,
                                started_at,
                                completed_at,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        "text-delta" => {
            let target = val
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let id = val
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let mirror_item_id = val
                .get("mirrorItemId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let chunk = val
                .get("chunk")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let done = val.get("done").and_then(Value::as_bool).unwrap_or(false);
            if !id.is_empty() && (!chunk.is_empty() || done) {
                sink.emit(ClientEvent::ThreadTextDelta {
                    thread_id: thread_id.to_owned(),
                    target,
                    id,
                    mirror_item_id,
                    chunk,
                    done,
                });
            }
        }
        _ => {}
    }
}

/// Combines the root patch and any tracked nested repository patches returned by
/// `orchestration.getTurnDiff` / `orchestration.getFullThreadDiff`, prefixing nested
/// repo paths with their `relativePath` so every file stays distinguishable.
fn merge_thread_turn_diff(val: Value) -> Option<String> {
    val.get("diff").and_then(Value::as_str)?;
    let res = serde_json::from_value::<ThreadDiffResponse>(val).ok()?;
    let mut parts: Vec<String> = Vec::new();
    if !res.diff.trim().is_empty() {
        parts.push(res.diff);
    }
    for repo in res.repositories {
        if repo.diff.trim().is_empty() {
            continue;
        }
        let rel = repo.relative_path.trim().trim_start_matches("./").trim_end_matches('/');
        if rel.is_empty() || rel == "." {
            parts.push(repo.diff);
        } else {
            parts.push(prefix_repository_diff(&repo.diff, rel));
        }
    }
    Some(parts.join("\n"))
}

fn prefix_repository_diff(diff: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(diff.len() + 64);
    for line in diff.split_inclusive('\n') {
        let (body, ending) = match line.strip_suffix('\n') {
            Some(stripped) => (stripped, "\n"),
            None => (line, ""),
        };
        if let Some(rest) = body.strip_prefix("diff --git a/")
            && let Some((a, b)) = rest.split_once(" b/")
        {
            out.push_str("diff --git a/");
            out.push_str(prefix);
            out.push('/');
            out.push_str(a);
            out.push_str(" b/");
            out.push_str(prefix);
            out.push('/');
            out.push_str(b);
            out.push_str(ending);
        } else if let Some(path) = body.strip_prefix("--- a/") {
            out.push_str("--- a/");
            out.push_str(prefix);
            out.push('/');
            out.push_str(path);
            out.push_str(ending);
        } else if let Some(path) = body.strip_prefix("+++ b/") {
            out.push_str("+++ b/");
            out.push_str(prefix);
            out.push('/');
            out.push_str(path);
            out.push_str(ending);
        } else if let Some(path) = body.strip_prefix("rename from ") {
            out.push_str("rename from ");
            out.push_str(prefix);
            out.push('/');
            out.push_str(path);
            out.push_str(ending);
        } else if let Some(path) = body.strip_prefix("rename to ") {
            out.push_str("rename to ");
            out.push_str(prefix);
            out.push('/');
            out.push_str(path);
            out.push_str(ending);
        } else {
            out.push_str(line);
        }
    }
    out
}

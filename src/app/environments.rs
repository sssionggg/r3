#![forbid(unsafe_code)]

//! Simultaneous multi-environment live session pool, zero-latency environment hot-swapping,
//! local environment lifecycle, route failover/learning, and peer-link orchestration.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use rune::TextEdit;

use super::active_workspace::{ActiveWorkspace, GitDraft, VcsAction};
use super::automations::{TaskForm, WorkflowDefinitionsState, WorkflowReply};
use super::browser::Browser;
use super::env_catalog::{
    build_connect_route_targets, clear_catalog_tokens_for_env, find_matching_route_id,
    higher_priority_probe_targets, make_direct_route, make_relay_route, make_ssh_route,
    merge_learned_routes, move_route, normalize_origin, rebind_loopback_route_port,
    remove_route_and_dependents, upsert_catalog_environment,
};
use super::file_edit::UnsavedFile;
use super::idle_cache::SeenThreadRun;
use super::issue_detail::IssueView;
use super::message_drafts::{ComposerContent, ComposerDrafts};
use super::other_servers::{OtherServer, Reach};
use super::pr_review::PrReviews;
use super::requests::RuntimeRequests;
use super::terminals::Terminals;
use super::{
    ActiveModal, AppState, ComposerStashEntry, ConnectionState, FeedState, InFlightLaunch,
    OpenPullRequestView, RightPanelSurface, ThreadHistoryState, ThreadRightPanelState,
    UsageWindow, WorkspaceTab,
};
use crate::client::{ClientCommand, MessageDraft, ServerBridge};
use crate::protocol::{
    AssistantCitation, AuthAccessSnapshot, CachedThreadPage, DefaultModels, EnvironmentDescriptor,
    GuestShareListEntry, HostPressure, IssueDetail, IssueEntry, OlderSettledSummary,
    PeerLinkAccess, PeerLinkSummary, ProjectedSubagent,
    ProviderOptionDescriptor, PullRequestEntry, QueuedRunItem, ResolvedThreadPr, RunStops,
    ScheduledTaskSummary, ScriptSettings, ServerDirectEndpoint, ServerProvider, ThreadSearchMatch,
    ThreadShell, TimelineItem, UsageSummary, VcsRef, VcsStatus, WorkflowRunsSnapshot,
    WorktreeSetupSnapshot,
};
use crate::ssh::ActiveSshTunnelInfo;
use crate::storage::{
    CatalogRoute, EnvironmentsViewMode, RouteAuth, RouteKind, SavedSshTarget,
};
use crate::t3_connect::HostCloudLinkState;
use crate::tracked::{TrackedMap, TrackedSet, TrackedVec};

/// Full live per-environment session state stored inside a pooled `OtherServer` when that
/// environment is connected in the background, and swapped in O(1) with `AppState` when focused.
pub struct EnvironmentSessionData {
    pub connection: ConnectionState,
    pub connected_via_t3_connect: bool,
    pub last_connected_server_key: Option<String>,
    pub environment: EnvironmentDescriptor,
    pub active_route_id: Option<String>,
    pub refused_route_ids: Vec<String>,
    pub direct_endpoints: Vec<ServerDirectEndpoint>,
    pub auth_access: AuthAccessSnapshot,
    pub peer_links: Vec<PeerLinkSummary>,
    pub peer_links_loading: bool,
    pub peer_links_error: Option<String>,
    pub guest_shares: Vec<GuestShareListEntry>,
    pub guest_shares_loading: bool,
    pub guest_shares_error: Option<String>,
    pub host_cloud_link_state: Option<HostCloudLinkState>,
    pub providers: TrackedVec<ServerProvider>,
    pub fetched_workspace_snapshots: Vec<super::workspace_snapshots::FetchedWorkspaceSnapshot>,
    pub workspace_snapshot_refreshes:
        HashMap<(String, String), super::workspace_snapshots::WorkspaceSnapshotRefreshState>,
    pub default_models: DefaultModels,
    pub fast_worktree_checkout: bool,
    pub server_settings: crate::protocol::ServerRuntimeSettings,
    pub confirmed_server_settings: Option<crate::protocol::ServerRuntimeSettings>,
    pub updating_providers: HashSet<String>,
    pub provider_auth_states: HashMap<String, crate::protocol::ProviderAuthState>,
    pub provider_auth_busy: HashSet<String>,
    pub latest_server_release: Option<crate::protocol::ServerNpmRelease>,
    pub server_release_checking: bool,
    pub server_updating: bool,
    pub storage_cleanup_running: bool,
    pub last_storage_cleanup: Option<crate::protocol::StorageCleanupReport>,
    pub db_storage: Option<crate::protocol::DatabaseStorageStatus>,
    pub db_storage_loading: bool,
    pub db_reclaiming: bool,
    pub thread_agent_tools: HashMap<String, crate::protocol::AgentToolsList>,
    pub thread_agent_tools_loading: HashSet<String>,
    pub thread_agent_tools_reload_pending: HashSet<String>,
    pub thread_tool_overrides_saving: HashSet<String>,
    pub model_capability_profiles: TrackedMap<String, Vec<ProviderOptionDescriptor>>,
    pub archived_threads: TrackedVec<ThreadShell>,
    pub older_settled: Option<OlderSettledSummary>,
    pub older_settled_loading: bool,
    pub older_settled_exhausted: bool,
    pub older_settled_error: Option<String>,
    pub older_settled_cursor: Option<(String, Option<String>)>,
    pub older_settled_cursor_scope: Option<String>,
    pub timelines: TrackedMap<String, TrackedVec<TimelineItem>>,
    pub timeline_lru: VecDeque<String>,
    pub timeline_run_ids: HashMap<String, HashMap<String, String>>,
    pub thread_subagents: HashMap<String, Vec<ProjectedSubagent>>,
    pub loading_threads: HashSet<String>,
    pub cached_thread_pages: HashMap<String, Arc<CachedThreadPage>>,
    pub cached_thread_page_order: VecDeque<String>,
    pub thread_sequences: HashMap<String, u64>,
    pub selected_thread: Option<String>,
    pub selected_draft_was_listed: bool,
    pub draft_threads: HashSet<String>,
    pub draft_thread_worktree: HashMap<String, bool>,
    pub draft_thread_base_ref: HashMap<String, String>,
    pub draft_thread_pr_links: HashMap<String, ResolvedThreadPr>,
    pub forked_worktree_pending: HashSet<String>,
    pub in_flight_launches: HashMap<String, InFlightLaunch>,
    pub pending_worktree_base: HashMap<String, String>,
    pub pending_title_regenerations: HashMap<String, String>,
    pub project_default_branches: HashMap<String, String>,
    pub background_launched_threads: HashSet<String>,
    pub background_side_sub_threads: HashSet<String>,
    pub optimistic_running_threads: HashMap<String, Instant>,
    pub composer_content: ComposerContent,
    pub composer_drafts: ComposerDrafts,
    pub composer_citations: Vec<AssistantCitation>,
    pub composer_citation_drafts: HashMap<String, Vec<AssistantCitation>>,
    pub composer_aside: Option<ComposerContent>,
    pub returned_messages: HashMap<String, ComposerContent>,
    pub composer_stashes: Vec<ComposerStashEntry>,
    pub prompt_history: HashMap<String, Vec<String>>,
    pub side_chat_composers: HashMap<String, TextEdit>,
    pub side_chat_citations: HashMap<String, Vec<AssistantCitation>>,
    pub popout_composers: HashMap<String, TextEdit>,
    pub queued_runs: HashMap<String, Vec<QueuedRunItem>>,
    pub active_run_ids: HashMap<String, String>,
    pub run_stops: HashMap<String, RunStops>,
    pub force_stopping: HashSet<String>,
    pub worktree_setups: HashMap<String, WorktreeSetupSnapshot>,
    pub prompt_suggestions: HashMap<String, crate::protocol::PromptSuggestion>,
    pub dismissed_prompt_suggestions: HashMap<String, String>,
    pub runtime_requests: RuntimeRequests,
    pub secret_inputs: HashMap<String, TextEdit>,
    pub secret_field_inputs: HashMap<(String, String), TextEdit>,
    pub pull_requests: TrackedVec<PullRequestEntry>,
    pub pr_viewers: HashMap<String, String>,
    pub pr_last_refreshed_at: Option<Instant>,
    pub pr_done_last_refreshed_at: Option<Instant>,
    pub prs_loaded_once: bool,
    pub pr_refresh_epoch: u64,
    pub pr_refresh_expected_batches: usize,
    pub pr_refresh_received_batches: usize,
    pub pr_refresh_includes_done: bool,
    pub pr_refresh_incomplete: bool,
    pub pr_refresh_covered_projects: Vec<String>,
    pub pr_refresh_errored_projects: HashSet<String>,
    pub pr_refresh_seen_keys: HashSet<(String, u64)>,
    pub pr_refresh_error: Option<String>,
    pub pr_reply: TextEdit,
    pub pr_comment: TextEdit,
    pub pr_reply_drafts: HashMap<(String, String), TextEdit>,
    pub pr_reviews: PrReviews,
    pub pr_quick_fix_threads: HashMap<(String, u64), String>,
    pub issues: TrackedVec<IssueEntry>,
    pub issue_last_refreshed_at: Option<Instant>,
    pub issues_loaded_once: bool,
    pub issue_refresh_epoch: u64,
    pub issue_refresh_epoch_started: u64,
    pub issue_refresh_settled: u64,
    pub issue_refresh_error: Option<String>,
    pub issue_details: HashMap<String, IssueDetail>,
    pub issue_detail_loaded_at: HashMap<String, Instant>,
    pub issue_detail_order: VecDeque<String>,
    pub workflows: WorkflowRunsSnapshot,
    pub workflows_feed: FeedState,
    pub workflow_replies: HashMap<(String, String), WorkflowReply>,
    pub workflow_defs: WorkflowDefinitionsState,
    pub scheduled_tasks: Vec<ScheduledTaskSummary>,
    pub scheduled_tasks_feed: FeedState,
    pub scheduled_tasks_subscribed: bool,
    pub scheduled_tasks_zone: Option<String>,
    pub starting_tasks: HashSet<String>,
    pub rotating_webhook_tasks: HashSet<String>,
    pub webhook_deliveries_task: Option<String>,
    pub webhook_deliveries: Vec<crate::protocol::ScheduledTaskWebhookDeliverySummary>,
    pub webhook_deliveries_loading: bool,
    pub webhook_deliveries_error: Option<String>,
    pub selected_webhook_delivery_id: Option<String>,
    pub selected_webhook_delivery: Option<crate::protocol::ScheduledTaskWebhookDelivery>,
    pub selected_webhook_delivery_loading: bool,
    pub task_drafts: HashMap<Option<String>, TaskForm>,
    pub usage_summary: Arc<UsageSummary>,
    pub usage_cache: HashMap<UsageWindow, Arc<UsageSummary>>,
    pub usage_loading: bool,
    pub usage_error: Option<String>,
    pub status_bar_usage: Option<Arc<UsageSummary>>,
    pub wrapped_history: Option<Box<crate::protocol::WrappedHistory>>,
    pub wrapped_loading: bool,
    pub wrapped_error: Option<String>,
    pub host_pressure: Option<HostPressure>,
    pub host_resources: super::HostResourcesState,
    pub server_clock_offset_ms: Option<i64>,
    pub available_editors: Vec<String>,
    pub preferred_editor: Option<String>,
    pub scratch_workspace_root: Option<String>,
    pub new_projects_root: Option<String>,
    pub add_project_base_directory: Option<String>,
    pub ghq_clone_layout: bool,
    pub offered_source_control_providers: HashMap<String, bool>,
    pub script_settings: ScriptSettings,
    pub right_panel_by_thread: HashMap<String, ThreadRightPanelState>,
    pub closed_right_panel_tabs: Vec<(String, RightPanelSurface)>,
    pub unsaved_files: HashMap<(String, String), UnsavedFile>,
    pub last_open_files: HashMap<String, String>,
    pub git_drafts: HashMap<String, GitDraft>,
    pub shown_workspace: ActiveWorkspace,
    pub vcs_status: Option<VcsStatus>,
    pub vcs_error: Option<String>,
    pub vcs_in_flight: HashMap<String, VcsAction>,
    pub vcs_refs: Vec<VcsRef>,
    pub terminals: Terminals,
    pub browser: Box<Browser>,
    pub active_ssh_tunnel: Option<ActiveSshTunnelInfo>,
    pub thread_search_matches: HashMap<String, ThreadSearchMatch>,
    pub thread_search_extra_threads: Vec<ThreadShell>,
    pub thread_search_pending: bool,
    pub failed_launch_drafts: HashMap<String, MessageDraft>,
    pub observed_completed_at: TrackedMap<String, String>,
    pub thread_completed_unseen: TrackedSet<String>,
    pub seen_thread_runs: HashMap<String, SeenThreadRun>,
    pub thread_history: HashMap<String, ThreadHistoryState>,
    pub steered_message_ids: HashSet<String>,
    pub fresh_session_armed_threads: HashSet<String>,
    pub active_pr_view: Option<OpenPullRequestView>,
    pub cached_pr_views: HashMap<String, OpenPullRequestView>,
    pub cached_pr_view_order: VecDeque<String>,
    pub pr_page_key: Option<String>,
    pub issue_view: Option<IssueView>,
    pub issue_comment: TextEdit,
    pub issue_action_busy: Option<String>,
    pub issue_linked_threads: HashMap<String, Vec<crate::protocol::IssueLinkedThread>>,
    pub issue_linked_threads_loading: HashSet<String>,
    pub draft_server_key: Option<String>,
    pub draft_uploaded_at: HashMap<String, i64>,
    pub drafts_hydrated: bool,
    pub stale_timeline_threads: HashSet<String>,
    pub new_task: TaskForm,
    pub guest_share_urls: HashMap<String, String>,
    pub thread_changes: super::thread_changes::ThreadChangeSync,
    pub master: super::MasterThreadState,
}

impl Default for EnvironmentSessionData {
    fn default() -> Self {
        Self {
            connection: ConnectionState::Disconnected,
            connected_via_t3_connect: false,
            last_connected_server_key: None,
            environment: EnvironmentDescriptor::disconnected(),
            active_route_id: None,
            refused_route_ids: Vec::new(),
            direct_endpoints: Vec::new(),
            auth_access: AuthAccessSnapshot::default(),
            peer_links: Vec::new(),
            peer_links_loading: false,
            peer_links_error: None,
            guest_shares: Vec::new(),
            guest_shares_loading: false,
            guest_shares_error: None,
            host_cloud_link_state: None,
            providers: TrackedVec::default(),
            fetched_workspace_snapshots: Vec::new(),
            workspace_snapshot_refreshes: HashMap::new(),
            default_models: DefaultModels::default(),
            fast_worktree_checkout: false,
            server_settings: crate::protocol::ServerRuntimeSettings::default(),
            confirmed_server_settings: None,
            updating_providers: HashSet::new(),
            provider_auth_states: HashMap::new(),
            provider_auth_busy: HashSet::new(),
            latest_server_release: None,
            server_release_checking: false,
            server_updating: false,
            storage_cleanup_running: false,
            last_storage_cleanup: None,
            db_storage: None,
            db_storage_loading: false,
            db_reclaiming: false,
            thread_agent_tools: HashMap::new(),
            thread_agent_tools_loading: HashSet::new(),
            thread_agent_tools_reload_pending: HashSet::new(),
            thread_tool_overrides_saving: HashSet::new(),
            model_capability_profiles: TrackedMap::default(),
            archived_threads: TrackedVec::default(),
            older_settled: None,
            older_settled_loading: false,
            older_settled_exhausted: false,
            older_settled_error: None,
            older_settled_cursor: None,
            older_settled_cursor_scope: None,
            timelines: TrackedMap::default(),
            timeline_lru: VecDeque::new(),
            timeline_run_ids: HashMap::new(),
            thread_subagents: HashMap::new(),
            loading_threads: HashSet::new(),
            cached_thread_pages: HashMap::new(),
            cached_thread_page_order: VecDeque::new(),
            thread_sequences: HashMap::new(),
            selected_thread: None,
            selected_draft_was_listed: false,
            draft_threads: HashSet::new(),
            draft_thread_worktree: HashMap::new(),
            draft_thread_base_ref: HashMap::new(),
            draft_thread_pr_links: HashMap::new(),
            forked_worktree_pending: HashSet::new(),
            in_flight_launches: HashMap::new(),
            pending_worktree_base: HashMap::new(),
            pending_title_regenerations: HashMap::new(),
            project_default_branches: HashMap::new(),
            background_launched_threads: HashSet::new(),
            background_side_sub_threads: HashSet::new(),
            optimistic_running_threads: HashMap::new(),
            composer_content: ComposerContent::default(),
            composer_drafts: ComposerDrafts::default(),
            composer_citations: Vec::new(),
            composer_citation_drafts: HashMap::new(),
            composer_aside: None,
            returned_messages: HashMap::new(),
            composer_stashes: Vec::new(),
            prompt_history: HashMap::new(),
            side_chat_composers: HashMap::new(),
            side_chat_citations: HashMap::new(),
            popout_composers: HashMap::new(),
            queued_runs: HashMap::new(),
            active_run_ids: HashMap::new(),
            run_stops: HashMap::new(),
            force_stopping: HashSet::new(),
            worktree_setups: HashMap::new(),
            prompt_suggestions: HashMap::new(),
            dismissed_prompt_suggestions: HashMap::new(),
            runtime_requests: RuntimeRequests::default(),
            secret_inputs: HashMap::new(),
            secret_field_inputs: HashMap::new(),
            pull_requests: TrackedVec::default(),
            pr_viewers: HashMap::new(),
            pr_last_refreshed_at: None,
            pr_done_last_refreshed_at: None,
            prs_loaded_once: false,
            pr_refresh_epoch: 0,
            pr_refresh_expected_batches: 0,
            pr_refresh_received_batches: 0,
            pr_refresh_includes_done: true,
            pr_refresh_incomplete: false,
            pr_refresh_covered_projects: Vec::new(),
            pr_refresh_errored_projects: HashSet::new(),
            pr_refresh_seen_keys: HashSet::new(),
            pr_refresh_error: None,
            pr_reply: TextEdit::default(),
            pr_comment: TextEdit::default(),
            pr_reply_drafts: HashMap::new(),
            pr_reviews: PrReviews::default(),
            pr_quick_fix_threads: HashMap::new(),
            issues: TrackedVec::default(),
            issue_last_refreshed_at: None,
            issues_loaded_once: false,
            issue_refresh_epoch: 0,
            issue_refresh_epoch_started: 0,
            issue_refresh_settled: 0,
            issue_refresh_error: None,
            issue_details: HashMap::new(),
            issue_detail_loaded_at: HashMap::new(),
            issue_detail_order: VecDeque::new(),
            workflows: WorkflowRunsSnapshot::default(),
            workflows_feed: FeedState::default(),
            workflow_replies: HashMap::new(),
            workflow_defs: WorkflowDefinitionsState::default(),
            scheduled_tasks: Vec::new(),
            scheduled_tasks_feed: FeedState::default(),
            scheduled_tasks_subscribed: false,
            scheduled_tasks_zone: None,
            starting_tasks: HashSet::new(),
            rotating_webhook_tasks: HashSet::new(),
            webhook_deliveries_task: None,
            webhook_deliveries: Vec::new(),
            webhook_deliveries_loading: false,
            webhook_deliveries_error: None,
            selected_webhook_delivery_id: None,
            selected_webhook_delivery: None,
            selected_webhook_delivery_loading: false,
            task_drafts: HashMap::new(),
            usage_summary: Arc::new(UsageSummary::default()),
            usage_cache: HashMap::new(),
            usage_loading: false,
            usage_error: None,
            status_bar_usage: None,
            wrapped_history: None,
            wrapped_loading: false,
            wrapped_error: None,
            host_pressure: None,
            host_resources: super::HostResourcesState::default(),
            server_clock_offset_ms: None,
            available_editors: Vec::new(),
            preferred_editor: None,
            scratch_workspace_root: None,
            new_projects_root: None,
            add_project_base_directory: None,
            ghq_clone_layout: false,
            offered_source_control_providers: HashMap::new(),
            script_settings: ScriptSettings::default(),
            right_panel_by_thread: HashMap::new(),
            closed_right_panel_tabs: Vec::new(),
            unsaved_files: HashMap::new(),
            last_open_files: HashMap::new(),
            git_drafts: HashMap::new(),
            shown_workspace: ActiveWorkspace::default(),
            vcs_status: None,
            vcs_error: None,
            vcs_in_flight: HashMap::new(),
            vcs_refs: Vec::new(),
            terminals: Terminals::default(),
            browser: Box::new(Browser::default()),
            active_ssh_tunnel: None,
            thread_search_matches: HashMap::new(),
            thread_search_extra_threads: Vec::new(),
            thread_search_pending: false,
            failed_launch_drafts: HashMap::new(),
            observed_completed_at: TrackedMap::default(),
            thread_completed_unseen: TrackedSet::default(),
            seen_thread_runs: HashMap::new(),
            thread_history: HashMap::new(),
            steered_message_ids: HashSet::new(),
            fresh_session_armed_threads: HashSet::new(),
            active_pr_view: None,
            cached_pr_views: HashMap::new(),
            cached_pr_view_order: VecDeque::new(),
            pr_page_key: None,
            issue_view: None,
            issue_comment: TextEdit::default(),
            issue_action_busy: None,
            issue_linked_threads: HashMap::new(),
            issue_linked_threads_loading: HashSet::new(),
            draft_server_key: None,
            draft_uploaded_at: HashMap::new(),
            drafts_hydrated: false,
            stale_timeline_threads: HashSet::new(),
            new_task: TaskForm::default(),
            guest_share_urls: HashMap::new(),
            thread_changes: super::thread_changes::ThreadChangeSync::default(),
            master: super::MasterThreadState::default(),
        }
    }
}

impl EnvironmentSessionData {
    /// Summarizes unsaved work preserved inside a pooled background environment.
    pub fn unsaved_work_items(&self, keeps_drafts: bool) -> Vec<String> {
        let mut losses = Vec::new();
        let file_count = self.unsaved_files.len();
        match file_count {
            0 => {}
            1 => losses.push("1 unsaved file edit".to_owned()),
            n => losses.push(format!("{n} unsaved file edits")),
        }
        let has_drafts = !self.composer_content.is_empty()
            || !self.composer_citations.is_empty()
            || self.composer_drafts.values().any(|d| !d.is_empty())
            || self.composer_aside.as_ref().is_some_and(|d| !d.is_empty())
            || self.returned_messages.values().any(|d| !d.is_empty())
            || !self.composer_stashes.is_empty()
            || self.composer_citation_drafts.values().any(|c| !c.is_empty())
            || self.side_chat_citations.values().any(|c| !c.is_empty())
            || self
                .side_chat_composers
                .values()
                .chain(self.popout_composers.values())
                .any(|e| !e.text.trim().is_empty());
        let has_master_draft = !self.master.input.text.trim().is_empty()
            || !self.master.attachments.is_empty()
            || !self.master.attached_threads.is_empty()
            || !self.master.attached_projects.is_empty()
            || self.master.pending_launch.is_some();
        if !keeps_drafts && has_drafts {
            losses.push("unsent drafts".to_owned());
        } else if has_master_draft {
            losses.push("unsent Hub message".to_owned());
        }
        if !self.pr_reply.text.trim().is_empty()
            || !self.pr_comment.text.trim().is_empty()
            || self.pr_reply_drafts.values().any(|e| !e.text.trim().is_empty())
        {
            losses.push("unsent pull request replies".to_owned());
        }
        if !self.issue_comment.text.trim().is_empty() {
            losses.push("an unsent issue comment".to_owned());
        }
        if self.pr_reviews.has_unsent() {
            losses.push("an unsent pull request review".to_owned());
        }
        if self
            .git_drafts
            .values()
            .any(|d| !d.commit_message.trim().is_empty() || !d.new_branch_name.trim().is_empty())
        {
            losses.push("unsent Git notes".to_owned());
        }
        let has_partial = self.runtime_requests.drafts.values().any(|qs| {
            qs.values().any(|draft| match draft {
                super::QuestionDraft::Selected(v) => !v.is_empty(),
                super::QuestionDraft::Custom(e) => !e.text.trim().is_empty(),
            })
        }) || self
            .workflow_replies
            .values()
            .any(|r| r.sending.is_none() && !r.reason.text.trim().is_empty());
        if has_partial {
            losses.push("unsubmitted answers".to_owned());
        }
        if self.workflow_defs.is_dirty()
            || self
                .task_drafts
                .iter()
                .any(|(id, form)| id.is_some() && form.is_changed())
        {
            losses.push("unsaved automation changes".to_owned());
        }
        losses
    }
}

/// Interactive selection in the Settings -> Environments GPU Map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MapSelection {
    ThisDevice,
    Environment(String),
    PeerLink { source_id: String, target_id: String },
}

/// Interactive viewport & filter state for Settings -> Environments (Map and List views).
#[derive(Clone, Debug)]
pub struct EnvMapState {
    pub selected: Option<MapSelection>,
    pub search: TextEdit,
    pub zoom: f32,
    pub pan: [f32; 2],
    pub help_open: bool,
    pub expanded_list_envs: HashSet<String>,
}

impl Default for EnvMapState {
    fn default() -> Self {
        Self {
            selected: None,
            search: TextEdit::default(),
            zoom: 1.0,
            pan: [0.0, 0.0],
            help_open: false,
            expanded_list_envs: HashSet::new(),
        }
    }
}

/// Immutable snapshot of an in-flight peer-link request captured at submit time so mutating
/// dialog UI fields while busy can never redirect access grants or reverse links to another host.
#[derive(Clone, Debug)]
pub struct InFlightPeerLink {
    pub source_env_id: String,
    pub target_env_id: Option<String>,
    pub manual_mode: bool,
    pub access: PeerLinkAccess,
    pub also_link_back: bool,
    pub linking_reverse: bool,
    pub pending_mint_id: Option<u64>,
    pub pending_link_id: Option<u64>,
    pub expected_mint_from: Option<String>,
    pub expected_link_from: Option<String>,
}

/// Dialog state for linking one environment to another (`peerLinks.link`).
#[derive(Clone, Debug)]
pub struct LinkEnvironmentDialogState {
    pub source_env_id: String,
    pub target_env_id: Option<String>,
    pub manual_mode: bool,
    pub manual_url: TextEdit,
    pub manual_code: TextEdit,
    pub access: PeerLinkAccess,
    pub also_link_back: bool,
    pub busy: bool,
    pub error: Option<String>,
    pub in_flight: Option<InFlightPeerLink>,
}

impl LinkEnvironmentDialogState {
    pub fn new(source_env_id: String, target_env_id: Option<String>) -> Self {
        Self {
            source_env_id,
            target_env_id,
            manual_mode: false,
            manual_url: TextEdit::default(),
            manual_code: TextEdit::default(),
            access: PeerLinkAccess::ApprovalRequired,
            also_link_back: false,
            busy: false,
            error: None,
            in_flight: None,
        }
    }
}

/// Dialog state for linking a mesh of several environments together (`Link several…`).
#[derive(Clone, Debug)]
pub struct LinkSeveralDialogState {
    pub selected_env_ids: HashSet<String>,
    pub access: PeerLinkAccess,
    pub busy: bool,
    pub completed: usize,
    pub total: usize,
    pub errors: Vec<String>,
    pub queue: VecDeque<(String, String)>,
    pub active_pair: Option<(String, String)>,
    pub active_mint_id: Option<u64>,
    pub active_link_id: Option<u64>,
    pub in_flight_access: Option<PeerLinkAccess>,
}

impl Default for LinkSeveralDialogState {
    fn default() -> Self {
        Self {
            selected_env_ids: HashSet::new(),
            access: PeerLinkAccess::ApprovalRequired,
            busy: false,
            completed: 0,
            total: 0,
            errors: Vec::new(),
            queue: VecDeque::new(),
            active_pair: None,
            active_mint_id: None,
            active_link_id: None,
            in_flight_access: None,
        }
    }
}

/// Unified read-only summary of one known/connected environment for UI surfaces (Environments Map,
/// List, Toolbar pill, Rail status, Draft Hero picker, Sidebar filter, Hub scope pickers).
#[derive(Clone, Debug)]
pub struct ConnectedEnvSummary {
    pub environment_id: String,
    pub label: String,
    pub machine_kind: String,
    pub is_local: bool,
    pub is_focused: bool,
    pub enabled: bool,
    pub pinned: bool,
    pub reach: Reach,
    pub active_route_id: Option<String>,
    pub refused_route_ids: Vec<String>,
    pub routes: Vec<CatalogRoute>,
    pub peer_links: Vec<PeerLinkSummary>,
    pub peer_links_loading: bool,
    pub peer_links_error: Option<String>,
    pub project_count: usize,
    pub thread_count: usize,
}

impl AppState {
    /// Returns the host-wide bridge (discovery, local server management, Clerk auth), falling back
    /// to `self.bridge` in unit tests where `system_bridge` is `None`.
    pub(crate) fn host_bridge(&self) -> Option<&ServerBridge> {
        self.system_bridge.as_ref().or(self.bridge.as_ref())
    }

    /// Returns the live `ServerBridge` for any connected environment (`focused` or pooled).
    pub(crate) fn bridge_for_env(&self, env_id: &str) -> Option<&ServerBridge> {
        if !env_id.is_empty() && self.environment.environment_id == env_id {
            return self.bridge.as_ref();
        }
        self.other_servers
            .get(env_id)
            .and_then(|o| o.bridge.as_ref())
    }

    /// Sends a `ClientCommand` to the specific environment's live bridge.
    pub(crate) fn send_to_env(&self, env_id: &str, cmd: ClientCommand) -> bool {
        if let Some(bridge) = self.bridge_for_env(env_id) {
            bridge.try_send(cmd)
        } else {
            false
        }
    }

    /// Drains events from the host-wide `system_bridge` (local server discovery, managed local
    /// server lifecycle, SSH host discovery, Clerk account auth & T3 Connect environment list).
    /// Tagged separately so system errors (e.g. Clerk failures) never clobber `self.connection`
    /// or share `cancelled_connects` with environment sessions.
    pub fn poll_system_bridge(&mut self) -> bool {
        let events = match self.system_bridge.as_ref() {
            Some(bridge) => bridge.drain(),
            None => return false,
        };
        if events.is_empty() {
            return false;
        }
        for ev in events {
            self.apply_system_event(ev);
        }
        true
    }

    fn apply_system_event(&mut self, event: crate::client::ClientEvent) {
        use crate::client::ClientEvent;
        match event {
            ClientEvent::CloudAccountTokenRotated(token) => {
                self.cloud_token_rotated(super::other_servers::TokenRotationSource::System, token);
            }
            ClientEvent::Error(err) => {
                let cloud_was_busy = std::mem::take(&mut self.cloud_busy);
                self.finish_refresh_spin(super::RefreshTarget::CloudEnvironments);
                self.finish_refresh_spin(super::RefreshTarget::LocalServers);
                self.finish_refresh_spin(super::RefreshTarget::SshHosts);
                if cloud_was_busy || self.active_modal == ActiveModal::Connect {
                    self.report_connect_problem(err);
                } else {
                    self.set_error_banner(err);
                }
            }
            ClientEvent::Notice(msg) => self.set_notice_banner(msg),
            other => self.apply_event(other),
        }
    }

    /// Polls the dedicated additive connect bridge (`+ Add environment`). Promotes the new
    /// environment to focus ONLY when `ClientEvent::Connected` arrives; failures, refusals, or
    /// cancellation leave the currently focused environment and all pooled machines untouched.
    pub fn poll_pending_additive_bridge(&mut self) -> bool {
        use crate::client::ClientEvent;
        let events = match self.pending_additive_bridge.as_ref() {
            Some(bridge) => bridge.drain(),
            None => return false,
        };
        if events.is_empty() {
            return false;
        }
        let mut iter = events.into_iter();
        while let Some(ev) = iter.next() {
            match ev {
                ClientEvent::Connecting(status) => {
                    self.pending_additive_status = Some(status);
                }
                ClientEvent::Connected { .. } => {
                    // Promote additive bridge into focus while keeping previous focused env live!
                    if self.connection.is_live()
                        && let Some(outgoing) = self.pack_focused_environment()
                    {
                        let outgoing_id = outgoing.id.clone();
                        self.other_servers
                            .list_mut()
                            .retain(|o| o.id != outgoing_id);
                        self.other_servers.list_mut().push(outgoing);
                    }
                    let promoted = self.pending_additive_bridge.take();
                    self.bridge = promoted;
                    self.pending_additive_status = None;
                    self.connect_request = self.pending_additive_request.take();
                    self.connect_additive_mode = false;
                    self.apply_event(ev);
                    for rest in iter {
                        self.apply_event(rest);
                    }
                    return true;
                }
                ClientEvent::Error(err) | ClientEvent::SessionRevoked(err) => {
                    if let Some(b) = self.pending_additive_bridge.take() {
                        b.retire();
                    }
                    self.pending_additive_status = None;
                    self.pending_additive_request = None;
                    self.report_connect_problem(err);
                    return true;
                }
                ClientEvent::IdentityMismatch {
                    base_url,
                    expected_id,
                    actual_id,
                    actual_label,
                } => {
                    if let Some(b) = self.pending_additive_bridge.take() {
                        b.retire();
                    }
                    self.pending_additive_status = None;
                    let req = self.pending_additive_request.take();
                    self.pending_identity_mismatch = Some(super::IdentityMismatchPrompt {
                        base_url,
                        expected_id,
                        actual_id,
                        actual_label,
                        request: req,
                    });
                    self.active_modal = ActiveModal::Connect;
                    return true;
                }
                ClientEvent::SshPasswordPrompt {
                    target,
                    destination,
                    prompt,
                    auth_mode,
                    credential,
                    expected_environment_id,
                } => {
                    if let Some(b) = self.pending_additive_bridge.take() {
                        b.retire();
                    }
                    self.pending_additive_status = None;
                    self.pending_additive_request = None;
                    self.pending_ssh_password_prompt = Some(super::SshPasswordPromptState {
                        target: *target,
                        destination,
                        prompt,
                        auth_mode,
                        credential,
                        expected_environment_id,
                    });
                    self.ssh_password_input = TextEdit::new("");
                    self.ssh_password_input.focused = true;
                    self.connect_tab = super::ConnectModalTab::Ssh;
                    self.active_modal = ActiveModal::Connect;
                    return true;
                }
                ClientEvent::ConnectApprovalPending {
                    environment_id,
                    label,
                    verification_code,
                } => {
                    if let Some(b) = self.pending_additive_bridge.take() {
                        b.retire();
                    }
                    self.pending_additive_status = None;
                    self.pending_additive_request = None;
                    self.pending_connect_approval = Some(super::ConnectApprovalPrompt {
                        environment_id,
                        label: label.clone(),
                        verification_code: verification_code.clone(),
                    });
                    self.connect_tab = super::ConnectModalTab::T3Connect;
                    self.active_modal = ActiveModal::Connect;
                    self.set_notice_banner(format!(
                        "Approve this device ({verification_code}) on {label}, then click Retry."
                    ));
                    return true;
                }
                ClientEvent::CloudAccountTokenRotated(token) => {
                    self.cloud_token_rotated(
                        super::other_servers::TokenRotationSource::PendingAdditive,
                        token,
                    );
                }
                ClientEvent::SshTunnelUpdated(_)
                | ClientEvent::ConnectCancelled
                | ClientEvent::Disconnected => {}
                ClientEvent::Notice(msg) => self.set_notice_banner(msg),
                _ => {}
            }
        }
        true
    }

    /// Packs the currently focused environment's live state and `ServerBridge` into an
    /// `OtherServer` so it continues running uninterrupted in the background pool.
    pub(super) fn pack_focused_environment(&mut self) -> Option<OtherServer> {
        let env_id = self.environment.environment_id.clone();
        if env_id.is_empty() {
            return None;
        }
        // Flush any dirty open file, Git draft, active composer draft, and on-disk DraftKeeper
        // state BEFORE moving composer/workspace buffers into the background pool!
        self.swap_git_draft(self.shown_workspace.cwd.clone());
        self.cancel_commit();
        self.lose_browser_page();
        self.set_file_edit_aside();
        self.close_workspace_file();
        self.stop_dictation();
        self.close_diff_note();
        self.leave_queued_edit();
        let (draft_server_key, draft_uploaded_at) = self.take_draft_keeper_binding();
        let composer_content = self.take_composer();
        self.detach_terminal();

        // Clear global transient per-focus dialogs/caches that must never leak to another machine.
        self.last_created_pairing = None;
        self.confirming_revoke_others = false;
        self.pending_delete = None;
        self.pending_rollback = None;
        self.thread_handoff_dialog = None;
        self.adopting_handoff_threads.clear();
        self.cancelling_handoff_threads.clear();
        self.error_banner_stop_thread = None;
        self.confirming_db_reclaim = false;
        self.mermaid_source_blocks.clear();
        self.reset_thread_find_server_state();
        self.new_task_form_open = false;
        self.pending_open_scheduled_task = None;
        self.expanded_automation_messages.clear();
        self.pr_reply_target = None;
        self.revoking_guest_shares.clear();
        self.pending_guest_share = None;
        self.thread_diffs.clear();
        self.thread_diff_order.clear();
        self.file_entries.clear();
        self.file_entries_cwd = None;
        self.file_index_requested = None;
        self.file_tree = super::WorkspaceTree::default();
        self.clear_file_search_results();
        self.forget_item_details();
        self.reset_pr_refreshes();
        self.pr_follow = Default::default();
        self.attachment_previews.clear();
        self.attachment_preview_order.clear();
        self.attachment_raw_bytes.clear();
        self.attachment_raw_order.clear();
        self.requested_asset_previews.clear();
        self.html_views.clear();
        self.html_view_order.clear();
        self.requested_html_artifacts.clear();
        self.media_prefetched_rev.clear();
        for (_, handle) in self.popout_threads.drain() {
            if !handle.is_closed() {
                handle.close();
            }
        }
        self.focused_popout_windows.clear();

        let label = if self.environment.label.trim().is_empty() {
            env_id.clone()
        } else {
            self.environment.label.clone()
        };
        let mut server = OtherServer::new(env_id.clone(), label);
        server.projects = std::mem::take(&mut *self.projects);
        server.threads = std::mem::take(&mut *self.threads);
        server.tracks_visits = self.server_tracks_visits();
        server.auth = std::mem::take(&mut self.auth_session);
        server.reach = match &self.connection {
            ConnectionState::Connected { ws_live: true, .. } => Reach::Live,
            ConnectionState::Connecting(_) => Reach::Connecting,
            _ => Reach::Offline,
        };
        server.joined = self.connection.is_live();

        if let Some(bridge) = self.bridge.take() {
            if self.prompt_suggestion_subscribed_thread.take().is_some() {
                bridge.send(ClientCommand::SubscribePromptSuggestion { thread_id: None });
            }
            bridge.send(ClientCommand::SetBackgroundMode(true));
            server.bridge = Some(bridge);
        } else {
            self.prompt_suggestion_subscribed_thread = None;
        }

        let live = server.live.as_mut();
        live.connection = std::mem::take(&mut self.connection);
        live.connected_via_t3_connect = std::mem::take(&mut self.connected_via_t3_connect);
        live.last_connected_server_key = self.last_connected_server_key.take();
        self.last_connected_env_id = None;
        live.environment = std::mem::replace(
            &mut self.environment,
            EnvironmentDescriptor::disconnected(),
        );
        live.active_route_id = self.active_route_id.take();
        live.refused_route_ids = std::mem::take(&mut self.refused_route_ids);
        live.direct_endpoints = std::mem::take(&mut self.direct_endpoints);
        live.auth_access = std::mem::take(&mut self.auth_access);
        live.peer_links = std::mem::take(&mut self.peer_links);
        live.peer_links_loading = std::mem::take(&mut self.peer_links_loading);
        live.peer_links_error = self.peer_links_error.take();
        live.guest_shares = std::mem::take(&mut self.guest_shares);
        live.guest_shares_loading = std::mem::take(&mut self.guest_shares_loading);
        live.guest_shares_error = self.guest_shares_error.take();
        live.host_cloud_link_state = self.host_cloud_link_state.take();
        live.providers = std::mem::take(&mut self.providers);
        live.fetched_workspace_snapshots = std::mem::take(&mut self.fetched_workspace_snapshots);
        live.workspace_snapshot_refreshes = std::mem::take(&mut self.workspace_snapshot_refreshes);
        live.default_models = std::mem::take(&mut self.default_models);
        live.fast_worktree_checkout = std::mem::take(&mut self.fast_worktree_checkout);
        live.server_settings = std::mem::take(&mut self.server_settings);
        live.confirmed_server_settings = self.confirmed_server_settings.take();
        live.updating_providers = std::mem::take(&mut self.updating_providers);
        live.provider_auth_states = std::mem::take(&mut self.provider_auth_states);
        live.provider_auth_busy = std::mem::take(&mut self.provider_auth_busy);
        // A sign-in link that arrives after switching servers requires a manual click.
        self.opened_provider_auth_flows.clear();
        live.latest_server_release = self.latest_server_release.take();
        live.server_release_checking = std::mem::take(&mut self.server_release_checking);
        live.server_updating = std::mem::take(&mut self.server_updating);
        live.storage_cleanup_running = std::mem::take(&mut self.storage_cleanup_running);
        live.last_storage_cleanup = self.last_storage_cleanup.take();
        live.db_storage = self.db_storage.take();
        live.db_storage_loading = std::mem::take(&mut self.db_storage_loading);
        live.db_reclaiming = std::mem::take(&mut self.db_reclaiming);
        live.thread_agent_tools = std::mem::take(&mut self.thread_agent_tools);
        live.thread_agent_tools_loading = std::mem::take(&mut self.thread_agent_tools_loading);
        live.thread_agent_tools_reload_pending =
            std::mem::take(&mut self.thread_agent_tools_reload_pending);
        live.thread_tool_overrides_saving = std::mem::take(&mut self.thread_tool_overrides_saving);
        live.model_capability_profiles = std::mem::take(&mut self.model_capability_profiles);
        live.archived_threads = std::mem::take(&mut self.archived_threads);
        live.older_settled = self.older_settled.take();
        live.older_settled_loading = std::mem::take(&mut self.older_settled_loading);
        live.older_settled_exhausted = std::mem::take(&mut self.older_settled_exhausted);
        live.older_settled_error = self.older_settled_error.take();
        live.older_settled_cursor = self.older_settled_cursor.take();
        live.older_settled_cursor_scope = self.older_settled_cursor_scope.take();
        live.timelines = std::mem::take(&mut self.timelines);
        live.timeline_lru = std::mem::take(&mut self.timeline_lru);
        live.timeline_run_ids = std::mem::take(&mut self.timeline_run_ids);
        live.thread_subagents = std::mem::take(&mut self.thread_subagents);
        live.loading_threads = std::mem::take(&mut self.loading_threads);
        live.cached_thread_pages = std::mem::take(&mut self.cached_thread_pages);
        live.cached_thread_page_order = std::mem::take(&mut self.cached_thread_page_order);
        live.thread_sequences = std::mem::take(&mut self.thread_sequences);
        live.selected_thread = self.selected_thread.take();
        live.selected_draft_was_listed = std::mem::take(&mut self.selected_draft_was_listed);
        live.draft_threads = std::mem::take(&mut self.draft_threads);
        live.draft_thread_worktree = std::mem::take(&mut self.draft_thread_worktree);
        live.draft_thread_base_ref = std::mem::take(&mut self.draft_thread_base_ref);
        live.draft_thread_pr_links = std::mem::take(&mut self.draft_thread_pr_links);
        live.forked_worktree_pending = std::mem::take(&mut self.forked_worktree_pending);
        live.in_flight_launches = std::mem::take(&mut self.in_flight_launches);
        live.pending_worktree_base = std::mem::take(&mut self.pending_worktree_base);
        live.pending_title_regenerations = std::mem::take(&mut self.pending_title_regenerations);
        live.project_default_branches = std::mem::take(&mut self.project_default_branches);
        live.background_launched_threads = std::mem::take(&mut self.background_launched_threads);
        live.background_side_sub_threads = std::mem::take(&mut self.background_side_sub_threads);
        live.optimistic_running_threads = std::mem::take(&mut self.optimistic_running_threads);
        live.composer_content = composer_content;
        live.composer_drafts = std::mem::take(&mut self.composer_drafts);
        live.composer_citations = std::mem::take(&mut self.composer_citations);
        live.composer_citation_drafts = std::mem::take(&mut self.composer_citation_drafts);
        live.composer_aside = self.composer_aside.take();
        live.returned_messages = std::mem::take(&mut self.returned_messages);
        live.composer_stashes = std::mem::take(&mut self.composer_stashes);
        live.prompt_history = std::mem::take(&mut self.prompt_history);
        self.prompt_history_cursor = None;
        self.prompt_history_saved_draft.clear();
        live.side_chat_composers = std::mem::take(&mut self.side_chat_composers);
        live.side_chat_citations = std::mem::take(&mut self.side_chat_citations);
        live.popout_composers = std::mem::take(&mut self.popout_composers);
        live.queued_runs = std::mem::take(&mut self.queued_runs);
        live.active_run_ids = std::mem::take(&mut self.active_run_ids);
        live.run_stops = std::mem::take(&mut self.run_stops);
        live.force_stopping = std::mem::take(&mut self.force_stopping);
        live.worktree_setups = std::mem::take(&mut self.worktree_setups);
        live.prompt_suggestions = std::mem::take(&mut self.prompt_suggestions);
        live.dismissed_prompt_suggestions =
            std::mem::take(&mut self.dismissed_prompt_suggestions);
        live.runtime_requests = std::mem::take(&mut self.runtime_requests);
        live.secret_inputs = std::mem::take(&mut self.secret_inputs);
        live.secret_field_inputs = std::mem::take(&mut self.secret_field_inputs);
        live.pull_requests = std::mem::take(&mut self.pull_requests);
        live.pr_viewers = std::mem::take(&mut self.pr_viewers);
        live.pr_last_refreshed_at = self.pr_last_refreshed_at.take();
        live.pr_done_last_refreshed_at = self.pr_done_last_refreshed_at.take();
        live.pr_refresh_includes_done = std::mem::replace(&mut self.pr_refresh_includes_done, true);
        live.pr_refresh_incomplete = std::mem::take(&mut self.pr_refresh_incomplete);
        live.pr_refresh_covered_projects = std::mem::take(&mut self.pr_refresh_covered_projects);
        live.pr_refresh_errored_projects = std::mem::take(&mut self.pr_refresh_errored_projects);
        live.prs_loaded_once = std::mem::take(&mut self.prs_loaded_once);
        live.pr_reply = std::mem::take(&mut self.pr_reply);
        live.pr_comment = std::mem::take(&mut self.pr_comment);
        live.pr_reply_drafts = std::mem::take(&mut self.pr_reply_drafts);
        live.pr_reviews = std::mem::take(&mut self.pr_reviews);
        live.pr_quick_fix_threads = std::mem::take(&mut self.pr_quick_fix_threads);
        live.issues = std::mem::take(&mut self.issues);
        live.issue_last_refreshed_at = self.issue_last_refreshed_at.take();
        live.issues_loaded_once = std::mem::take(&mut self.issues_loaded_once);
        live.issue_details = std::mem::take(&mut self.issue_details);
        live.issue_detail_loaded_at = std::mem::take(&mut self.issue_detail_loaded_at);
        live.issue_detail_order = std::mem::take(&mut self.issue_detail_order);
        live.workflows = std::mem::take(&mut self.workflows);
        live.workflows_feed = std::mem::take(&mut self.workflows_feed);
        live.workflow_replies = std::mem::take(&mut self.workflow_replies);
        live.workflow_defs = std::mem::take(&mut self.workflow_defs);
        live.scheduled_tasks = std::mem::take(&mut self.scheduled_tasks);
        live.scheduled_tasks_feed = std::mem::take(&mut self.scheduled_tasks_feed);
        live.scheduled_tasks_subscribed = std::mem::take(&mut self.scheduled_tasks_subscribed);
        live.scheduled_tasks_zone = self.scheduled_tasks_zone.take();
        live.starting_tasks = std::mem::take(&mut self.starting_tasks);
        live.rotating_webhook_tasks = std::mem::take(&mut self.rotating_webhook_tasks);
        live.webhook_deliveries_task = self.webhook_deliveries_task.take();
        live.webhook_deliveries = std::mem::take(&mut self.webhook_deliveries);
        live.webhook_deliveries_loading = std::mem::take(&mut self.webhook_deliveries_loading);
        live.webhook_deliveries_error = self.webhook_deliveries_error.take();
        live.selected_webhook_delivery_id = self.selected_webhook_delivery_id.take();
        live.selected_webhook_delivery = self.selected_webhook_delivery.take();
        live.selected_webhook_delivery_loading =
            std::mem::take(&mut self.selected_webhook_delivery_loading);
        live.task_drafts = std::mem::take(&mut self.task_drafts);
        live.new_task = std::mem::take(&mut self.new_task);
        live.usage_summary = std::mem::replace(&mut self.usage_summary, Arc::new(UsageSummary::default()));
        live.usage_cache = std::mem::take(&mut self.usage_cache);
        live.usage_loading = std::mem::take(&mut self.usage_loading);
        live.usage_error = self.usage_error.take();
        live.status_bar_usage = self.usage_bar.summary.take();
        self.usage_bar.reset_for_server_change();
        live.wrapped_history = self.wrapped_history.take();
        live.wrapped_loading = std::mem::take(&mut self.wrapped_loading);
        live.wrapped_error = self.wrapped_error.take();
        live.host_pressure = self.host_pressure.take();
        live.host_resources = std::mem::take(&mut self.host_resources);
        live.server_clock_offset_ms = self.server_clock_offset_ms.take();
        live.available_editors = std::mem::take(&mut self.available_editors);
        live.preferred_editor = self.preferred_editor.take();
        live.scratch_workspace_root = self.scratch_workspace_root.take();
        live.new_projects_root = self.new_projects_root.take();
        live.add_project_base_directory = self.add_project_base_directory.take();
        live.ghq_clone_layout = std::mem::take(&mut self.ghq_clone_layout);
        live.offered_source_control_providers = std::mem::take(&mut self.offered_source_control_providers);
        live.script_settings = std::mem::take(&mut self.script_settings);
        live.right_panel_by_thread = std::mem::take(&mut self.right_panel_by_thread);
        live.closed_right_panel_tabs = std::mem::take(&mut self.closed_right_panel_tabs);
        live.unsaved_files = std::mem::take(&mut self.unsaved_files);
        live.last_open_files = std::mem::take(&mut self.last_open_files);
        live.git_drafts = std::mem::take(&mut self.git_drafts);
        // Never preserve stale `shown_workspace` — forcing `ActiveWorkspace::default()` guarantees
        // `sync_active_workspace()` re-attaches terminals, files, and browser tabs on return.
        self.shown_workspace = ActiveWorkspace::default();
        live.shown_workspace = ActiveWorkspace::default();
        live.vcs_status = self.vcs_status.take();
        live.vcs_error = self.vcs_error.take();
        live.vcs_in_flight = std::mem::take(&mut self.vcs_in_flight);
        live.vcs_refs = std::mem::take(&mut self.vcs_refs);
        live.terminals = std::mem::take(&mut self.terminals);
        live.browser = std::mem::replace(&mut self.browser, Box::new(Browser::default()));
        live.active_ssh_tunnel = self.active_ssh_tunnel.take();
        live.thread_search_matches = std::mem::take(&mut self.thread_search_matches);
        live.thread_search_extra_threads = std::mem::take(&mut self.thread_search_extra_threads);
        live.thread_search_pending = std::mem::take(&mut self.thread_search_pending);
        live.failed_launch_drafts = std::mem::take(&mut self.failed_launch_drafts);
        live.observed_completed_at = std::mem::take(&mut self.observed_completed_at);
        live.thread_completed_unseen = std::mem::take(&mut self.thread_completed_unseen);
        live.seen_thread_runs = std::mem::take(&mut self.seen_thread_runs);
        live.thread_history = std::mem::take(&mut self.thread_history);
        live.steered_message_ids = std::mem::take(&mut self.steered_message_ids);
        live.fresh_session_armed_threads = std::mem::take(&mut self.fresh_session_armed_threads);
        live.active_pr_view = self.active_pr_view.take();
        live.cached_pr_views = std::mem::take(&mut self.cached_pr_views);
        live.cached_pr_view_order = std::mem::take(&mut self.cached_pr_view_order);
        live.pr_page_key = self.pr_page_key.take();
        live.issue_view = self.issue_view.take();
        live.issue_comment = std::mem::take(&mut self.issue_comment);
        live.issue_action_busy = self.issue_action_busy.take();
        live.issue_linked_threads = std::mem::take(&mut self.issue_linked_threads);
        live.issue_linked_threads_loading = std::mem::take(&mut self.issue_linked_threads_loading);
        live.guest_share_urls = std::mem::take(&mut self.guest_share_urls);
        live.thread_changes = std::mem::take(&mut self.thread_changes);
        self.master.resizing = false;
        self.master_feed.hub_dock_resizing = false;
        self.master_feed.hub_dock_drag_prev = None;
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
        self.master.input.focused = false;
        live.master = std::mem::take(&mut self.master);
        live.draft_server_key = draft_server_key;
        live.draft_uploaded_at = draft_uploaded_at;
        live.drafts_hydrated = true;

        // Mark its current way as already connected so `sync_other_servers` doesn't restart its bridge!
        server.mark_way_synced();
        Some(server)
    }

    /// Unpacks a pooled `OtherServer` into `AppState`'s focused environment slots with zero
    /// reconnect and zero unsaved-work loss.
    pub(super) fn unpack_focused_environment(&mut self, mut server: OtherServer) {
        let mut live = std::mem::take(&mut *server.live);
        if live.environment.environment_id.is_empty() {
            live.environment.environment_id = server.id.clone();
            live.environment.label = server.label.clone();
            if server.tracks_visits() {
                live.environment.capabilities.thread_visited_tracking = Some(true);
            }
        }
        if !live.connection.is_live() && server.reach == Reach::Live {
            live.connection = ConnectionState::Connected {
                base_url: server
                    .direct_base_url()
                    .unwrap_or_else(|| format!("t3-connect://{}", server.id)),
                ws_live: true,
            };
        }

        // Always clear global transient Access/modal state on environment switch.
        self.last_created_pairing = None;
        self.confirming_revoke_others = false;
        self.pending_delete = None;
        self.pending_rollback = None;
        self.thread_handoff_dialog = None;
        self.adopting_handoff_threads.clear();
        self.cancelling_handoff_threads.clear();
        self.error_banner_stop_thread = None;
        self.confirming_db_reclaim = false;
        self.mermaid_source_blocks.clear();
        self.reset_thread_find_server_state();
        self.new_task_form_open = false;
        self.pending_open_scheduled_task = None;
        self.expanded_automation_messages.clear();
        self.pr_reply_target = None;

        self.bridge = server.bridge.take();
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::SetBackgroundMode(false));
        }

        self.connection = live.connection;
        self.connected_via_t3_connect = live.connected_via_t3_connect;
        self.environment = live.environment;
        self.last_connected_env_id = Some(self.environment.environment_id.clone());
        self.last_connected_server_key = self.draft_server_key();
        self.active_route_id = live.active_route_id;
        self.refused_route_ids = live.refused_route_ids;
        self.direct_endpoints = live.direct_endpoints;
        self.auth_session = std::mem::take(&mut server.auth);
        self.auth_access = live.auth_access;
        self.peer_links = live.peer_links;
        self.peer_links_loading = live.peer_links_loading;
        self.peer_links_error = live.peer_links_error;
        self.guest_shares = live.guest_shares;
        self.guest_shares_loading = live.guest_shares_loading;
        self.guest_shares_error = live.guest_shares_error;
        self.host_cloud_link_state = live.host_cloud_link_state;
        self.providers = live.providers;
        self.fetched_workspace_snapshots = live.fetched_workspace_snapshots;
        self.workspace_snapshot_refreshes = live.workspace_snapshot_refreshes;
        self.default_models = live.default_models;
        self.fast_worktree_checkout = live.fast_worktree_checkout;
        self.server_settings = live.server_settings;
        self.confirmed_server_settings = live.confirmed_server_settings;
        self.updating_providers = live.updating_providers;
        self.provider_auth_states = live.provider_auth_states;
        self.provider_auth_busy = live.provider_auth_busy;
        self.opened_provider_auth_flows.clear();
        self.latest_server_release = live.latest_server_release;
        self.server_release_checking = live.server_release_checking;
        self.server_updating = live.server_updating;
        self.storage_cleanup_running = live.storage_cleanup_running;
        self.last_storage_cleanup = live.last_storage_cleanup;
        self.db_storage = live.db_storage;
        self.db_storage_loading = live.db_storage_loading;
        self.confirming_db_reclaim = false;
        self.db_reclaiming = live.db_reclaiming;
        self.thread_agent_tools = live.thread_agent_tools;
        self.thread_agent_tools_loading = live.thread_agent_tools_loading;
        self.thread_agent_tools_reload_pending = live.thread_agent_tools_reload_pending;
        self.thread_tool_overrides_saving = live.thread_tool_overrides_saving;
        self.model_capability_profiles = live.model_capability_profiles;
        self.projects = std::mem::take(&mut server.projects).into();
        self.threads = std::mem::take(&mut server.threads).into();
        self.archived_threads = live.archived_threads;
        self.older_settled = live.older_settled;
        self.older_settled_loading = live.older_settled_loading;
        self.older_settled_exhausted = live.older_settled_exhausted;
        self.older_settled_error = live.older_settled_error;
        self.older_settled_cursor = live.older_settled_cursor;
        self.older_settled_cursor_scope = live.older_settled_cursor_scope;
        self.timelines = live.timelines;
        self.timeline_lru = live.timeline_lru;
        self.timeline_run_ids = live.timeline_run_ids;
        self.thread_subagents = live.thread_subagents;
        self.loading_threads = live.loading_threads;
        self.cached_thread_pages = live.cached_thread_pages;
        self.cached_thread_page_order = live.cached_thread_page_order;
        self.thread_sequences = live.thread_sequences;
        // Evict stale sequence cursors for threads that received streaming deltas while in the
        // background so selecting/focusing them fetches a complete gap-free snapshot!
        for stale_tid in live.stale_timeline_threads {
            self.thread_sequences.remove(&stale_tid);
            self.cached_thread_pages.remove(&stale_tid);
            self.timelines.remove(&stale_tid);
            self.loading_threads.remove(&stale_tid);
        }
        self.selected_thread = live.selected_thread;
        self.selected_draft_was_listed = live.selected_draft_was_listed;
        self.draft_threads = live.draft_threads;
        self.draft_thread_worktree = live.draft_thread_worktree;
        self.draft_thread_base_ref = live.draft_thread_base_ref;
        self.draft_thread_pr_links = live.draft_thread_pr_links;
        self.forked_worktree_pending = live.forked_worktree_pending;
        self.in_flight_launches = live.in_flight_launches;
        self.pending_worktree_base = live.pending_worktree_base;
        self.pending_title_regenerations = live.pending_title_regenerations;
        self.project_default_branches = live.project_default_branches;
        self.background_launched_threads = live.background_launched_threads;
        self.background_side_sub_threads = live.background_side_sub_threads;
        self.optimistic_running_threads = live.optimistic_running_threads;
        self.composer_drafts = live.composer_drafts;
        self.composer_citations = live.composer_citations;
        self.composer_citation_drafts = live.composer_citation_drafts;
        self.composer_aside = live.composer_aside;
        self.returned_messages = live.returned_messages;
        self.composer_stashes = live.composer_stashes;
        self.prompt_history = live.prompt_history;
        self.prompt_history_cursor = None;
        self.prompt_history_saved_draft.clear();
        self.side_chat_composers = live.side_chat_composers;
        self.side_chat_citations = live.side_chat_citations;
        self.popout_composers = live.popout_composers;
        self.set_composer(live.composer_content);
        self.queued_runs = live.queued_runs;
        self.active_run_ids = live.active_run_ids;
        self.run_stops = live.run_stops;
        self.force_stopping = live.force_stopping;
        self.worktree_setups = live.worktree_setups;
        self.prompt_suggestions = live.prompt_suggestions;
        self.dismissed_prompt_suggestions = live.dismissed_prompt_suggestions;
        self.prompt_suggestion_subscribed_thread = None;
        self.runtime_requests = live.runtime_requests;
        self.secret_inputs = live.secret_inputs;
        self.secret_field_inputs = live.secret_field_inputs;
        self.pull_requests = live.pull_requests;
        self.pr_viewers = live.pr_viewers;
        self.pr_last_refreshed_at = live.pr_last_refreshed_at;
        self.pr_done_last_refreshed_at = live.pr_done_last_refreshed_at;
        self.pr_refresh_includes_done = live.pr_refresh_includes_done;
        self.pr_refresh_incomplete = live.pr_refresh_incomplete;
        self.pr_refresh_covered_projects = live.pr_refresh_covered_projects;
        self.pr_refresh_errored_projects = live.pr_refresh_errored_projects;
        self.prs_loaded_once = live.prs_loaded_once;
        self.pr_reply = live.pr_reply;
        self.pr_comment = live.pr_comment;
        self.pr_reply_drafts = live.pr_reply_drafts;
        self.pr_reviews = live.pr_reviews;
        self.pr_quick_fix_threads = live.pr_quick_fix_threads;
        self.issues = live.issues;
        self.issue_last_refreshed_at = live.issue_last_refreshed_at;
        self.issues_loaded_once = live.issues_loaded_once;
        self.issue_details = live.issue_details;
        self.issue_detail_loaded_at = live.issue_detail_loaded_at;
        self.issue_detail_order = live.issue_detail_order;
        self.workflows = live.workflows;
        self.workflows_feed = live.workflows_feed;
        self.workflow_replies = live.workflow_replies;
        self.workflow_defs = live.workflow_defs;
        self.scheduled_tasks = live.scheduled_tasks;
        self.scheduled_tasks_feed = live.scheduled_tasks_feed;
        self.scheduled_tasks_subscribed = live.scheduled_tasks_subscribed;
        self.scheduled_tasks_zone = live.scheduled_tasks_zone;
        self.starting_tasks = live.starting_tasks;
        self.rotating_webhook_tasks = live.rotating_webhook_tasks;
        self.webhook_deliveries_task = live.webhook_deliveries_task;
        self.webhook_deliveries = live.webhook_deliveries;
        self.webhook_deliveries_loading = live.webhook_deliveries_loading;
        self.webhook_deliveries_error = live.webhook_deliveries_error;
        self.selected_webhook_delivery_id = live.selected_webhook_delivery_id;
        self.selected_webhook_delivery = live.selected_webhook_delivery;
        self.selected_webhook_delivery_loading = live.selected_webhook_delivery_loading;
        self.task_drafts = live.task_drafts;
        self.new_task = live.new_task;
        self.usage_summary = live.usage_summary;
        self.usage_cache = live.usage_cache;
        self.usage_loading = live.usage_loading;
        self.usage_error = live.usage_error;
        self.usage_bar.reset_for_server_change();
        self.usage_bar.summary = live.status_bar_usage;
        if self.usage_bar.summary.is_none() {
            self.usage_bar.dirty = true;
        }
        self.wrapped_history = live.wrapped_history;
        self.wrapped_loading = live.wrapped_loading;
        self.wrapped_error = live.wrapped_error;
        self.host_pressure = live.host_pressure;
        self.host_resources = live.host_resources;
        self.server_clock_offset_ms = live.server_clock_offset_ms;
        self.available_editors = live.available_editors;
        self.preferred_editor = live.preferred_editor;
        self.scratch_workspace_root = live.scratch_workspace_root;
        self.new_projects_root = live.new_projects_root;
        self.add_project_base_directory = live.add_project_base_directory;
        self.ghq_clone_layout = live.ghq_clone_layout;
        self.offered_source_control_providers = live.offered_source_control_providers;
        self.script_settings = live.script_settings;
        self.right_panel_by_thread = live.right_panel_by_thread;
        self.closed_right_panel_tabs = live.closed_right_panel_tabs;
        self.unsaved_files = live.unsaved_files;
        self.last_open_files = live.last_open_files;
        self.git_drafts = live.git_drafts;
        self.shown_workspace = ActiveWorkspace::default();
        self.vcs_status = live.vcs_status;
        self.vcs_error = live.vcs_error;
        self.vcs_in_flight = live.vcs_in_flight;
        self.vcs_refs = live.vcs_refs;
        self.terminals = live.terminals;
        self.browser = live.browser;
        self.active_ssh_tunnel = live.active_ssh_tunnel;
        self.thread_search_matches = live.thread_search_matches;
        self.thread_search_extra_threads = live.thread_search_extra_threads;
        self.thread_search_pending = live.thread_search_pending;
        self.failed_launch_drafts = live.failed_launch_drafts;
        self.observed_completed_at = live.observed_completed_at;
        self.thread_completed_unseen = live.thread_completed_unseen;
        self.seen_thread_runs = live.seen_thread_runs;
        self.thread_history = live.thread_history;
        self.steered_message_ids = live.steered_message_ids;
        self.fresh_session_armed_threads = live.fresh_session_armed_threads;
        self.active_pr_view = live.active_pr_view;
        self.cached_pr_views = live.cached_pr_views;
        self.cached_pr_view_order = live.cached_pr_view_order;
        self.pr_page_key = live.pr_page_key;
        self.issue_view = live.issue_view;
        self.issue_comment = live.issue_comment;
        self.issue_action_busy = live.issue_action_busy;
        self.issue_linked_threads = live.issue_linked_threads;
        self.issue_linked_threads_loading = live.issue_linked_threads_loading;
        self.guest_share_urls = live.guest_share_urls;
        self.thread_changes = live.thread_changes;
        self.master = live.master;
        self.master.resizing = false;
        self.master_feed.hub_dock_resizing = false;
        self.master_feed.hub_dock_drag_prev = None;
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
        self.master.input.focused = false;

        // Rebind `DraftKeeper` to the newly focused environment, hydrating disk drafts once!
        self.restore_draft_keeper_binding(
            live.draft_server_key,
            live.draft_uploaded_at,
            live.drafts_hydrated,
        );
        // Surface any message returned while this environment was running in the background.
        if let Some(tid) = self.selected_thread.clone() {
            self.open_returned_message(&tid);
        }

        // Clear transient per-focus view caches so Rune rebuilds cleanly for the newly focused host.
        self.scoped_project_id = None;
        self.diff_dirty = true;
        self.diff_dirty_counts.replace(None);
        self.usage_activity.take();
        self.pr_project_index.replace(None);
        self.rebuild_diff_state();
        self.sync_right_panel_pane();
    }

    /// Instant zero-reconnect hot-swap to another live connected environment.
    /// Keeps BOTH environments' WebSockets live and preserves ALL unsaved work in both!
    pub fn focus_environment(&mut self, env_id: &str, target_thread_id: Option<String>) -> bool {
        if env_id.is_empty() {
            return false;
        }
        if self.environment.environment_id == env_id {
            if let Some(tid) = target_thread_id {
                self.select_thread(tid);
            }
            return true;
        }
        // Only hot-swap to an environment that is actually Live (`Reach::Live`) with a bridge so
        // focusing a still-connecting server can never drop focus into `Disconnected`.
        let Some(pos) = self.other_servers.list().iter().position(|o| {
            o.id == env_id && o.bridge.is_some() && o.reach == Reach::Live
        }) else {
            return false;
        };

        let preserve_hub_tab = target_thread_id.is_none();
        let prev_tab = self.active_tab;
        let prev_nav = self.current_nav_entry();

        let incoming = self.other_servers.list_mut().remove(pos);
        if let Some(outgoing) = self.pack_focused_environment() {
            let outgoing_id = outgoing.id.clone();
            self.other_servers
                .list_mut()
                .retain(|o| o.id != outgoing_id);
            self.other_servers.list_mut().push(outgoing);
        }
        self.unpack_focused_environment(incoming);

        self.persisted.active_environment_id = Some(env_id.to_owned());
        self.save_persisted();

        let prev_suppress = std::mem::replace(&mut self.nav_suppress_record, true);
        if let Some(tid) = target_thread_id {
            self.select_thread(tid);
        } else {
            if let Some(tid) = self.selected_thread.clone() {
                self.select_thread(tid);
            } else {
                let non_master: Vec<_> = self
                    .threads
                    .iter()
                    .filter(|t| !self.is_master_thread(&t.id))
                    .cloned()
                    .collect();
                if let Some(initial) = super::pick_initial_thread(&non_master)
                    .or_else(|| super::pick_initial_thread(&self.threads))
                    .map(|t| t.id.clone())
                {
                    self.select_thread(initial);
                }
            }
            if preserve_hub_tab {
                self.active_tab = prev_tab;
            }
        }
        self.nav_suppress_record = prev_suppress;
        if let Some(next_nav) = self.current_nav_entry()
            && prev_nav.as_ref() != Some(&next_nav)
        {
            self.record_nav_transition(prev_nav, next_nav);
        }

        // Hydrate active-view feeds & reload any background-stale visible timelines.
        if self.connection.is_live() {
            self.subscribe_missing_visible_timelines(true);
            if self.is_master_conversation_shown() {
                self.ensure_master_subscribed();
            }
            if self.active_modal == ActiveModal::Settings {
                if self.can("access:read") {
                    self.send_live(ClientCommand::SubscribeAuthAccess);
                }
                self.send_live(ClientCommand::LoadPeerLinks);
                self.send_live(ClientCommand::FetchHostCloudLinkState);
                self.refresh_guest_shares();
            }
            match self.active_tab {
                WorkspaceTab::PullRequests if self.pull_requests.is_empty() => {
                    self.refresh_prs_and_issues();
                }
                WorkspaceTab::Automations
                    if self.workflows.runs.is_empty() && self.scheduled_tasks.is_empty() =>
                {
                    self.refresh_automations();
                }
                WorkspaceTab::Usage if self.usage_summary.read_at.is_empty() => {
                    self.refresh_usage_summary();
                }
                _ => {}
            }
        }
        self.sync_active_workspace();
        self.sync_dock_badge();
        true
    }

    /// Switches which connected environment a new draft thread targets (Electron
    /// `BranchToolbarEnvironmentSelector` parity), preflighting write permissions, discarding the
    /// empty draft on the source environment, stripping server-scoped context handles, and
    /// re-uploading carried attachments onto the destination machine.
    pub fn switch_draft_environment(&mut self, env_id: &str) {
        self.draft_hero_env_menu_open = false;
        if env_id.is_empty() || self.environment.environment_id == env_id {
            return;
        }
        // Preflight destination write permission BEFORE modifying either machine's composer.
        let Some(target) = self.other_servers.get(env_id) else {
            self.set_error_banner("Target environment is not connected.");
            return;
        };
        if target.reach != Reach::Live {
            self.set_error_banner(format!("{} is offline.", target.label));
            return;
        }
        if !target.can_organize() {
            self.set_error_banner(format!(
                "You don’t have permission to start new threads on {}.",
                target.label
            ));
            return;
        }

        let mut carried = self.take_composer();
        // Discard the empty prompt-less draft on the source environment so it doesn't linger.
        if let Some(old_draft) = self.selected_thread.clone()
            && self.draft_threads.contains(&old_draft)
        {
            self.discard_empty_draft_thread(&old_draft);
        }

        // Strip server-scoped handles (context threads and diff line notes belong to the source
        // machine) and reset attachments so they re-upload cleanly onto the destination host.
        carried.context_threads.clear();
        carried.line_notes.clear();
        for att in &mut carried.attachments {
            att.status = super::ComposerAttachmentStatus::Waiting;
        }

        let prev_suppress = std::mem::replace(&mut self.nav_suppress_record, true);
        let focused = self.focus_environment(env_id, None);
        if focused {
            self.start_new_draft_thread();
        }
        self.nav_suppress_record = prev_suppress;
        if focused {
            if self.active_modal != ActiveModal::NewThread
                && let Some(next_nav) = self.current_nav_entry()
            {
                self.record_nav_transition(None, next_nav);
            }
            if !carried.is_empty() {
                let uploads: Vec<_> = carried
                    .attachments
                    .iter()
                    .map(|a| {
                        let bytes = a.raw_bytes.clone().or_else(|| {
                            self.draft_keeper
                                .files
                                .read_file(&a.local_id)
                                .map(Arc::from)
                        });
                        (
                            a.local_id.clone(),
                            a.kind.clone(),
                            a.name.clone(),
                            a.mime_type.clone(),
                            bytes,
                        )
                    })
                    .collect();
                let socket_live =
                    self.connection.is_live() && !self.connection.is_offline_or_reconnecting();
                for (local_id, _, _, _, bytes) in &uploads {
                    if let Some(att) = carried
                        .attachments
                        .iter_mut()
                        .find(|a| a.local_id == *local_id)
                    {
                        att.status = match bytes {
                            Some(b) => {
                                att.raw_bytes = Some(Arc::clone(b));
                                if socket_live {
                                    super::ComposerAttachmentStatus::Uploading
                                } else {
                                    super::ComposerAttachmentStatus::Waiting
                                }
                            }
                            None => super::ComposerAttachmentStatus::Failed(
                                super::ATTACHMENT_REATTACH_ON_ENV.to_owned(),
                            ),
                        };
                    }
                }
                self.set_composer(carried);
                if socket_live {
                    for (local_id, kind, name, mime_type, bytes) in uploads {
                        if let Some(bytes) = bytes {
                            self.send_live(ClientCommand::UploadAttachment {
                                local_id,
                                kind,
                                name,
                                mime_type,
                                bytes,
                            });
                        }
                    }
                }
            }
        } else if !carried.is_empty() {
            self.set_composer(carried);
        }
    }

    pub(super) fn spawn_foreground_bridge(&self) -> ServerBridge {
        #[cfg(not(test))]
        let bridge = ServerBridge::spawn();
        #[cfg(test)]
        let bridge = ServerBridge::recording().0;
        if let Some(waker) = self.window_waker.clone() {
            bridge.set_waker(move || waker());
        }
        bridge
    }

    /// Returns a unified snapshot of all known/connected environments in a stable order that does
    /// not reshuffle when switching focus: pinned first, then enabled/reachable environments ahead
    /// of offline/disabled ones, ordered by persisted catalog position (falling back to label and
    /// environment ID). Route tokens are scrubbed from UI summaries so credentials are never
    /// cloned unnecessarily.
    pub fn connected_environment_summaries(&self) -> Vec<ConnectedEnvSummary> {
        let scrub_routes = |routes: &[CatalogRoute]| -> Vec<CatalogRoute> {
            routes
                .iter()
                .map(|r| {
                    let mut copy = r.clone();
                    if let RouteAuth::Bearer { token, .. } = &mut copy.auth {
                        token.clear();
                    }
                    if let Some(ssh) = copy.ssh_target.as_mut() {
                        ssh.bearer_token.clear();
                    }
                    copy
                })
                .collect()
        };
        let mut out: Vec<ConnectedEnvSummary> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // 1. Focused environment (if any)
        if !self.environment.environment_id.is_empty() {
            let id = self.environment.environment_id.clone();
            seen.insert(id.clone());
            let cat = self
                .persisted
                .environment_catalog
                .iter()
                .find(|e| e.environment_id == id);
            let is_local = cat.map(|c| c.is_local).unwrap_or_else(|| {
                matches!(&self.connection, ConnectionState::Connected { base_url, .. }
                    if super::connect::is_loopback_origin(base_url))
            });
            let reach = match &self.connection {
                ConnectionState::Connected { ws_live: true, .. } => Reach::Live,
                ConnectionState::Connecting(_) => Reach::Connecting,
                _ => Reach::Offline,
            };
            out.push(ConnectedEnvSummary {
                environment_id: id,
                label: if self.environment.label.trim().is_empty() {
                    cat.map(|c| c.label.clone()).unwrap_or_else(|| "Environment".to_owned())
                } else {
                    self.environment.label.clone()
                },
                machine_kind: cat
                    .and_then(|c| c.machine_kind.clone())
                    .unwrap_or_else(|| self.environment.machine_kind().to_owned()),
                is_local,
                is_focused: true,
                enabled: cat.map(|c| c.enabled).unwrap_or(true),
                pinned: cat.is_some_and(|c| c.pinned),
                reach,
                active_route_id: self.active_route_id.clone(),
                refused_route_ids: self.refused_route_ids.clone(),
                routes: cat.map(|c| scrub_routes(&c.routes)).unwrap_or_default(),
                peer_links: self.peer_links.clone(),
                peer_links_loading: self.peer_links_loading,
                peer_links_error: self.peer_links_error.clone(),
                project_count: self.projects.len(),
                thread_count: self
                    .threads
                    .iter()
                    .filter(|t| t.is_listed() && !self.is_master_thread(&t.id))
                    .count(),
            });
        }

        // 2. Live/pooled background environments in `other_servers`
        for server in self.other_servers.list() {
            if !seen.insert(server.id.clone()) {
                continue;
            }
            let cat = self
                .persisted
                .environment_catalog
                .iter()
                .find(|e| e.environment_id == server.id);
            let is_local = cat.is_some_and(|c| c.is_local);
            let mk = cat
                .and_then(|c| c.machine_kind.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| server.live.environment.machine_kind().to_owned());
            out.push(ConnectedEnvSummary {
                environment_id: server.id.clone(),
                label: server.label.clone(),
                machine_kind: mk,
                is_local,
                is_focused: false,
                enabled: cat.map(|c| c.enabled).unwrap_or(true),
                pinned: cat.is_some_and(|c| c.pinned),
                reach: server.reach,
                active_route_id: server.live.active_route_id.clone(),
                refused_route_ids: server.live.refused_route_ids.clone(),
                routes: cat.map(|c| scrub_routes(&c.routes)).unwrap_or_default(),
                peer_links: server.live.peer_links.clone(),
                peer_links_loading: server.live.peer_links_loading,
                peer_links_error: server.live.peer_links_error.clone(),
                project_count: server.projects.len(),
                thread_count: server
                    .threads
                    .iter()
                    .filter(|t| t.is_listed() && !self.is_master_on(&server.id, &t.id))
                    .count(),
            });
        }

        // 3. Remaining catalog environments (disabled or currently offline/not in pool)
        for cat in &self.persisted.environment_catalog {
            if cat.environment_id.is_empty() || !seen.insert(cat.environment_id.clone()) {
                continue;
            }
            out.push(ConnectedEnvSummary {
                environment_id: cat.environment_id.clone(),
                label: cat.label.clone(),
                machine_kind: cat
                    .machine_kind
                    .clone()
                    .unwrap_or_else(|| "machine".to_owned()),
                is_local: cat.is_local,
                is_focused: false,
                enabled: cat.enabled,
                pinned: cat.pinned,
                reach: Reach::Offline,
                active_route_id: None,
                refused_route_ids: Vec::new(),
                routes: scrub_routes(&cat.routes),
                peer_links: Vec::new(),
                peer_links_loading: false,
                peer_links_error: None,
                project_count: 0,
                thread_count: 0,
            });
        }

        let catalog_index = |id: &str| -> usize {
            self.persisted
                .environment_catalog
                .iter()
                .position(|c| c.environment_id == id)
                .unwrap_or(usize::MAX)
        };
        let reach_rank = |reach: &Reach| -> u8 {
            match reach {
                Reach::Live => 0,
                Reach::Connecting => 1,
                Reach::Offline => 2,
                Reach::Refused(_) => 3,
            }
        };
        out.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.enabled.cmp(&a.enabled))
                .then_with(|| reach_rank(&a.reach).cmp(&reach_rank(&b.reach)))
                .then_with(|| catalog_index(&a.environment_id).cmp(&catalog_index(&b.environment_id)))
                .then_with(|| {
                    a.label
                        .to_ascii_lowercase()
                        .cmp(&b.label.to_ascii_lowercase())
                })
                .then_with(|| a.environment_id.cmp(&b.environment_id))
        });

        out
    }

    pub fn live_environment_count(&self) -> usize {
        let active_live = usize::from(matches!(
            self.connection,
            ConnectionState::Connected { ws_live: true, .. }
        ));
        let pool_live = self
            .other_servers
            .list()
            .iter()
            .filter(|o| o.reach == Reach::Live)
            .count();
        active_live + pool_live
    }

    /// Records the newly connected active environment & its transport route in `environment_catalog`.
    pub(super) fn record_active_in_catalog(
        &mut self,
        base_url: &str,
        bearer_token: &str,
        paired_over_https: bool,
        via_t3_connect: bool,
    ) {
        let env_id = self.environment.environment_id.clone();
        if env_id.is_empty() {
            return;
        }
        let label = self.environment.label.clone();
        let mk = self.environment.machine_kind().to_owned();
        let is_local = !via_t3_connect
            && self.active_ssh_tunnel.is_none()
            && super::connect::is_loopback_origin(base_url);
        let existing_learned_id = self
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == env_id)
            .and_then(|cat| find_matching_route_id(cat, base_url, via_t3_connect));

        let route = if via_t3_connect {
            // Check whether we connected via a learned LAN direct URL with T3 Connect DPoP or relay.
            if let Some(norm) = normalize_origin(base_url)
                && !base_url.contains("t3.codes")
                && !self
                    .persisted
                    .cached_connect_sessions
                    .get(&env_id)
                    .is_some_and(|s| normalize_origin(&s.http_base_url).as_deref() == Some(&norm))
            {
                let mut r = make_direct_route(&norm, String::new(), false, false);
                r.auth = RouteAuth::T3Connect;
                r.learned = true;
                if let Some(existing_id) = existing_learned_id.as_ref()
                    && existing_id.starts_with("learned:")
                {
                    r.id = existing_id.clone();
                }
                r
            } else {
                make_relay_route()
            }
        } else if let Some(tunnel) = self.active_ssh_tunnel.as_ref() {
            let (user, host) = match tunnel.destination.split_once('@') {
                Some((u, h)) => (Some(u.to_owned()), h.to_owned()),
                None => (None, tunnel.destination.clone()),
            };
            make_ssh_route(SavedSshTarget {
                host,
                user,
                ssh_port: tunnel.ssh_port,
                remote_port: tunnel.remote_port,
                label: Some(label.clone()),
                environment_id: Some(env_id.clone()),
                bearer_token: bearer_token.to_owned(),
            })
        } else {
            let managed_local = self.local_server_url.as_deref() == Some(base_url);
            make_direct_route(base_url, bearer_token.to_owned(), paired_over_https, managed_local)
        };
        let fallback_route_id = existing_learned_id.unwrap_or_else(|| route.id.clone());
        if self.active_route_id.is_none() {
            self.active_route_id = Some(fallback_route_id);
        }
        upsert_catalog_environment(
            &mut self.persisted.environment_catalog,
            &env_id,
            &label,
            Some(&mk),
            is_local,
            route,
        );
        // Ensure a relay route is also present whenever this machine is linked to T3 Connect.
        if via_t3_connect
            && let Some(cat) = self
                .persisted
                .environment_catalog
                .iter_mut()
                .find(|e| e.environment_id == env_id)
            && !cat.routes.iter().any(|r| r.kind == RouteKind::Relay)
        {
            cat.routes.push(make_relay_route());
        }
        self.persisted.active_environment_id = Some(env_id);
    }

    /// Processes `ServerConfig.directEndpoints` (including an explicit empty `[]`, which prunes
    /// withdrawn learned routes) for either the focused or a pooled environment, pushes updated
    /// failover routes to the live worker, and triggers `ProbeBetterRoute` when a higher-priority
    /// direct route is available!
    pub(super) fn handle_direct_endpoints_learned(
        &mut self,
        env_id: &str,
        endpoints: &[ServerDirectEndpoint],
    ) {
        if env_id.is_empty() {
            return;
        }
        let active_route_id = if self.environment.environment_id == env_id {
            self.active_route_id.clone()
        } else {
            self.other_servers
                .get(env_id)
                .and_then(|o| o.live.active_route_id.clone())
        };
        let mut changed = false;
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            changed = merge_learned_routes(cat, active_route_id.as_deref(), endpoints);
        }
        if changed {
            self.save_persisted();
            self.push_catalog_routes_to_env(env_id);
        }
        // If we are currently on a lower-priority route (e.g. T3 Connect relay) and a higher-priority
        // direct route (e.g. LAN or Tailscale) exists, probe it silently in the background!
        let dpop_key = if self.cloud_account().is_some() {
            self.ensure_dpop_keypair()
        } else {
            self.dpop_key.clone()
        };
        let probe_targets = self
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == env_id)
            .map(|cat| {
                higher_priority_probe_targets(
                    cat,
                    active_route_id.as_deref(),
                    self.cloud_account(),
                    dpop_key.as_ref(),
                    &self.persisted.cached_connect_sessions,
                )
            })
            .unwrap_or_default();
        if !probe_targets.is_empty() {
            self.send_to_env(env_id, ClientCommand::ProbeBetterRoute { routes: probe_targets });
        }
    }

    pub(super) fn push_catalog_routes_to_env(&mut self, env_id: &str) {
        let Some(cat) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == env_id)
            .cloned()
        else {
            return;
        };
        let dpop_key = if self.cloud_account().is_some() {
            self.ensure_dpop_keypair()
        } else {
            self.dpop_key.clone()
        };
        let routes = build_connect_route_targets(
            &cat,
            self.cloud_account(),
            dpop_key.as_ref(),
            &self.persisted.cached_connect_sessions,
        );
        if !routes.is_empty() {
            self.send_to_env(env_id, ClientCommand::UpdateSessionRoutes { routes });
        }
    }

    pub(super) fn scrub_revoked_catalog_tokens(&mut self, env_id: &str, revoked_url: Option<&str>) {
        clear_catalog_tokens_for_env(
            &mut self.persisted.environment_catalog,
            env_id,
            revoked_url,
        );
    }

    /// Rebinds any local environment loopback routes when `discovered_local_servers` reports a
    /// live server on a rotated port.
    pub(super) fn rebind_catalog_local_ports(&mut self) {
        let discovered = self.discovered_local_servers.clone();
        if discovered.is_empty() {
            return;
        }
        let mut changed = false;
        for cat in &mut self.persisted.environment_catalog {
            if rebind_loopback_route_port(cat, &discovered) {
                changed = true;
            }
        }
        if changed {
            self.save_persisted();
        }
    }

    /// Toggles Electron-parity "Local environment" switch in Settings -> Environments.
    /// Turning OFF goes through the unified unsaved-work guard so local edits are never silently lost.
    pub fn set_local_environment_enabled(&mut self, enabled: bool) {
        if self.persisted.local_environment_enabled == enabled {
            return;
        }
        if !enabled {
            self.request_leave(super::connect::LeaveServer::DisableLocalEnvironment, false);
            return;
        }
        self.persisted.local_environment_enabled = true;
        for cat in &mut self.persisted.environment_catalog {
            if cat.is_local {
                cat.enabled = true;
            }
        }
        self.save_persisted();

        // Re-enable local: attach a discovered running local server (preserving any saved token),
        // or start managed `t3 serve` on `system_bridge`.
        let local_env_id = self
            .persisted
            .environment_catalog
            .iter()
            .find(|c| c.is_local)
            .map(|c| c.environment_id.clone());
        if let Some(id) = local_env_id
            && (self.environment.environment_id == id || self.other_servers.get(&id).is_some())
        {
            return;
        }
        if !self.discovered_local_servers.is_empty() {
            if self.connection.is_live() {
                let srv = self.discovered_local_servers[0].clone();
                let saved_token = self
                    .persisted
                    .environment_catalog
                    .iter()
                    .find(|c| c.environment_id == srv.environment_id)
                    .and_then(|c| {
                        c.routes.iter().find_map(|r| match &r.auth {
                            RouteAuth::Bearer { token, .. } if !token.is_empty() => {
                                Some(token.clone())
                            }
                            _ => None,
                        })
                    })
                    .or_else(|| {
                        self.persisted
                            .saved_environments
                            .iter()
                            .find(|e| e.id == srv.environment_id && !e.bearer_token.is_empty())
                            .map(|e| e.bearer_token.clone())
                    });
                if let Some(token) = saved_token {
                    let managed = self.local_server_url.as_deref() == Some(srv.origin.as_str());
                    let route = make_direct_route(&srv.origin, token, false, managed);
                    upsert_catalog_environment(
                        &mut self.persisted.environment_catalog,
                        &srv.environment_id,
                        &srv.label,
                        None,
                        true,
                        route,
                    );
                    self.save_persisted();
                } else {
                    // No saved token yet: provision a fresh local token additively via AttachDiscoveredLocalServer.
                    self.add_discovered_local_server(0);
                }
            } else {
                self.attach_discovered_local_server(0);
            }
        } else if let Some(hb) = self.host_bridge() {
            hb.send(ClientCommand::StartManagedLocalServer);
            self.set_notice_banner("Starting local environment…");
        }
    }

    pub(super) fn disable_local_environment_now(&mut self) {
        self.persisted.local_environment_enabled = false;
        for cat in &mut self.persisted.environment_catalog {
            if cat.is_local {
                cat.enabled = false;
            }
        }
        self.save_persisted();

        // Disable local WITHOUT touching remote environments!
        if let Some(hb) = self.host_bridge() {
            hb.send(ClientCommand::StopManagedLocalServer);
        }
        self.local_server_running = false;
        self.local_server_url = None;

        let local_ids: Vec<String> = self
            .persisted
            .environment_catalog
            .iter()
            .filter(|c| c.is_local)
            .map(|c| c.environment_id.clone())
            .collect();

        let focused_is_local = local_ids.contains(&self.environment.environment_id)
            || matches!(&self.connection, ConnectionState::Connected { base_url, .. }
                if !self.connected_via_t3_connect
                    && self.active_ssh_tunnel.is_none()
                    && super::connect::is_loopback_origin(base_url));
        if focused_is_local {
            let fallback = self
                .other_servers
                .list()
                .iter()
                .find(|o| !local_ids.contains(&o.id) && o.reach == Reach::Live)
                .map(|o| o.id.clone());
            if let Some(next_id) = fallback {
                self.focus_environment(&next_id, None);
            } else {
                self.disconnect_focused_only();
            }
        }
        self.save_pooled_drafts();
        self.other_servers
            .list_mut()
            .retain(|o| !local_ids.contains(&o.id));
    }

    /// Disconnects only the focused environment without clearing background remote environments.
    pub(crate) fn disconnect_focused_only(&mut self) {
        self.put_drafts_away();
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::Disconnect);
        }
        self.connection = ConnectionState::Disconnected;
        self.connected_via_t3_connect = false;
        self.last_connected_server_key = None;
        self.last_connected_env_id = None;
        self.active_route_id = None;
        self.refused_route_ids.clear();
        self.direct_endpoints.clear();
        self.environment = EnvironmentDescriptor::disconnected();
        self.projects.clear();
        self.threads.clear();
        self.selected_thread = None;
        if self.other_servers.list().is_empty() {
            self.clear_nav_history();
        }
        self.reset_server_session_state(false);
    }

    /// Enables or disables an individual catalog environment (toggle switch in List / Map Details).
    /// Disabling goes through the unified unsaved-work guard.
    pub fn set_catalog_environment_enabled(&mut self, env_id: &str, enabled: bool) {
        let Some(is_local) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == env_id)
            .map(|e| e.is_local)
        else {
            return;
        };
        if is_local {
            self.set_local_environment_enabled(enabled);
            return;
        }
        if !enabled {
            self.request_leave(
                super::connect::LeaveServer::DisableEnvironment(env_id.to_owned()),
                false,
            );
            return;
        }
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            cat.enabled = true;
        }
        self.save_persisted();
        if !self.connection.is_live() {
            self.connect_catalog_environment_focused(env_id);
        }
    }

    pub(super) fn disable_catalog_environment_now(&mut self, env_id: &str) {
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            cat.enabled = false;
        }
        self.save_persisted();
        if self.environment.environment_id == env_id {
            let fallback = self
                .other_servers
                .list()
                .iter()
                .find(|o| o.id != env_id && o.reach == Reach::Live)
                .map(|o| o.id.clone());
            if let Some(next_id) = fallback {
                self.focus_environment(&next_id, None);
            } else {
                self.disconnect_focused_only();
            }
        }
        self.save_pooled_drafts();
        self.other_servers.list_mut().retain(|o| o.id != env_id);
    }

    /// Connects a catalog environment as the focused connection via `ConnectMultiRoute`.
    pub fn connect_catalog_environment_focused(&mut self, env_id: &str) {
        let Some(cat) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|e| e.environment_id == env_id)
            .cloned()
        else {
            return;
        };
        let dpop_key = if self.cloud_account().is_some() {
            self.ensure_dpop_keypair()
        } else {
            self.dpop_key.clone()
        };
        let routes = build_connect_route_targets(
            &cat,
            self.cloud_account(),
            dpop_key.as_ref(),
            &self.persisted.cached_connect_sessions,
        );
        if routes.is_empty() {
            return;
        }
        self.connection = ConnectionState::Connecting(format!("Connecting to {}…", cat.label));
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::ConnectMultiRoute {
                label: cat.label,
                routes,
                background: false,
            });
        }
    }

    pub fn set_environments_view_mode(&mut self, mode: EnvironmentsViewMode) {
        self.persisted.environments_view_mode = mode;
        self.save_persisted();
    }

    pub fn toggle_catalog_environment_pinned(&mut self, env_id: &str) {
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        {
            cat.pinned = !cat.pinned;
            self.save_persisted();
        }
    }

    pub fn move_catalog_route(&mut self, env_id: &str, route_id: &str, delta: isize) {
        let changed = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
            .is_some_and(|cat| move_route(cat, route_id, delta));
        if changed {
            self.save_persisted();
            self.push_catalog_routes_to_env(env_id);
            // Probe immediately if a higher-priority route moved ahead of the active route.
            let active = if self.environment.environment_id == env_id {
                self.active_route_id.clone()
            } else {
                self.other_servers
                    .get(env_id)
                    .and_then(|o| o.live.active_route_id.clone())
            };
            let dpop_key = if self.cloud_account().is_some() {
                self.ensure_dpop_keypair()
            } else {
                self.dpop_key.clone()
            };
            if let Some(cat) = self
                .persisted
                .environment_catalog
                .iter()
                .find(|e| e.environment_id == env_id)
            {
                let probes = higher_priority_probe_targets(
                    cat,
                    active.as_deref(),
                    self.cloud_account(),
                    dpop_key.as_ref(),
                    &self.persisted.cached_connect_sessions,
                );
                if !probes.is_empty() {
                    self.send_to_env(env_id, ClientCommand::ProbeBetterRoute { routes: probes });
                }
            }
        }
    }

    pub fn remove_catalog_route(&mut self, env_id: &str, route_id: &str) {
        let removed = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
            .is_some_and(|cat| remove_route_and_dependents(cat, route_id));
        if !removed {
            return;
        }
        self.save_persisted();
        self.push_catalog_routes_to_env(env_id);
    }

    pub fn remove_catalog_environment(&mut self, env_id: &str) {
        self.request_leave(
            super::connect::LeaveServer::RemoveEnvironment(env_id.to_owned()),
            false,
        );
    }

    pub(super) fn remove_catalog_environment_now(&mut self, env_id: &str) {
        let removed_urls: Vec<String> = self
            .persisted
            .saved_environments
            .iter()
            .filter(|e| e.id == env_id)
            .map(|e| e.base_url.trim_end_matches('/').to_owned())
            .collect();
        self.persisted
            .environment_catalog
            .retain(|e| e.environment_id != env_id);
        self.persisted.saved_environments.retain(|e| e.id != env_id);
        self.persisted
            .saved_ssh_targets
            .retain(|s| s.environment_id.as_deref() != Some(env_id));
        self.persisted.opened_connect_servers.remove(env_id);
        self.persisted.cached_connect_sessions.remove(env_id);
        self.persisted
            .excluded_sidebar_environments
            .retain(|id| id != env_id);
        self.persisted.hidden_servers.retain(|id| id != env_id);
        self.persisted
            .queued_thread_changes
            .retain(|q| q.environment_id != env_id);

        if self.environment.environment_id == env_id {
            let fallback = self
                .other_servers
                .list()
                .iter()
                .find(|o| o.id != env_id && o.reach == Reach::Live)
                .map(|o| o.id.clone());
            if let Some(next_id) = fallback {
                self.focus_environment(&next_id, None);
            } else {
                self.disconnect_focused_only();
            }
        }
        self.other_servers.list_mut().retain(|o| o.id != env_id);
        self.master_feed.forget_env(env_id);
        self.draft_keeper.files.forget_matching(|key| {
            key == env_id
                || key.starts_with(&format!("{env_id}@connect:"))
                || removed_urls
                    .iter()
                    .any(|url| key == format!("{env_id}@direct:{url}"))
        });
        if self.bridge.is_some() {
            crate::storage::clear_warm_cache_for_env(env_id);
        }
        self.save_persisted();
    }

    /// Adds a T3 Connect machine from `cloud_environments` to the live catalog and connects it
    /// simultaneously alongside any already-connected environments!
    pub fn add_t3_connect_environment_simultaneously(
        &mut self,
        environment_id: String,
        label: String,
    ) {
        if self.environment.environment_id == environment_id
            || self.other_servers.get(&environment_id).is_some()
        {
            self.focus_environment(&environment_id, None);
            return;
        }
        upsert_catalog_environment(
            &mut self.persisted.environment_catalog,
            &environment_id,
            &label,
            None,
            false,
            make_relay_route(),
        );
        self.persisted
            .opened_connect_servers
            .insert(environment_id.clone(), label.clone());
        self.save_persisted();

        if !self.connection.is_live() {
            self.connect_t3_connect_environment(environment_id, label);
        } else {
            // Already connected to another machine: keep it focused and immediately spin up the
            // new T3 Connect machine in the live background pool!
            self.set_notice_banner(format!("Connecting to {label}…"));
        }
    }

    // -----------------------------------------------------------------------
    // Peer Links (Link Environment & Link Several dialogs)
    // -----------------------------------------------------------------------

    /// Loads `peerLinks.list` from ALL currently connected environments (focused + pooled).
    pub fn refresh_all_peer_links(&mut self) {
        if self.connection.is_live() {
            self.peer_links_loading = true;
            self.peer_links_error = None;
            self.send_live(ClientCommand::LoadPeerLinks);
        }
        for server in self.other_servers.list_mut() {
            if server.reach == Reach::Live
                && let Some(bridge) = server.bridge.as_ref()
            {
                server.live.peer_links_loading = true;
                server.live.peer_links_error = None;
                bridge.send(ClientCommand::LoadPeerLinks);
            }
        }
    }

    pub fn open_link_environment_dialog(
        &mut self,
        source_env_id: String,
        target_env_id: Option<String>,
    ) {
        let default_target = target_env_id.or_else(|| {
            self.connected_environment_summaries()
                .into_iter()
                .find(|e| e.environment_id != source_env_id && e.reach == Reach::Live)
                .map(|e| e.environment_id)
        });
        let mut dlg = LinkEnvironmentDialogState::new(source_env_id, default_target);
        if dlg.target_env_id.is_none() {
            dlg.manual_mode = true;
        }
        self.peer_link_dialog = Some(dlg);
        self.active_modal = ActiveModal::LinkEnvironment;
    }

    pub fn open_link_several_dialog(&mut self) {
        let mut dlg = LinkSeveralDialogState::default();
        for env in self.connected_environment_summaries() {
            if env.reach == Reach::Live {
                dlg.selected_env_ids.insert(env.environment_id);
            }
        }
        self.link_several_dialog = Some(dlg);
        self.active_modal = ActiveModal::LinkSeveral;
    }

    pub fn close_peer_link_dialogs(&mut self) {
        self.peer_link_dialog = None;
        self.link_several_dialog = None;
        if matches!(
            self.active_modal,
            ActiveModal::LinkEnvironment | ActiveModal::LinkSeveral
        ) {
            self.active_modal = ActiveModal::Settings;
        }
    }

    /// Collects candidate HTTP/HTTPS base URLs by which another machine can reach `target_env_id`.
    /// Excludes loopback and tries every HTTPS endpoint first, then plain-HTTP tailnet, then LAN.
    pub(crate) fn peer_link_urls_for_target(&self, target_env_id: &str) -> Vec<String> {
        let mut preferred: Vec<String> = Vec::new();
        let mut plain_tailnet: Vec<String> = Vec::new();
        let mut plain_lan: Vec<String> = Vec::new();
        let mut push_unique = |raw: &str, is_tailnet: bool| {
            let Some(norm) = normalize_origin(raw) else {
                return;
            };
            if super::connect::is_loopback_origin(&norm) {
                return;
            }
            if norm.starts_with("https://") {
                if !preferred.contains(&norm) {
                    preferred.push(norm);
                }
            } else if is_tailnet {
                if !plain_tailnet.contains(&norm) {
                    plain_lan.retain(|u| u != &norm);
                    plain_tailnet.push(norm);
                }
            } else if !plain_tailnet.contains(&norm) && !plain_lan.contains(&norm) {
                plain_lan.push(norm);
            }
        };
        // 1. Reported direct endpoints and the current connection
        if self.environment.environment_id == target_env_id {
            for ep in &self.direct_endpoints {
                push_unique(&ep.http_base_url, ep.kind.eq_ignore_ascii_case("tailnet"));
            }
            if let ConnectionState::Connected { base_url, .. } = &self.connection {
                push_unique(base_url, false);
            }
        } else if let Some(other) = self.other_servers.get(target_env_id) {
            for ep in &other.live.direct_endpoints {
                push_unique(&ep.http_base_url, ep.kind.eq_ignore_ascii_case("tailnet"));
            }
            if let ConnectionState::Connected { base_url, .. } = &other.live.connection {
                push_unique(base_url, false);
            }
        }
        // 2. Catalog direct routes
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|c| c.environment_id == target_env_id)
        {
            for r in &cat.routes {
                if let Some(u) = r.base_url.as_deref() {
                    push_unique(u, r.tailscale_network || r.kind == RouteKind::Tailnet);
                }
            }
        }
        // 3. Cached T3 Connect relay endpoint (HTTPS)
        if let Some(sess) = self.persisted.cached_connect_sessions.get(target_env_id) {
            push_unique(&sess.http_base_url, false);
        }
        if let Some(cloud) = self
            .cloud_environments
            .iter()
            .find(|c| c.environment_id == target_env_id)
        {
            push_unique(&cloud.endpoint.http_base_url, false);
        }
        preferred.extend(plain_tailnet);
        preferred.extend(plain_lan);
        preferred
    }

    fn env_display_label(&self, env_id: &str) -> String {
        if self.environment.environment_id == env_id && !self.environment.label.trim().is_empty() {
            return self.environment.label.clone();
        }
        if let Some(other) = self.other_servers.get(env_id)
            && !other.label.trim().is_empty()
        {
            return other.label.clone();
        }
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|c| c.environment_id == env_id)
            && !cat.label.trim().is_empty()
        {
            return cat.label.clone();
        }
        env_id.to_owned()
    }

    fn env_has_peer_link(&self, src_id: &str, dst_id: &str) -> bool {
        if self.environment.environment_id == src_id {
            return self.peer_links.iter().any(|l| l.environment_id == dst_id);
        }
        self.other_servers
            .get(src_id)
            .is_some_and(|o| o.live.peer_links.iter().any(|l| l.environment_id == dst_id))
    }

    fn env_peer_links_loading(&self, env_id: &str) -> bool {
        if self.environment.environment_id == env_id {
            return self.peer_links_loading;
        }
        self.other_servers
            .get(env_id)
            .is_some_and(|o| o.live.peer_links_loading)
    }

    fn next_peer_link_request_id(&mut self) -> u64 {
        self.next_peer_link_req_id = self.next_peer_link_req_id.wrapping_add(1).max(1);
        self.next_peer_link_req_id
    }

    pub fn submit_link_environment_dialog(&mut self) {
        let Some(dlg) = self.peer_link_dialog.clone() else {
            return;
        };
        if dlg.busy {
            return;
        }
        if dlg.manual_mode {
            let raw_url = dlg.manual_url.text.trim().to_owned();
            let code = dlg.manual_code.text.trim().to_owned();
            if raw_url.is_empty() || code.is_empty() {
                if let Some(d) = self.peer_link_dialog.as_mut() {
                    d.error = Some("Enter both the target environment URL and pairing code.".to_owned());
                }
                return;
            }
            let req_id = self.next_peer_link_request_id();
            let sent = self.send_to_env(
                &dlg.source_env_id,
                ClientCommand::LinkPeerEnvironment {
                    request_id: req_id,
                    url: raw_url,
                    alternate_urls: Vec::new(),
                    pairing_code: code,
                    access: dlg.access.as_wire().to_owned(),
                    expected_environment_id: None,
                    expected_label: None,
                },
            );
            if let Some(d) = self.peer_link_dialog.as_mut() {
                if sent {
                    d.busy = true;
                    d.error = None;
                    d.in_flight = Some(InFlightPeerLink {
                        source_env_id: dlg.source_env_id.clone(),
                        target_env_id: None,
                        manual_mode: true,
                        access: dlg.access,
                        also_link_back: false,
                        linking_reverse: false,
                        pending_mint_id: None,
                        pending_link_id: Some(req_id),
                        expected_mint_from: None,
                        expected_link_from: Some(dlg.source_env_id),
                    });
                } else {
                    d.error = Some("Source environment is not connected.".to_owned());
                }
            }
            return;
        }

        let Some(target_id) = dlg.target_env_id.clone() else {
            if let Some(d) = self.peer_link_dialog.as_mut() {
                d.error = Some("Choose a target environment to link.".to_owned());
            }
            return;
        };
        let mint_id = self.next_peer_link_request_id();
        let sent = self.send_to_env(
            &target_id,
            ClientCommand::MintPeerLinkPairingCode {
                request_id: mint_id,
                access: dlg.access.as_wire().to_owned(),
            },
        );
        if let Some(d) = self.peer_link_dialog.as_mut() {
            if sent {
                d.busy = true;
                d.error = None;
                d.in_flight = Some(InFlightPeerLink {
                    source_env_id: dlg.source_env_id,
                    target_env_id: Some(target_id.clone()),
                    manual_mode: false,
                    access: dlg.access,
                    also_link_back: dlg.also_link_back,
                    linking_reverse: false,
                    pending_mint_id: Some(mint_id),
                    pending_link_id: None,
                    expected_mint_from: Some(target_id),
                    expected_link_from: None,
                });
            } else {
                d.error = Some("Target environment must be online to link without a code. Switch to manual pairing code instead.".to_owned());
            }
        }
    }

    pub fn submit_link_several_dialog(&mut self) {
        let Some((ids, access)) = self.link_several_dialog.as_ref().and_then(|dlg| {
            if dlg.busy {
                return None;
            }
            let mut ids: Vec<String> = dlg.selected_env_ids.iter().cloned().collect();
            ids.sort();
            Some((ids, dlg.access))
        }) else {
            return;
        };
        if ids.len() < 2 {
            if let Some(dlg) = self.link_several_dialog.as_mut() {
                dlg.errors = vec!["Select at least 2 connected environments.".to_owned()];
            }
            return;
        }
        if ids.iter().any(|id| self.env_peer_links_loading(id)) {
            if let Some(dlg) = self.link_several_dialog.as_mut() {
                dlg.errors = vec![
                    "Still loading existing links for selected environments. Try again in a moment."
                        .to_owned(),
                ];
            }
            return;
        }
        let mut queue = VecDeque::new();
        for src in &ids {
            for dst in &ids {
                if src != dst && !self.env_has_peer_link(src, dst) {
                    queue.push_back((src.clone(), dst.clone()));
                }
            }
        }
        if queue.is_empty() {
            self.set_notice_banner("All selected environments are already linked to each other.");
            self.close_peer_link_dialogs();
            return;
        }
        if let Some(dlg) = self.link_several_dialog.as_mut() {
            dlg.total = queue.len();
            dlg.completed = 0;
            dlg.errors.clear();
            dlg.queue = queue;
            dlg.in_flight_access = Some(access);
            dlg.busy = true;
        }
        self.advance_link_several_queue();
    }

    fn advance_link_several_queue(&mut self) {
        let next_pair = self
            .link_several_dialog
            .as_mut()
            .and_then(|d| d.queue.pop_front());
        let Some((src, dst)) = next_pair else {
            if let Some(d) = self.link_several_dialog.as_mut() {
                d.busy = false;
                d.active_pair = None;
                d.active_mint_id = None;
                d.active_link_id = None;
                d.in_flight_access = None;
                let completed = d.completed;
                let err_count = d.errors.len();
                if err_count == 0 {
                    self.set_notice_banner(format!("Linked {completed} environment pairs."));
                    self.close_peer_link_dialogs();
                }
            }
            self.refresh_all_peer_links();
            return;
        };
        let access_wire = self
            .link_several_dialog
            .as_ref()
            .and_then(|d| d.in_flight_access)
            .unwrap_or(PeerLinkAccess::ApprovalRequired)
            .as_wire()
            .to_owned();
        let mint_id = self.next_peer_link_request_id();
        let sent = self.send_to_env(
            &dst,
            ClientCommand::MintPeerLinkPairingCode {
                request_id: mint_id,
                access: access_wire,
            },
        );
        let dst_name = self.env_display_label(&dst);
        if let Some(d) = self.link_several_dialog.as_mut() {
            d.active_pair = Some((src.clone(), dst.clone()));
            if sent {
                d.active_mint_id = Some(mint_id);
            } else {
                d.errors.push(format!("{dst_name} is offline"));
                self.advance_link_several_queue();
            }
        }
    }

    pub fn unlink_peer_link(&mut self, source_env_id: &str, target_env_id: &str) {
        if self.send_to_env(
            source_env_id,
            ClientCommand::UnlinkPeerEnvironment {
                environment_id: target_env_id.to_owned(),
            },
        ) {
            self.set_notice_banner("Removing environment link…");
        } else {
            self.set_error_banner("Source environment is not connected.");
        }
    }

    pub(super) fn handle_peer_link_code_minted(
        &mut self,
        from_env_id: &str,
        request_id: u64,
        result: Result<String, String>,
    ) {
        // 1. Check LinkEnvironmentDialog using immutable in-flight snapshot & sender validation
        if let Some(in_flight) = self
            .peer_link_dialog
            .as_ref()
            .and_then(|d| d.in_flight.clone())
            && in_flight.pending_mint_id == Some(request_id)
            && in_flight.expected_mint_from.as_deref() == Some(from_env_id)
        {
            match result {
                Ok(code) => {
                    let (src_id, dst_id) = if in_flight.linking_reverse {
                        (
                            in_flight.target_env_id.clone().unwrap_or_default(),
                            in_flight.source_env_id.clone(),
                        )
                    } else {
                        (
                            in_flight.source_env_id.clone(),
                            in_flight.target_env_id.clone().unwrap_or_default(),
                        )
                    };
                    let mut urls = self.peer_link_urls_for_target(&dst_id);
                    let primary_url = if urls.is_empty() {
                        String::new()
                    } else {
                        urls.remove(0)
                    };
                    if primary_url.is_empty() {
                        if let Some(d) = self.peer_link_dialog.as_mut() {
                            d.in_flight = None;
                            d.busy = false;
                            d.error = Some("No reachable non-loopback URL known for target environment.".to_owned());
                        }
                        return;
                    }
                    let dst_label = Some(self.env_display_label(&dst_id));
                    let link_req_id = self.next_peer_link_request_id();
                    let sent = self.send_to_env(
                        &src_id,
                        ClientCommand::LinkPeerEnvironment {
                            request_id: link_req_id,
                            url: primary_url,
                            alternate_urls: urls,
                            pairing_code: code,
                            access: in_flight.access.as_wire().to_owned(),
                            expected_environment_id: Some(dst_id),
                            expected_label: dst_label,
                        },
                    );
                    if let Some(d) = self.peer_link_dialog.as_mut() {
                        if sent {
                            if let Some(flight) = d.in_flight.as_mut() {
                                flight.pending_mint_id = None;
                                flight.expected_mint_from = None;
                                flight.pending_link_id = Some(link_req_id);
                                flight.expected_link_from = Some(src_id);
                            }
                        } else {
                            d.in_flight = None;
                            d.busy = false;
                            d.error = Some("Source environment disconnected.".to_owned());
                        }
                    }
                }
                Err(err) => {
                    let label = self.env_display_label(from_env_id);
                    if let Some(d) = self.peer_link_dialog.as_mut() {
                        d.in_flight = None;
                        d.busy = false;
                        d.error = Some(format!("Could not mint pairing code on {label}: {err}"));
                    }
                }
            }
            return;
        }

        // 2. Check LinkSeveralDialog (validating sender == active dst)
        if let Some(dlg) = self.link_several_dialog.clone()
            && dlg.active_mint_id == Some(request_id)
            && let Some((src_id, dst_id)) = dlg.active_pair
            && from_env_id == dst_id
        {
            let src_name = self.env_display_label(&src_id);
            let dst_name = self.env_display_label(&dst_id);
            match result {
                Ok(code) => {
                    let mut urls = self.peer_link_urls_for_target(&dst_id);
                    let primary_url = if urls.is_empty() {
                        String::new()
                    } else {
                        urls.remove(0)
                    };
                    if primary_url.is_empty() {
                        if let Some(d) = self.link_several_dialog.as_mut() {
                            d.active_mint_id = None;
                            d.errors.push(format!("{src_name} → {dst_name}: no reachable URL"));
                        }
                        self.advance_link_several_queue();
                        return;
                    }
                    let access_wire = dlg
                        .in_flight_access
                        .unwrap_or(dlg.access)
                        .as_wire()
                        .to_owned();
                    let link_req_id = self.next_peer_link_request_id();
                    let sent = self.send_to_env(
                        &src_id,
                        ClientCommand::LinkPeerEnvironment {
                            request_id: link_req_id,
                            url: primary_url,
                            alternate_urls: urls,
                            pairing_code: code,
                            access: access_wire,
                            expected_environment_id: Some(dst_id),
                            expected_label: Some(dst_name.clone()),
                        },
                    );
                    if let Some(d) = self.link_several_dialog.as_mut() {
                        d.active_mint_id = None;
                        if sent {
                            d.active_link_id = Some(link_req_id);
                        } else {
                            d.errors.push(format!("{src_name} disconnected"));
                            self.advance_link_several_queue();
                        }
                    }
                }
                Err(err) => {
                    if let Some(d) = self.link_several_dialog.as_mut() {
                        d.active_mint_id = None;
                        d.errors.push(format!("{src_name} → {dst_name}: {err}"));
                    }
                    self.advance_link_several_queue();
                }
            }
        }
    }

    pub(super) fn handle_peer_link_created(
        &mut self,
        from_env_id: &str,
        request_id: u64,
        result: Result<Box<PeerLinkSummary>, String>,
    ) {
        self.send_to_env(from_env_id, ClientCommand::LoadPeerLinks);

        if let Some(in_flight) = self
            .peer_link_dialog
            .as_ref()
            .and_then(|d| d.in_flight.clone())
            && in_flight.pending_link_id == Some(request_id)
            && in_flight.expected_link_from.as_deref() == Some(from_env_id)
        {
            match result {
                Ok(summary) => {
                    if !in_flight.manual_mode
                        && in_flight.also_link_back
                        && !in_flight.linking_reverse
                        && in_flight.target_env_id.is_some()
                    {
                        let mint_id = self.next_peer_link_request_id();
                        if self.send_to_env(
                            &in_flight.source_env_id,
                            ClientCommand::MintPeerLinkPairingCode {
                                request_id: mint_id,
                                access: in_flight.access.as_wire().to_owned(),
                            },
                        ) {
                            if let Some(d) = self.peer_link_dialog.as_mut()
                                && let Some(flight) = d.in_flight.as_mut()
                            {
                                flight.linking_reverse = true;
                                flight.pending_link_id = None;
                                flight.expected_link_from = None;
                                flight.pending_mint_id = Some(mint_id);
                                flight.expected_mint_from = Some(in_flight.source_env_id);
                            }
                            return;
                        }
                    }
                    self.set_notice_banner(format!("Linked environment {}.", summary.label));
                    self.close_peer_link_dialogs();
                    self.refresh_all_peer_links();
                }
                Err(err) => {
                    if let Some(d) = self.peer_link_dialog.as_mut() {
                        d.in_flight = None;
                        d.busy = false;
                        d.error = Some(err);
                    }
                }
            }
            return;
        }

        if let Some(dlg) = self.link_several_dialog.clone()
            && dlg.active_link_id == Some(request_id)
            && dlg
                .active_pair
                .as_ref()
                .is_some_and(|(src_id, _)| src_id == from_env_id)
        {
            let pair_label = dlg
                .active_pair
                .as_ref()
                .map(|(a, b)| format!("{} → {}", self.env_display_label(a), self.env_display_label(b)))
                .unwrap_or_default();
            if let Some(d) = self.link_several_dialog.as_mut() {
                d.active_link_id = None;
                match result {
                    Ok(_) => d.completed += 1,
                    Err(err) => d.errors.push(format!("{pair_label}: {err}")),
                }
            }
            self.advance_link_several_queue();
        }
    }

    pub(super) fn handle_peer_link_removed(
        &mut self,
        from_env_id: &str,
        environment_id: String,
        result: Result<crate::protocol::PeerLinkUnlinkOutcome, String>,
    ) {
        match result {
            Ok(outcome) => {
                if self.environment.environment_id == from_env_id {
                    self.peer_links.retain(|l| l.environment_id != environment_id);
                } else if let Some(other) = self.other_servers.get_mut_pub(from_env_id) {
                    other.live.peer_links.retain(|l| l.environment_id != environment_id);
                }
                self.send_to_env(from_env_id, ClientCommand::LoadPeerLinks);
                if !outcome.ended_there {
                    let target_name = self.env_display_label(&environment_id);
                    self.set_notice_banner(format!(
                        "Removed link locally, but {target_name} couldn’t be reached to revoke its peer token."
                    ));
                } else {
                    self.set_notice_banner("Environment link removed.");
                }
            }
            Err(err) => {
                self.set_error_banner(format!("Could not remove environment link: {err}"));
            }
        }
    }
}

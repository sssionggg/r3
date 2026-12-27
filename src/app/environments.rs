#![forbid(unsafe_code)]

//! Simultaneous multi-environment live session pool, zero-latency environment hot-swapping,
//! local environment lifecycle, route failover/learning, and peer-link orchestration.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use rune::TextEdit;

use super::active_workspace::{ActiveWorkspace, GitDraft, VcsAction};
use super::automations::{TaskForm, WorkflowReply};
use super::browser::Browser;
use super::env_catalog::{
    build_connect_route_targets, can_remove_route, higher_priority_probe_targets,
    make_direct_route, make_relay_route, make_ssh_route, merge_learned_routes, move_route,
    normalize_origin, rebind_loopback_route_port, upsert_catalog_environment,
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
    HostPressure, IssueDetail, IssueEntry, PeerLinkAccess, PeerLinkSummary, ProjectedSubagent,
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
    pub host_cloud_link_state: Option<HostCloudLinkState>,
    pub providers: TrackedVec<ServerProvider>,
    pub default_models: DefaultModels,
    pub model_capability_profiles: TrackedMap<String, Vec<ProviderOptionDescriptor>>,
    pub archived_threads: TrackedVec<ThreadShell>,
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
    pub optimistic_running_threads: HashMap<String, Instant>,
    pub composer_content: ComposerContent,
    pub composer_drafts: ComposerDrafts,
    pub composer_citations: Vec<AssistantCitation>,
    pub composer_citation_drafts: HashMap<String, Vec<AssistantCitation>>,
    pub composer_aside: Option<ComposerContent>,
    pub returned_messages: HashMap<String, ComposerContent>,
    pub composer_stashes: Vec<ComposerStashEntry>,
    pub side_chat_composers: HashMap<String, TextEdit>,
    pub side_chat_citations: HashMap<String, Vec<AssistantCitation>>,
    pub popout_composers: HashMap<String, TextEdit>,
    pub queued_runs: HashMap<String, Vec<QueuedRunItem>>,
    pub active_run_ids: HashMap<String, String>,
    pub run_stops: HashMap<String, RunStops>,
    pub force_stopping: HashSet<String>,
    pub worktree_setups: HashMap<String, WorktreeSetupSnapshot>,
    pub runtime_requests: RuntimeRequests,
    pub secret_inputs: HashMap<String, TextEdit>,
    pub secret_field_inputs: HashMap<(String, String), TextEdit>,
    pub pull_requests: TrackedVec<PullRequestEntry>,
    pub pr_viewers: HashMap<String, String>,
    pub pr_reply: TextEdit,
    pub pr_reply_drafts: HashMap<(String, String), TextEdit>,
    pub pr_reviews: PrReviews,
    pub pr_quick_fix_threads: HashMap<(String, u64), String>,
    pub issues: TrackedVec<IssueEntry>,
    pub issue_details: HashMap<String, IssueDetail>,
    pub issue_detail_order: VecDeque<String>,
    pub workflows: WorkflowRunsSnapshot,
    pub workflows_feed: FeedState,
    pub workflow_replies: HashMap<(String, String), WorkflowReply>,
    pub scheduled_tasks: Vec<ScheduledTaskSummary>,
    pub scheduled_tasks_feed: FeedState,
    pub scheduled_tasks_zone: Option<String>,
    pub starting_tasks: HashSet<String>,
    pub task_drafts: HashMap<Option<String>, TaskForm>,
    pub usage_summary: Arc<UsageSummary>,
    pub usage_cache: HashMap<UsageWindow, Arc<UsageSummary>>,
    pub usage_loading: bool,
    pub usage_error: Option<String>,
    pub host_pressure: Option<HostPressure>,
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
            host_cloud_link_state: None,
            providers: TrackedVec::default(),
            default_models: DefaultModels::default(),
            model_capability_profiles: TrackedMap::default(),
            archived_threads: TrackedVec::default(),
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
            optimistic_running_threads: HashMap::new(),
            composer_content: ComposerContent::default(),
            composer_drafts: ComposerDrafts::default(),
            composer_citations: Vec::new(),
            composer_citation_drafts: HashMap::new(),
            composer_aside: None,
            returned_messages: HashMap::new(),
            composer_stashes: Vec::new(),
            side_chat_composers: HashMap::new(),
            side_chat_citations: HashMap::new(),
            popout_composers: HashMap::new(),
            queued_runs: HashMap::new(),
            active_run_ids: HashMap::new(),
            run_stops: HashMap::new(),
            force_stopping: HashSet::new(),
            worktree_setups: HashMap::new(),
            runtime_requests: RuntimeRequests::default(),
            secret_inputs: HashMap::new(),
            secret_field_inputs: HashMap::new(),
            pull_requests: TrackedVec::default(),
            pr_viewers: HashMap::new(),
            pr_reply: TextEdit::default(),
            pr_reply_drafts: HashMap::new(),
            pr_reviews: PrReviews::default(),
            pr_quick_fix_threads: HashMap::new(),
            issues: TrackedVec::default(),
            issue_details: HashMap::new(),
            issue_detail_order: VecDeque::new(),
            workflows: WorkflowRunsSnapshot::default(),
            workflows_feed: FeedState::default(),
            workflow_replies: HashMap::new(),
            scheduled_tasks: Vec::new(),
            scheduled_tasks_feed: FeedState::default(),
            scheduled_tasks_zone: None,
            starting_tasks: HashSet::new(),
            task_drafts: HashMap::new(),
            usage_summary: Arc::new(UsageSummary::default()),
            usage_cache: HashMap::new(),
            usage_loading: false,
            usage_error: None,
            host_pressure: None,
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
        if !keeps_drafts && has_drafts {
            losses.push("unsent drafts".to_owned());
        }
        if !self.pr_reply.text.trim().is_empty()
            || self.pr_reply_drafts.values().any(|e| !e.text.trim().is_empty())
        {
            losses.push("unsent pull request replies".to_owned());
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
        if self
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
    pub pending_mint_id: Option<u64>,
    pub pending_link_id: Option<u64>,
    /// True once the forward link succeeded and we are now linking target -> source.
    pub linking_reverse: bool,
}

impl LinkEnvironmentDialogState {
    pub fn new(source_env_id: String, target_env_id: Option<String>) -> Self {
        Self {
            source_env_id,
            target_env_id,
            manual_mode: false,
            manual_url: TextEdit::default(),
            manual_code: TextEdit::default(),
            access: PeerLinkAccess::AutoAcceptEdits,
            also_link_back: true,
            busy: false,
            error: None,
            pending_mint_id: None,
            pending_link_id: None,
            linking_reverse: false,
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
}

impl Default for LinkSeveralDialogState {
    fn default() -> Self {
        Self {
            selected_env_ids: HashSet::new(),
            access: PeerLinkAccess::AutoAcceptEdits,
            busy: false,
            completed: 0,
            total: 0,
            errors: Vec::new(),
            queue: VecDeque::new(),
            active_pair: None,
            active_mint_id: None,
            active_link_id: None,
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
    pub waiting_count: usize,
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
            bridge.send(cmd);
            true
        } else {
            false
        }
    }

    /// Drains events from the host-wide `system_bridge` (local server discovery, managed local
    /// server lifecycle, SSH host discovery, Clerk account auth & T3 Connect environment list).
    pub fn poll_system_bridge(&mut self) -> bool {
        let events = match self.system_bridge.as_ref() {
            Some(bridge) => bridge.drain(),
            None => return false,
        };
        if events.is_empty() {
            return false;
        }
        for ev in events {
            self.apply_event(ev);
        }
        true
    }

    /// Packs the currently focused environment's live state and `ServerBridge` into an
    /// `OtherServer` so it continues running uninterrupted in the background pool.
    fn pack_focused_environment(&mut self) -> Option<OtherServer> {
        let env_id = self.environment.environment_id.clone();
        if env_id.is_empty() {
            return None;
        }
        // Flush any dirty open file and active composer draft before swapping away.
        self.set_file_edit_aside();
        self.close_workspace_file();
        self.stop_dictation();
        self.close_diff_note();
        self.leave_queued_edit();
        let composer_content = self.take_composer();
        self.detach_terminal();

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
            bridge.send(ClientCommand::SetBackgroundMode(true));
            server.bridge = Some(bridge);
        }

        let live = server.live.as_mut();
        live.connection = std::mem::take(&mut self.connection);
        live.connected_via_t3_connect = std::mem::take(&mut self.connected_via_t3_connect);
        live.last_connected_server_key = self.last_connected_server_key.take();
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
        live.host_cloud_link_state = self.host_cloud_link_state.take();
        live.providers = std::mem::take(&mut self.providers);
        live.default_models = std::mem::take(&mut self.default_models);
        live.model_capability_profiles = std::mem::take(&mut self.model_capability_profiles);
        live.archived_threads = std::mem::take(&mut self.archived_threads);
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
        live.optimistic_running_threads = std::mem::take(&mut self.optimistic_running_threads);
        live.composer_content = composer_content;
        live.composer_drafts = std::mem::take(&mut self.composer_drafts);
        live.composer_citations = std::mem::take(&mut self.composer_citations);
        live.composer_citation_drafts = std::mem::take(&mut self.composer_citation_drafts);
        live.composer_aside = self.composer_aside.take();
        live.returned_messages = std::mem::take(&mut self.returned_messages);
        live.composer_stashes = std::mem::take(&mut self.composer_stashes);
        live.side_chat_composers = std::mem::take(&mut self.side_chat_composers);
        live.side_chat_citations = std::mem::take(&mut self.side_chat_citations);
        live.popout_composers = std::mem::take(&mut self.popout_composers);
        live.queued_runs = std::mem::take(&mut self.queued_runs);
        live.active_run_ids = std::mem::take(&mut self.active_run_ids);
        live.run_stops = std::mem::take(&mut self.run_stops);
        live.force_stopping = std::mem::take(&mut self.force_stopping);
        live.worktree_setups = std::mem::take(&mut self.worktree_setups);
        live.runtime_requests = std::mem::take(&mut self.runtime_requests);
        live.secret_inputs = std::mem::take(&mut self.secret_inputs);
        live.secret_field_inputs = std::mem::take(&mut self.secret_field_inputs);
        live.pull_requests = std::mem::take(&mut self.pull_requests);
        live.pr_viewers = std::mem::take(&mut self.pr_viewers);
        live.pr_reply = std::mem::take(&mut self.pr_reply);
        live.pr_reply_drafts = std::mem::take(&mut self.pr_reply_drafts);
        live.pr_reviews = std::mem::take(&mut self.pr_reviews);
        live.pr_quick_fix_threads = std::mem::take(&mut self.pr_quick_fix_threads);
        live.issues = std::mem::take(&mut self.issues);
        live.issue_details = std::mem::take(&mut self.issue_details);
        live.issue_detail_order = std::mem::take(&mut self.issue_detail_order);
        live.workflows = std::mem::take(&mut self.workflows);
        live.workflows_feed = std::mem::take(&mut self.workflows_feed);
        live.workflow_replies = std::mem::take(&mut self.workflow_replies);
        live.scheduled_tasks = std::mem::take(&mut self.scheduled_tasks);
        live.scheduled_tasks_feed = std::mem::take(&mut self.scheduled_tasks_feed);
        live.scheduled_tasks_zone = self.scheduled_tasks_zone.take();
        live.starting_tasks = std::mem::take(&mut self.starting_tasks);
        live.task_drafts = std::mem::take(&mut self.task_drafts);
        live.usage_summary = std::mem::replace(&mut self.usage_summary, Arc::new(UsageSummary::default()));
        live.usage_cache = std::mem::take(&mut self.usage_cache);
        live.usage_loading = std::mem::take(&mut self.usage_loading);
        live.usage_error = self.usage_error.take();
        live.host_pressure = self.host_pressure.take();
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
        live.shown_workspace = std::mem::take(&mut self.shown_workspace);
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

        // Mark its current way as already connected so `sync_other_servers` doesn't restart its bridge!
        server.mark_way_synced();
        Some(server)
    }

    /// Unpacks a pooled `OtherServer` into `AppState`'s focused environment slots with zero
    /// reconnect and zero unsaved-work loss.
    fn unpack_focused_environment(&mut self, mut server: OtherServer) {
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

        self.bridge = server.bridge.take();
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::SetBackgroundMode(false));
        }

        self.connection = live.connection;
        self.connected_via_t3_connect = live.connected_via_t3_connect;
        self.last_connected_server_key = live.last_connected_server_key;
        self.environment = live.environment;
        self.active_route_id = live.active_route_id;
        self.refused_route_ids = live.refused_route_ids;
        self.direct_endpoints = live.direct_endpoints;
        self.auth_session = std::mem::take(&mut server.auth);
        self.auth_access = live.auth_access;
        self.peer_links = live.peer_links;
        self.peer_links_loading = live.peer_links_loading;
        self.peer_links_error = live.peer_links_error;
        self.host_cloud_link_state = live.host_cloud_link_state;
        self.providers = live.providers;
        self.default_models = live.default_models;
        self.model_capability_profiles = live.model_capability_profiles;
        self.projects = std::mem::take(&mut server.projects).into();
        self.threads = std::mem::take(&mut server.threads).into();
        self.archived_threads = live.archived_threads;
        self.timelines = live.timelines;
        self.timeline_lru = live.timeline_lru;
        self.timeline_run_ids = live.timeline_run_ids;
        self.thread_subagents = live.thread_subagents;
        self.loading_threads = live.loading_threads;
        self.cached_thread_pages = live.cached_thread_pages;
        self.cached_thread_page_order = live.cached_thread_page_order;
        self.thread_sequences = live.thread_sequences;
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
        self.optimistic_running_threads = live.optimistic_running_threads;
        self.composer_drafts = live.composer_drafts;
        self.composer_citations = live.composer_citations;
        self.composer_citation_drafts = live.composer_citation_drafts;
        self.composer_aside = live.composer_aside;
        self.returned_messages = live.returned_messages;
        self.composer_stashes = live.composer_stashes;
        self.side_chat_composers = live.side_chat_composers;
        self.side_chat_citations = live.side_chat_citations;
        self.popout_composers = live.popout_composers;
        self.set_composer(live.composer_content);
        self.queued_runs = live.queued_runs;
        self.active_run_ids = live.active_run_ids;
        self.run_stops = live.run_stops;
        self.force_stopping = live.force_stopping;
        self.worktree_setups = live.worktree_setups;
        self.runtime_requests = live.runtime_requests;
        self.secret_inputs = live.secret_inputs;
        self.secret_field_inputs = live.secret_field_inputs;
        self.pull_requests = live.pull_requests;
        self.pr_viewers = live.pr_viewers;
        self.pr_reply = live.pr_reply;
        self.pr_reply_drafts = live.pr_reply_drafts;
        self.pr_reviews = live.pr_reviews;
        self.pr_quick_fix_threads = live.pr_quick_fix_threads;
        self.issues = live.issues;
        self.issue_details = live.issue_details;
        self.issue_detail_order = live.issue_detail_order;
        self.workflows = live.workflows;
        self.workflows_feed = live.workflows_feed;
        self.workflow_replies = live.workflow_replies;
        self.scheduled_tasks = live.scheduled_tasks;
        self.scheduled_tasks_feed = live.scheduled_tasks_feed;
        self.scheduled_tasks_zone = live.scheduled_tasks_zone;
        self.starting_tasks = live.starting_tasks;
        self.task_drafts = live.task_drafts;
        self.usage_summary = live.usage_summary;
        self.usage_cache = live.usage_cache;
        self.usage_loading = live.usage_loading;
        self.usage_error = live.usage_error;
        self.host_pressure = live.host_pressure;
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
        self.shown_workspace = live.shown_workspace;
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
        let Some(pos) = self.other_servers.list().iter().position(|o| {
            o.id == env_id && o.bridge.is_some() && matches!(o.reach, Reach::Live | Reach::Connecting)
        }) else {
            return false;
        };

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

        if let Some(tid) = target_thread_id {
            self.select_thread(tid);
        } else if let Some(tid) = self.selected_thread.clone() {
            self.select_thread(tid);
        } else if let Some(initial) = super::pick_initial_thread(&self.threads).map(|t| t.id.clone())
        {
            self.select_thread(initial);
        }

        // Hydrate active-view feeds if the newly focused environment hasn't fetched them yet.
        if self.connection.is_live() {
            if self.active_modal == ActiveModal::Settings {
                self.send_live(ClientCommand::SubscribeAuthAccess);
                self.send_live(ClientCommand::LoadPeerLinks);
                self.send_live(ClientCommand::FetchHostCloudLinkState);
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
    /// `BranchToolbarEnvironmentSelector` parity), preserving the current draft prompt and
    /// composer attachments across the 0ms environment swap.
    pub fn switch_draft_environment(&mut self, env_id: &str) {
        self.draft_hero_env_menu_open = false;
        if env_id.is_empty() || self.environment.environment_id == env_id {
            return;
        }
        let carried = self.take_composer();
        if self.focus_environment(env_id, None) {
            self.start_new_draft_thread();
            if !carried.is_empty() {
                self.set_composer(carried);
            }
        } else if !carried.is_empty() {
            self.set_composer(carried);
        }
    }

    /// Parks the currently focused live environment into `other_servers` and spawns a fresh
    /// `ServerBridge` for `self.bridge`, allowing an additive new environment connection without
    /// tearing down any existing connection or losing any unsaved work.
    pub(crate) fn park_focused_for_additive_connect(&mut self) -> bool {
        if !self.connection.is_live() || self.environment.environment_id.is_empty() {
            return false;
        }
        let Some(outgoing) = self.pack_focused_environment() else {
            return false;
        };
        let outgoing_id = outgoing.id.clone();
        self.other_servers
            .list_mut()
            .retain(|o| o.id != outgoing_id);
        self.other_servers.list_mut().push(outgoing);

        let next_bridge = self.spawn_foreground_bridge();
        self.bridge = Some(next_bridge);
        self.connection = ConnectionState::Disconnected;
        self.environment = EnvironmentDescriptor::disconnected();
        self.selected_thread = None;
        true
    }

    fn spawn_foreground_bridge(&self) -> ServerBridge {
        #[cfg(not(test))]
        let bridge = ServerBridge::spawn();
        #[cfg(test)]
        let bridge = ServerBridge::recording().0;
        if let Some(waker) = self.window_waker.clone() {
            bridge.set_waker(move || waker());
        }
        bridge
    }

    /// Returns a unified snapshot of all known/connected environments (focused first, followed by
    /// enabled pooled environments and disabled/unconnected catalog entries).
    pub fn connected_environment_summaries(&self) -> Vec<ConnectedEnvSummary> {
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
            let waiting_count = self
                .threads
                .iter()
                .filter(|t| t.is_in_inbox() && t.needs_attention())
                .count();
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
                routes: cat.map(|c| c.routes.clone()).unwrap_or_default(),
                peer_links: self.peer_links.clone(),
                peer_links_loading: self.peer_links_loading,
                peer_links_error: self.peer_links_error.clone(),
                project_count: self.projects.len(),
                thread_count: self.threads.iter().filter(|t| t.is_listed()).count(),
                waiting_count,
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
            let waiting_count = server
                .threads
                .iter()
                .filter(|t| t.is_in_inbox() && t.needs_attention())
                .count();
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
                routes: cat.map(|c| c.routes.clone()).unwrap_or_default(),
                peer_links: server.live.peer_links.clone(),
                peer_links_loading: server.live.peer_links_loading,
                peer_links_error: server.live.peer_links_error.clone(),
                project_count: server.projects.len(),
                thread_count: server.threads.iter().filter(|t| t.is_listed()).count(),
                waiting_count,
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
                routes: cat.routes.clone(),
                peer_links: Vec::new(),
                peer_links_loading: false,
                peer_links_error: None,
                project_count: 0,
                thread_count: 0,
                waiting_count: 0,
            });
        }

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
        if self.active_route_id.is_none() {
            self.active_route_id = Some(route.id.clone());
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
    }

    /// Processes `ServerConfig.directEndpoints` for either the focused or a pooled environment,
    /// persisting learned LAN/Tailscale routes and triggering a background `ProbeBetterRoute`
    /// upgrade if a faster direct route was discovered while on T3 Connect!
    pub(super) fn handle_direct_endpoints_learned(
        &mut self,
        env_id: &str,
        endpoints: &[ServerDirectEndpoint],
    ) {
        if env_id.is_empty() || endpoints.is_empty() {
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
    pub fn set_local_environment_enabled(&mut self, enabled: bool) {
        if self.persisted.local_environment_enabled == enabled {
            return;
        }
        self.persisted.local_environment_enabled = enabled;
        for cat in &mut self.persisted.environment_catalog {
            if cat.is_local {
                cat.enabled = enabled;
            }
        }
        self.save_persisted();

        if enabled {
            // Re-enable local: attach a discovered running local server, or start managed t3 serve!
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
                    // Add it alongside currently connected remote environments via catalog sync!
                    let srv = self.discovered_local_servers[0].clone();
                    let managed = self.local_server_url.as_deref() == Some(srv.origin.as_str());
                    let route = make_direct_route(&srv.origin, String::new(), false, managed);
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
                    self.attach_discovered_local_server(0);
                }
            } else if self.host_bridge().is_some() {
                if let Some(hb) = self.host_bridge() {
                    hb.send(ClientCommand::StartManagedLocalServer);
                }
                self.set_notice_banner("Starting local environment…");
            }
        } else {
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

            // If focused environment is local, swap to an online remote environment first.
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
            // Drop any local servers from background pool.
            self.other_servers
                .list_mut()
                .retain(|o| !local_ids.contains(&o.id));
        }
    }

    /// Disconnects only the focused environment without clearing background remote environments.
    pub(crate) fn disconnect_focused_only(&mut self) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::Disconnect);
        }
        self.connection = ConnectionState::Disconnected;
        self.connected_via_t3_connect = false;
        self.active_route_id = None;
        self.refused_route_ids.clear();
        self.direct_endpoints.clear();
        self.environment = EnvironmentDescriptor::disconnected();
        self.projects.clear();
        self.threads.clear();
        self.selected_thread = None;
        self.reset_server_session_state(false);
    }

    /// Enables or disables an individual catalog environment (toggle switch in List / Map Details).
    pub fn set_catalog_environment_enabled(&mut self, env_id: &str, enabled: bool) {
        let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        else {
            return;
        };
        if cat.is_local {
            self.set_local_environment_enabled(enabled);
            return;
        }
        cat.enabled = enabled;
        self.save_persisted();

        if !enabled {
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
        } else if !self.connection.is_live() {
            // No focused environment currently connected: connect this one as focused!
            self.connect_catalog_environment_focused(env_id);
        }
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
        let Some(cat) = self
            .persisted
            .environment_catalog
            .iter_mut()
            .find(|e| e.environment_id == env_id)
        else {
            return;
        };
        if !can_remove_route(cat, route_id) {
            return;
        }
        cat.routes.retain(|r| r.id != route_id);
        self.save_persisted();
    }

    pub fn remove_catalog_environment(&mut self, env_id: &str) {
        self.persisted
            .environment_catalog
            .retain(|e| e.environment_id != env_id);
        self.persisted.saved_environments.retain(|e| e.id != env_id);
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

    /// Collects candidate HTTP base URLs by which `source_env_id` can reach `target_env_id`.
    pub(crate) fn peer_link_urls_for_target(&self, target_env_id: &str) -> Vec<String> {
        let mut urls: Vec<String> = Vec::new();
        let mut push_unique = |raw: &str| {
            if let Some(norm) = normalize_origin(raw)
                && !urls.contains(&norm)
            {
                urls.push(norm);
            }
        };
        // 1. Reported direct endpoints (LAN + Tailnet) first
        if self.environment.environment_id == target_env_id {
            for ep in &self.direct_endpoints {
                push_unique(&ep.http_base_url);
            }
            if let ConnectionState::Connected { base_url, .. } = &self.connection {
                push_unique(base_url);
            }
        } else if let Some(other) = self.other_servers.get(target_env_id) {
            for ep in &other.live.direct_endpoints {
                push_unique(&ep.http_base_url);
            }
            if let ConnectionState::Connected { base_url, .. } = &other.live.connection {
                push_unique(base_url);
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
                    push_unique(u);
                }
            }
        }
        // 3. Cached T3 Connect relay endpoint
        if let Some(sess) = self.persisted.cached_connect_sessions.get(target_env_id) {
            push_unique(&sess.http_base_url);
        }
        if let Some(cloud) = self
            .cloud_environments
            .iter()
            .find(|c| c.environment_id == target_env_id)
        {
            push_unique(&cloud.endpoint.http_base_url);
        }
        urls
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
                    d.pending_link_id = Some(req_id);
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
                d.linking_reverse = false;
                d.pending_mint_id = Some(mint_id);
            } else {
                d.error = Some("Target environment must be online to link without a code. Switch to manual pairing code instead.".to_owned());
            }
        }
    }

    pub fn submit_link_several_dialog(&mut self) {
        let Some(dlg) = self.link_several_dialog.as_mut() else {
            return;
        };
        if dlg.busy {
            return;
        }
        let ids: Vec<String> = dlg.selected_env_ids.iter().cloned().collect();
        if ids.len() < 2 {
            dlg.errors = vec!["Select at least 2 connected environments.".to_owned()];
            return;
        }
        let mut queue = VecDeque::new();
        for src in &ids {
            for dst in &ids {
                if src != dst {
                    queue.push_back((src.clone(), dst.clone()));
                }
            }
        }
        dlg.total = queue.len();
        dlg.completed = 0;
        dlg.errors.clear();
        dlg.queue = queue;
        dlg.busy = true;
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
            .map(|d| d.access.as_wire().to_owned())
            .unwrap_or_else(|| PeerLinkAccess::AutoAcceptEdits.as_wire().to_owned());
        let mint_id = self.next_peer_link_request_id();
        let sent = self.send_to_env(
            &dst,
            ClientCommand::MintPeerLinkPairingCode {
                request_id: mint_id,
                access: access_wire,
            },
        );
        if let Some(d) = self.link_several_dialog.as_mut() {
            d.active_pair = Some((src.clone(), dst.clone()));
            if sent {
                d.active_mint_id = Some(mint_id);
            } else {
                d.errors.push(format!("{dst} is offline"));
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
        // 1. Check LinkEnvironmentDialog
        if let Some(dlg) = self.peer_link_dialog.clone()
            && dlg.pending_mint_id == Some(request_id)
        {
            match result {
                Ok(code) => {
                    let (src_id, dst_id) = if dlg.linking_reverse {
                        (dlg.target_env_id.clone().unwrap_or_default(), dlg.source_env_id.clone())
                    } else {
                        (dlg.source_env_id.clone(), dlg.target_env_id.clone().unwrap_or_default())
                    };
                    let mut urls = self.peer_link_urls_for_target(&dst_id);
                    let primary_url = if urls.is_empty() {
                        String::new()
                    } else {
                        urls.remove(0)
                    };
                    if primary_url.is_empty() {
                        if let Some(d) = self.peer_link_dialog.as_mut() {
                            d.pending_mint_id = None;
                            d.busy = false;
                            d.error = Some("No reachable URL known for target environment.".to_owned());
                        }
                        return;
                    }
                    let dst_label = self
                        .connected_environment_summaries()
                        .into_iter()
                        .find(|e| e.environment_id == dst_id)
                        .map(|e| e.label);
                    let link_req_id = self.next_peer_link_request_id();
                    let sent = self.send_to_env(
                        &src_id,
                        ClientCommand::LinkPeerEnvironment {
                            request_id: link_req_id,
                            url: primary_url,
                            alternate_urls: urls,
                            pairing_code: code,
                            access: dlg.access.as_wire().to_owned(),
                            expected_environment_id: Some(dst_id),
                            expected_label: dst_label,
                        },
                    );
                    if let Some(d) = self.peer_link_dialog.as_mut() {
                        d.pending_mint_id = None;
                        if sent {
                            d.pending_link_id = Some(link_req_id);
                        } else {
                            d.busy = false;
                            d.error = Some("Source environment disconnected.".to_owned());
                        }
                    }
                }
                Err(err) => {
                    if let Some(d) = self.peer_link_dialog.as_mut() {
                        d.pending_mint_id = None;
                        d.busy = false;
                        d.error = Some(format!("Could not mint pairing code on {from_env_id}: {err}"));
                    }
                }
            }
            return;
        }

        // 2. Check LinkSeveralDialog
        if let Some(dlg) = self.link_several_dialog.clone()
            && dlg.active_mint_id == Some(request_id)
            && let Some((src_id, dst_id)) = dlg.active_pair
        {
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
                            d.errors.push(format!("{src_id} → {dst_id}: no reachable URL"));
                        }
                        self.advance_link_several_queue();
                        return;
                    }
                    let dst_label = self
                        .connected_environment_summaries()
                        .into_iter()
                        .find(|e| e.environment_id == dst_id)
                        .map(|e| e.label);
                    let link_req_id = self.next_peer_link_request_id();
                    let sent = self.send_to_env(
                        &src_id,
                        ClientCommand::LinkPeerEnvironment {
                            request_id: link_req_id,
                            url: primary_url,
                            alternate_urls: urls,
                            pairing_code: code,
                            access: dlg.access.as_wire().to_owned(),
                            expected_environment_id: Some(dst_id),
                            expected_label: dst_label,
                        },
                    );
                    if let Some(d) = self.link_several_dialog.as_mut() {
                        d.active_mint_id = None;
                        if sent {
                            d.active_link_id = Some(link_req_id);
                        } else {
                            d.errors.push(format!("{src_id} disconnected"));
                            self.advance_link_several_queue();
                        }
                    }
                }
                Err(err) => {
                    if let Some(d) = self.link_several_dialog.as_mut() {
                        d.active_mint_id = None;
                        d.errors.push(format!("{src_id} → {dst_id}: {err}"));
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

        if let Some(dlg) = self.peer_link_dialog.clone()
            && dlg.pending_link_id == Some(request_id)
        {
            match result {
                Ok(summary) => {
                    if !dlg.manual_mode
                        && dlg.also_link_back
                        && !dlg.linking_reverse
                        && dlg.target_env_id.is_some()
                    {
                        let mint_id = self.next_peer_link_request_id();
                        if self.send_to_env(
                            &dlg.source_env_id,
                            ClientCommand::MintPeerLinkPairingCode {
                                request_id: mint_id,
                                access: dlg.access.as_wire().to_owned(),
                            },
                        ) {
                            if let Some(d) = self.peer_link_dialog.as_mut() {
                                d.linking_reverse = true;
                                d.pending_link_id = None;
                                d.pending_mint_id = Some(mint_id);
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
                        d.pending_link_id = None;
                        d.busy = false;
                        d.error = Some(err);
                    }
                }
            }
            return;
        }

        if let Some(dlg) = self.link_several_dialog.clone()
            && dlg.active_link_id == Some(request_id)
        {
            if let Some(d) = self.link_several_dialog.as_mut() {
                d.active_link_id = None;
                match result {
                    Ok(_) => d.completed += 1,
                    Err(err) => {
                        let pair = d
                            .active_pair
                            .as_ref()
                            .map(|(a, b)| format!("{a} → {b}"))
                            .unwrap_or_default();
                        d.errors.push(format!("{pair}: {err}"));
                    }
                }
            }
            self.advance_link_several_queue();
        }
    }

    pub(super) fn handle_peer_link_removed(
        &mut self,
        from_env_id: &str,
        environment_id: String,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                if self.environment.environment_id == from_env_id {
                    self.peer_links.retain(|l| l.environment_id != environment_id);
                } else if let Some(other) = self.other_servers.get_mut_pub(from_env_id) {
                    other.live.peer_links.retain(|l| l.environment_id != environment_id);
                }
                self.send_to_env(from_env_id, ClientCommand::LoadPeerLinks);
                self.set_notice_banner("Environment link removed.");
            }
            Err(err) => {
                self.set_error_banner(format!("Could not remove environment link: {err}"));
            }
        }
    }
}

#![forbid(unsafe_code)]

mod active_workspace;
mod add_project;
mod attention;
mod automations;
mod base_picker;
mod browser;
mod commit;
mod composer_menu;
mod composer_state;
mod confirm_delete;
mod confirm_rollback;
mod connect;
mod customize;
mod diff_scopes;
mod draft_keeping;
mod env_catalog;
mod environments;
mod events;
mod file_edit;
mod file_tree;
pub mod github_setup;
pub mod host_pressure;
mod idle_cache;
mod issue_detail;
mod item_details;
mod line_notes;
mod master_actions;
pub mod master_feed;
mod master_thread;
mod message_drafts;
mod open_file;
mod other_servers;
mod panel_access;
mod palette;
mod panels;
mod pr_follow;
mod pr_multi_env;
mod pr_projects;
mod pr_review;
mod quit_hold;
mod read_state;
mod recaps;
mod rename;
mod requests;
mod run_stop;
mod server_settings;
mod sidebar_index;
mod sidebar_order;
mod sidebar_state;
mod snooze;
mod thread_changes;
mod terminals;
mod thread_alerts;
mod threads;
mod toasts;
mod types;
pub mod usage_bar;
mod work_news;
mod workspace_snapshots;
#[cfg(test)]
mod tests;

pub use active_workspace::{ActiveWorkspace, DiffLoad, GitDraft, VcsAction};
pub use add_project::{
    ADD_PROJECT_INPUT_KEY, AddProjectSourceAction, AddProjectState, AddProjectStep,
    can_navigate_up, ensure_browse_directory_path, get_browse_directory_path,
    new_project_folder_name, new_project_path_preview, new_project_repository_name,
    source_control_provider_label,
};
pub use attention::{AttentionItem, AttentionKind};
pub use automations::{
    HubTestPreset, HubTester,
    TaskForm, TaskRepeat, TaskWorkspace, WorkflowDefinitionsState, WorkflowReply,
    workflow_reason_key,
};
pub use base_picker::{BasePicker, BasePr};
pub use browser::{BROWSER_ADDRESS, BROWSER_PAGE, Browser, OpenPage, PageStage, page_fit};
pub use commit::{COMMIT_MESSAGE_FIELD, GitAction};
pub use confirm_delete::DeleteTarget;
pub use confirm_rollback::{PendingRollback, RollbackTarget};
pub use file_edit::{FileEdit, UnsavedFile};
pub use file_tree::{FileTreeNode, FolderNote, WorkspaceTree};
pub use host_pressure::{HeavyAgentRow, HostResourcesState, StrainedHost};
pub use idle_cache::{SeenThreadRun, threads_that_went_idle};
pub use diff_scopes::DiffCommits;
pub use env_catalog::{route_address_display, route_label};
pub use environments::{
    ConnectedEnvSummary, EnvMapState, LinkEnvironmentDialogState, LinkSeveralDialogState,
    MapSelection,
};
pub use item_details::{DetailStatus, ItemDetails};
pub use line_notes::{DIFF_NOTE_FIELD, DiffNote};
pub use master_feed::{
    CUSTOM_EVENT_ROW_ENV, HubFrom, HubUnreadTarget, HqCustomEventRow, HqDecideReason, HqLiveItem,
    HqPrFact, HqPrPickerState, HqPrState, HqProjection, HqReceiptItem, HqRowLevel, HqThreadRow,
    HqTurnSpan, MasterComposerMode, MasterFeedEntry, MasterFeedKind, MasterFeedState,
    MasterLaunchDraft, MasterSheetKind, MasterSheetLayer, MasterStreamRef, NeedsYouSlot,
};
#[cfg(test)]
pub use master_feed::{HUB_DOCK_MIN_SHEET_W, HUB_DOCK_MIN_W, HubEventOrigin, PrFlipKind};
pub use master_thread::{
    HUB_SCROLL_KEY, HubRecipient, MASTER_ATTACHMENT_TARGET, MASTER_CHATBOX_MAX_H,
    MASTER_CHATBOX_MAX_W, MASTER_CHATBOX_MIN_H, MASTER_CHATBOX_MIN_W, MASTER_COMMAND_LIST_KEY,
    MASTER_INPUT_KEY, MASTER_MENTION_LIST_KEY, MASTER_MODEL_TARGET,
    MASTER_NEW_WORK_ATTACHMENT_TARGET, MASTER_NEW_WORK_COMMAND_LIST_KEY, MASTER_NEW_WORK_INPUT_KEY,
    MASTER_NEW_WORK_MODEL_TARGET, MASTER_SCROLL_KEY, MasterMentionCandidate, MasterThreadState,
    in_popout_window,
};
#[cfg(test)]
pub use master_thread::{MASTER_CHATBOX_DEFAULT_H, MASTER_CHATBOX_DEFAULT_W};
pub use issue_detail::{IssueView, issue_identity};
pub use message_drafts::ComposerContent;
pub use open_file::{FileNameSearch, name_and_line};
pub use other_servers::{OtherServer, OtherServers, Reach, ThreadElsewhere};
pub use palette::{handle_key, master_new_work_shortcut, step_out_of_master_new_work};
pub use panels::TERMINAL_DRAWER_H;
pub(crate) use pr_multi_env::EnvLinkedThread;
pub use pr_multi_env::{EnvIssue, EnvPr};
pub use pr_review::{
    LINE_COMMENT_FIELD, LineComment, PrReviews, REVIEW_SUMMARY_FIELD, ReviewPlan,
};
pub use panel_access::{Ask, Asked, PanelAccess, PrReady, Reply, SHORTCUT_ORIGIN, Standing};
pub use quit_hold::{QuitHold, QuitKey, QuitKeyInput, QuitKeyTracker, QuitProgress};
pub use recaps::{
    Activity as RecapActivity, PrStatusCounts, RecapKind, RecapReport, RecapUsage, Recaps,
    ShareImage, SharePreview, UsageActivity, WorkStats,
};

/// Synthetic target IDs and element key for the PR detail view's standard composer.
pub const PR_COMPOSER_MODEL_TARGET: &str = "__pr_composer__";
pub const PR_COMPOSER_ATTACHMENT_TARGET: &str = "__pr_composer__";
pub const PR_COMPOSER_INPUT_KEY: &str = "pr-thread-input";

/// Window frame options for the main window: full-size content with explicit `.window_drag()`
/// regions so AppKit's native titlebar band never competes with `performWindowDragWithEvent:`.
pub const MAIN_WINDOW_CHROME: rune::Chrome = rune::Chrome {
    full_size_content: true,
    traffic_lights: Some((16.0, 17.0)),
    drag_regions: true,
};

/// Window frame options for popped-out thread windows (`drag_regions: true` so the 42pt header's
/// `.window_drag()` owns dragging cleanly without AppKit titlebar conflicts).
pub const POPOUT_WINDOW_CHROME: rune::Chrome = rune::Chrome {
    full_size_content: true,
    traffic_lights: Some((16.0, 15.0)),
    drag_regions: true,
};
pub use rename::{group_rename_key, thread_rename_key};
pub use requests::{QuestionDraft, RuntimeRequests};
pub use sidebar_index::{SidebarFolders, SidebarIndex};
pub use sidebar_state::{
    MAX_THREAD_GROUP_NAME_CHARS, NEW_GROUP_INPUT_KEY, NewGroupDialog, NewGroupResolution,
    latest_settled_first, latest_working_first, next_to_wake_first,
};
pub use snooze::{
    CustomSnooze, SNOOZE_INPUT_KEY, SnoozeError, SnoozeTarget, describe_wake, parse_snooze_spec,
};
pub use terminals::{TerminalTab, TerminalTabState, Terminals};
pub use thread_alerts::ThreadAlerts;
pub use toasts::{
    NotificationHistoryItem, ToastAction, ToastItem, ToastStackState, ToastTone,
};
pub use types::*;
pub use workspace_snapshots::{FetchedWorkspaceSnapshot, WorkspaceSnapshotRefreshState};

use self::types::parse_cli_args;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{Image, ImageCache, TextEdit, Waker};
use rune_kit::diff::DiffState;
#[cfg(any(test, debug_assertions))]
use rune_kit::diff::parse as parse_diff;
use rune_kit::shell::PaneState;
use rune_kit::CopyButtonState;

use customize::Words;
use crate::custom::spec::{RIGHT_PANEL_W, SIDEBAR_W};
use crate::custom::{Custom, store::Store};
use crate::client::{AuthMode, ClientCommand, ServerBridge};
#[cfg(any(test, debug_assertions))]
use crate::demo::build_demo_workspace;
use crate::local_server::DiscoveredLocalServer;
use crate::protocol::{
    AuthAccessSnapshot, AuthPairingCredentialResult, AuthSessionState, CachedThreadPage,
    DefaultModels, DiffScope, EnvironmentDescriptor, HostFreezeNotice, HostPressure, IssueDetail,
    IssueEntry,
    LineNote, ModelSelection, PeerLinkSummary, ProjectContentMatch, ProjectEntry, ProjectShell,
    ProviderOptionDescriptor, PullRequestEntry, PullRequestPreview, ResolvedThreadPr,
    ScheduledTaskSummary, ScriptSettings, ServerProvider, ThreadSearchMatch,
    ThreadShell, TimelineItem, UsageSummary, VcsRef, VcsStatus, WorkflowRunsSnapshot,
    epoch_secs_now, pick_initial_thread,
};
use crate::storage::{
    MAX_CACHED_THREAD_PAGES, PersistedState, WarmWorkspaceCache, ensure_dpop_key,
    load_cached_thread_pages, load_state, load_warm_cache, save_state, save_warm_cache_async,
};
use crate::t3_connect::{
    ClerkAuthStep, DpopKeyPair, PersistedCloudAccount, RelayEnvironmentRecord,
};
use crate::terminal_vt::GhosttyTerminal;
use crate::webview::InlineHtmlView;

pub(crate) fn default_image_limits() -> rune::ImageLimits {
    rune::ImageLimits::new()
        .with_gpu_only(true)
        .with_stream_animations_over(4 * 1024 * 1024)
}

/// Which UI surface armed the 150ms hover-intent thread prefetch timer, so unmounted elements or
/// tab switches cancel pending timers safely without leaking stale prefetches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThreadHoverPrefetchSource {
    #[default]
    Sidebar,
    MasterRow,
    MasterFocus,
    MasterControl,
}

/// Defines `AppState` alongside `AppState::empty(...)` so `Default` fields don't need to be
/// repeated in `AppState::new`, while non-zero defaults live right beside their field declarations.
macro_rules! define_app_state {
    (
        pub struct AppState ( $($param:ident : $param_ty:ty),* $(,)? ) {
            $(
                $(#[doc = $doc:literal])*
                $vis:vis $field:ident : $ty:ty $(= $init:expr)? ,
            )*
        }
        cfg {
            $(
                #[cfg($($cfg:tt)*)]
                $cfg_vis:vis $cfg_field:ident : $cfg_ty:ty $(= $cfg_init:expr)? ,
            )*
        }
    ) => {
        pub struct AppState {
            $(
                $(#[doc = $doc])*
                $vis $field: $ty,
            )*
            $(
                #[cfg($($cfg)*)]
                $cfg_vis $cfg_field: $cfg_ty,
            )*
        }

        impl AppState {
            fn empty($($param: $param_ty),*) -> Self {
                Self {
                    $(
                        $field: define_app_state!(@val $($init)?),
                    )*
                    $(
                        #[cfg($($cfg)*)]
                        $cfg_field: define_app_state!(@val $($cfg_init)?),
                    )*
                }
            }
        }
    };
    (@val) => { ::core::default::Default::default() };
    (@val $init:expr) => { $init };
}

#[derive(Clone, Debug)]
pub(crate) struct WorkingThreadEntry {
    pub idx: usize,
    pub is_busy: bool,
    pub has_bg_tasks: bool,
    pub start_secs: Option<i64>,
}

#[derive(Clone, Debug)]
pub(crate) struct OtherWorkingEntry {
    pub id: String,
    pub start_secs: Option<i64>,
}

#[derive(Default)]
pub(crate) struct WorkingTimerCache {
    pub key: (u64, u64, u64),
    pub main: Vec<WorkingThreadEntry>,
    pub archived: Vec<WorkingThreadEntry>,
    pub other: Vec<OtherWorkingEntry>,
}

/// Revision-keyed O(1) lookup caches for threads, projects, child asks, and rail badge counts.
#[derive(Default)]
pub(crate) struct EntityIndexCache {
    pub threads_rev: u64,
    pub archived_rev: u64,
    pub projects_rev: u64,
    pub thread_idx: HashMap<String, usize>,
    pub archived_idx: HashMap<String, usize>,
    pub project_idx: HashMap<String, usize>,
    pub selected_cache: Option<(String, Option<(bool, usize)>)>,
    pub child_asks_rev: u64,
    pub child_asks: HashMap<String, usize>,
    pub waiting_on_user_count: usize,
    pub prs_cache_key: Option<(u64, u64)>,
    pub prs_waiting_count: usize,
    pub pr_idx_rev: u64,
    pub pr_by_num: HashMap<u64, Vec<usize>>,
    pub side_chats_rev: u64,
    pub side_chats_by_parent: HashMap<String, Vec<usize>>,
}

define_app_state! {
pub struct AppState(terminal_vt: GhosttyTerminal, custom: Custom) {
    pub bridge: Option<ServerBridge>,
    /// Dedicated host-services bridge (local server discovery, managed local server, SSH host
    /// discovery, Clerk T3 Connect account auth/refresh) that stays alive across environment swaps.
    pub system_bridge: Option<ServerBridge>,
    /// Separate bridge used for additive ("+ Add environment") connects so failures or cancels
    /// never tear down or disturb the currently focused environment or pooled machines.
    pub(crate) pending_additive_bridge: Option<ServerBridge>,
    pub(crate) pending_additive_status: Option<String>,
    pub(crate) pending_additive_request: Option<ConnectRequest>,
    pub(crate) pending_additive_ssh_tunnel: Option<crate::ssh::ActiveSshTunnelInfo>,
    pub(super) last_connected_env_id: Option<String>,
    pub persisted: PersistedState,
    pub connection: ConnectionState,
    /// True when the active session was established via the T3 Connect cloud relay.
    pub connected_via_t3_connect: bool,
    /// Currently active transport route id (from `CatalogEnvironment.routes`) for the focused env.
    pub active_route_id: Option<String>,
    /// Route ids that refused credentials/identity on the focused env.
    pub refused_route_ids: Vec<String>,
    /// Direct LAN / Tailscale endpoints reported by the focused host's `ServerConfig`.
    pub direct_endpoints: Vec<crate::protocol::ServerDirectEndpoint>,
    pub(super) last_connected_server_key: Option<String>,
    pub local_server_running: bool,
    pub local_server_url: Option<String>,
    pub discovered_local_servers: Vec<DiscoveredLocalServer>,
    pub suppress_auto_connect: bool,
    pub environment: EnvironmentDescriptor = EnvironmentDescriptor::disconnected(),
    pub auth_session: AuthSessionState,
    pub auth_access: AuthAccessSnapshot,
    pub peer_links: Vec<PeerLinkSummary>,
    pub peer_links_loading: bool,
    pub peer_links_error: Option<String>,
    /// Active guest shares reported by `guestShare.list` for Settings -> Access.
    pub guest_shares: Vec<crate::protocol::GuestShareListEntry>,
    pub guest_shares_loading: bool,
    pub guest_shares_error: Option<String>,
    pub env_map: EnvMapState,
    pub peer_link_dialog: Option<LinkEnvironmentDialogState>,
    pub link_several_dialog: Option<LinkSeveralDialogState>,
    pub(crate) next_peer_link_req_id: u64 = 1,
    /// When true, Connect modal adds a new environment alongside currently connected environments.
    pub connect_additive_mode: bool,
    pub draft_hero_env_menu_open: bool,
    pub providers: crate::tracked::TrackedVec<ServerProvider>,
    pub default_models: DefaultModels,
    /// Server `settings.fastWorktreeCheckout` flag (gates `vcs.createWorktree` `ahead: true`).
    pub fast_worktree_checkout: bool,
    pub server_settings: crate::protocol::ServerRuntimeSettings,
    pub confirmed_server_settings: Option<crate::protocol::ServerRuntimeSettings>,
    pub updating_providers: HashSet<String>,
    pub provider_auth_states: HashMap<String, crate::protocol::ProviderAuthState>,
    pub provider_auth_busy: HashSet<String>,
    pub opened_provider_auth_flows: HashSet<String>,
    pub latest_server_release: Option<crate::protocol::ServerNpmRelease>,
    pub server_release_checking: bool,
    pub server_updating: bool,
    pub storage_cleanup_running: bool,
    pub last_storage_cleanup: Option<crate::protocol::StorageCleanupReport>,
    pub db_storage: Option<crate::protocol::DatabaseStorageStatus>,
    pub db_storage_loading: bool,
    pub confirming_db_reclaim: bool,
    pub db_reclaiming: bool,
    pub thread_agent_tools: HashMap<String, crate::protocol::AgentToolsList>,
    pub thread_agent_tools_loading: HashSet<String>,
    pub thread_agent_tools_reload_pending: HashSet<String>,
    pub thread_tool_overrides_saving: HashSet<String>,
    pub model_capability_profiles: crate::tracked::TrackedMap<String, Vec<ProviderOptionDescriptor>>,
    pub projects: crate::tracked::TrackedVec<ProjectShell>,
    pub threads: crate::tracked::TrackedVec<ThreadShell>,
    pub archived_threads: crate::tracked::TrackedVec<ThreadShell>,
    pub timelines: crate::tracked::TrackedMap<String, crate::tracked::TrackedVec<TimelineItem>>,
    pub timeline_lru: std::collections::VecDeque<String>,
    pub timeline_run_ids: HashMap<String, HashMap<String, String>>,
    /// Live `projection.subagents` records per parent thread (reconciles inline subagent rows & side pane headers).
    pub thread_subagents: HashMap<String, Vec<crate::protocol::ProjectedSubagent>>,
    /// Thread IDs (main or side chat) whose timeline fetch is currently in flight.
    pub loading_threads: HashSet<String>,
    pub thread_diffs: HashMap<String, String>,
    pub thread_diff_order: std::collections::VecDeque<String>,
    /// Checkpoint patches only belong to the thread displayed in the diff panel.
    diff_thread: Option<String>,
    /// True when diff inputs changed while the Diff panel and workspace card were hidden and
    /// `diff_state` still needs rebuilding.
    pub(crate) diff_dirty: bool,
    pub(crate) diff_dirty_counts: RefCell<Option<(usize, usize)>>,
    pub diff_scope: DiffScope,
    pub diff_commits: DiffCommits,
    pub files_find: panels::InlineFind<usize>,
    pub diff_find: panels::InlineFind<rune_kit::diff::DiffLine>,
    /// The patches read for `diff_scope`, of `diff_thread` only.
    pub scoped_diffs: HashMap<DiffScope, String>,
    pub scoped_diff_order: std::collections::VecDeque<DiffScope>,
    pub diff_state: DiffState,
    pub wide_diff_mode: Option<rune_kit::diff::DiffMode>,
    pub selected_thread: Option<String>,
    pub nav_history: Vec<NavEntry>,
    pub nav_index: usize,
    pub nav_suppress_record: bool,
    pub collapsed_projects: HashSet<String>,

    // Lab Sidebar state (Nightly defaults: flat chronological inbox + Working/Snoozed/Settled shelves)
    pub boring_sidebar_enabled: bool,
    pub working_shelf_enabled: bool,
    pub working_shelf_open: bool,
    pub expanded_side_chat_parents: HashSet<String>,
    pub collapsed_side_chat_parents: HashSet<String>,
    pub scoped_project_id: Option<String>,
    pub project_scope_menu_open: bool,
    pub collapsed_groups: HashSet<String>,
    /// Deferred single-click group collapse `(collapse_id, due_clock_secs)`, cancelled when a
    /// second click completes a double-click to rename.
    pub(crate) pending_group_toggle: Option<(String, f64)>,
    pub snoozed_shelf_open: bool,
    pub settled_shelf_open: bool,
    pub settled_visible_limit: usize = 25,
    pub older_settled: Option<crate::protocol::OlderSettledSummary>,
    pub older_settled_loading: bool,
    pub older_settled_exhausted: bool,
    pub older_settled_error: Option<String>,
    /// Explicit paging frontier `(before_settled_at, before_thread_id)` advancing only from paged
    /// responses so ancient pinned/snoozed threads in the shell snapshot cannot poison paging.
    pub older_settled_cursor: Option<(String, Option<String>)>,
    /// Project scope (`scoped_project_id`) that `older_settled_cursor` & `older_settled_exhausted` apply to.
    pub older_settled_cursor_scope: Option<String>,
    pub archived_shelf_open: bool,

    pub active_tab: WorkspaceTab,
    pub settings_tab: SettingsTab,
    pub thread_filter: ThreadFilter,
    pub active_modal: ActiveModal,
    pub model_picker_open: bool,
    pub model_picker_search: TextEdit,
    pub model_picker_cursor: Option<usize>,
    pub model_picker_provider: String,
    pub model_picker_show_legacy: bool,

    /// Sidebar pane for Thread pages (`Chat` / `Diff` / `Files`), open by default.
    pub sidebar: PaneState = PaneState::new(SIDEBAR_W[1]).range(SIDEBAR_W[0], SIDEBAR_W[2]),
    /// Sidebar pane for Hub Feed (`WorkspaceTab::Master`), collapsed on fresh launch.
    pub hub_sidebar: PaneState = PaneState::new(SIDEBAR_W[1])
        .range(SIDEBAR_W[0], SIDEBAR_W[2])
        .collapsed(),
    pub inspector: PaneState = PaneState::new(RIGHT_PANEL_W[1])
        .range(RIGHT_PANEL_W[0], RIGHT_PANEL_W[2])
        .collapsed(),
    pub terminal_open: bool,
    pub theme_override: Option<bool>,
    /// Set by the view: whether the system is in dark mode. Dark until the first frame.
    pub system_dark: Cell<bool> = Cell::new(true),

    // Sidebar / Composer inputs
    pub search: TextEdit,
    pub composer: TextEdit = crate::composer_md::new_edit(""),
    /// What the composers of threads that are not open hold.
    pub composer_drafts: message_drafts::ComposerDrafts,
    pub composer_citations: Vec<crate::protocol::AssistantCitation>,
    pub composer_citation_drafts: HashMap<String, Vec<crate::protocol::AssistantCitation>>,
    pub renaming_thread: Option<String>,
    pub rename_input: TextEdit,
    /// Set by the view: the right panel lies over the page instead of beside it.
    pub right_panel_floats: Cell<bool>,
    /// Where the right panel was when the terminal or the page in it got the keyboard.
    panel_place: panels::PanelPlace,
    /// Set by the view once the field a rename is typed in has been built.
    pub rename_field_shown: Cell<bool>,
    /// How many polls a new rename has waited for that field, or 0 once it has the keyboard.
    pub rename_field_polls: u8,

    // Connect modal inputs & security prompts
    pub connect_tab: ConnectModalTab,
    pub server_url: TextEdit,
    pub credential: TextEdit,
    /// The origin `credential` is for. With another one in `server_url`, it is cleared instead of
    /// sent there. `None` while it was typed before any address.
    pub(super) credential_origin: Option<String>,
    /// r3 filled in `credential`, from a link or the command line. It goes when it doesn't work.
    pub(super) credential_filled_in: bool,
    pub credential_visible: bool,
    pub auth_mode: AuthMode = AuthMode::BearerToken,
    /// The token or code typed for an SSH server. A direct server's never goes to one of these.
    pub ssh_credential: TextEdit,
    pub ssh_auth_mode: AuthMode = AuthMode::BearerToken,
    /// Why the last connection failed, shown in the Connect dialog.
    pub connect_error: Option<String>,
    /// The connection being made, or that was made last and has not been answered.
    pub connect_request: Option<ConnectRequest>,
    pending_disconnect_confirm: Option<connect::LeaveServer>,
    /// Cancelled connections the worker has yet to get past, whose events no longer count.
    pub cancelled_connects: u32,
    /// The user stopped a connection, so nothing starts another one for them.
    pub auto_connect_paused: bool,
    pub pending_identity_mismatch: Option<IdentityMismatchPrompt>,

    // T3 Connect cloud sign-in, DPoP identity & relay machines
    pub dpop_key: Option<Arc<DpopKeyPair>>,
    pub cloud_auth_step: ClerkAuthStep = ClerkAuthStep::Idle,
    pub cloud_busy: bool,
    pub cloud_email: TextEdit,
    pub cloud_code_input: TextEdit,
    pub cloud_password_input: TextEdit,
    pub cloud_use_password: bool,
    pub cloud_environments: Vec<RelayEnvironmentRecord>,
    pub cloud_environments_error: Option<String>,
    pub host_cloud_link_state: Option<crate::t3_connect::HostCloudLinkState>,
    pub host_cloud_link_busy: bool,
    pub pending_connect_approval: Option<ConnectApprovalPrompt>,
    pub approval_cmd_copy: CopyButtonState,
    pub approval_code_copy: CopyButtonState,

    // SSH environment discovery, tunnel & port forwarding
    pub discovered_ssh_hosts: Vec<crate::ssh::DiscoveredSshHost>,
    pub ssh_host_input: TextEdit,
    pub ssh_port_input: TextEdit,
    pub ssh_remote_port_input: TextEdit = TextEdit::new(crate::ssh::DEFAULT_REMOTE_T3_PORT.to_string()),
    pub ssh_forward_port_input: TextEdit,
    pub ssh_password_input: TextEdit,
    pub pending_ssh_password_prompt: Option<SshPasswordPromptState>,
    pub active_ssh_tunnel: Option<crate::ssh::ActiveSshTunnelInfo>,

    // Access & Sharing controls
    pub pairing_label_input: TextEdit,
    pub pairing_read_only: bool,
    pub last_created_pairing: Option<AuthPairingCredentialResult>,
    /// Active guest share URLs created in this session, keyed by thread id.
    pub guest_share_urls: HashMap<String, String>,
    /// Threads whose guest share revocation is currently in flight.
    pub revoking_guest_shares: HashSet<String>,
    pub runtime_requests: RuntimeRequests,
    pub secret_inputs: HashMap<String, TextEdit>,
    /// Per-field inputs for multi-field `secret_request` cards, keyed by `(request_id, field.name)`.
    pub secret_field_inputs: HashMap<(String, String), TextEdit>,
    /// Stable empty fallback `TextEdit` for unopened secret inputs so clicking & pasting on frame 0
    /// preserves a consistent Rune `ModelIdentity`.
    pub secret_fallback_edit: Box<TextEdit>,
    /// Masked secret fields currently toggled visible via the eye icon, keyed by
    /// `(request_id, field_name)` (empty `field_name` for single-value requests).
    pub secret_revealed_fields: HashSet<(String, String)>,

    // New Thread modal (Electron project picker)
    pub new_thread_project_idx: usize,
    pub new_thread_title: TextEdit,
    pub new_thread_prompt: TextEdit,
    pub new_thread_search: TextEdit,
    pub new_thread_selected_idx: usize,
    pub new_thread_from_palette: bool,
    pub new_thread_worktree: bool,
    pub new_thread_runtime_mode: String,

    // Add Project modal state
    pub add_project: AddProjectState,

    // Command Palette
    pub palette_query: TextEdit,
    pub palette_scope: PaletteScope,
    pub palette_selected_idx: usize,

    // Workspace Files, Editor & Search
    /// The workspace's whole file index, for the composer's `@` menu.
    pub file_entries: Vec<ProjectEntry>,
    /// The folder whose files `file_entries` lists.
    pub file_entries_cwd: Option<String>,
    file_names: FileNameSearch,
    /// The folder whose index is on its way.
    pub file_index_requested: Option<String>,
    pub file_tree: WorkspaceTree,
    /// Whether the user asked for the tree beside an open file, or for it to go. `None` leaves
    /// it to the width of the panel.
    pub files_tree_open: Option<bool>,
    pub selected_file: Option<String>,
    pub selected_file_cwd: Option<String>,
    /// Cache key inside `attachment_previews` / `attachment_raw_bytes` when `selected_file` is a
    /// raster image loaded through `assets.createUrl` rather than UTF-8 `projects.readFile`.
    pub selected_file_image_key: Option<String>,
    pub selected_file_contents: Rc<str>,
    pub selected_file_loading: bool,
    pub selected_file_error: Option<String>,
    /// The open file as the viewer shows it (no empty line after a final newline), its content
    /// hash, and its precomputed byte line-start offsets, made once per file text; see
    /// [`AppState::file_view_text_cached`].
    file_view_text: std::cell::RefCell<(Rc<str>, Rc<str>, u64, Rc<[usize]>)>,
    pub selected_file_truncated: bool,
    pub selected_file_read_only: bool,
    /// Optional 0-based inclusive `(start_line, end_line)` highlight set when opening a file link
    /// or search match with line numbers.
    pub selected_file_highlight_lines: Option<(usize, usize)>,
    /// Deferred scroll target `(expected_path, 0-based line)` applied once the file finishes loading.
    pub pending_file_scroll_line: Option<(String, usize)>,
    /// Measured monospace line height (`k.ty.mono.line_px()`) from the Files viewer for exact line scroll.
    pub file_view_line_px: Cell<f32> = Cell::new(19.0),
    /// Whether lines wrap in the Files viewer and inline file editor (matches T3 Code default).
    pub files_word_wrap: bool = true,
    pub file_editing: bool,
    pub file_editor: TextEdit,
    pub file_dirty: bool,
    pub file_edit: FileEdit,
    /// Edits of files that are not open, by `(cwd, relative path)`.
    pub unsaved_files: HashMap<(String, String), UnsavedFile>,
    /// The file last open in each workspace left, by its folder.
    pub last_open_files: HashMap<String, String>,
    pub file_search_query: TextEdit,
    pub file_search_matches: Vec<ProjectContentMatch>,
    /// What `file_search_matches` answers, so a search that finds nothing can say so.
    pub file_search_done: Option<String>,

    // Pull Requests & Issues
    pub pr_issues_subtab: usize,
    pub pr_filter_state: String = "all".to_owned(),
    pub pr_filter_env_id: Option<String>,
    pub pr_filter_project_ids: HashSet<String>,
    pub pr_filter_author: PrAuthorFilter,
    pub pr_filter_status: PrStatusFilter,
    pub pr_sort_order: crate::storage::PrSortOrder,
    pub pr_sort_menu_open: bool,
    pub pr_project_menu_open: bool,
    pub pr_search_query: TextEdit,
    pub pr_confirm_merge: Option<PrConfirmMerge>,
    /// The pull request open on the Pull Requests page. `active_pr_view` is shared with the right
    /// panel and Hub PR sheet, so this is what brings the page back to it.
    pub pr_page_key: Option<String>,
    /// The pull request whose merge methods menu is open.
    pr_merge_menu: Option<String>,
    /// Whether a page with room for one of them shows the pull request, not the list.
    pub pr_page_detail_open: bool,
    /// Whether the page has no room for its list beside a pull request, as it was last drawn.
    pub pr_page_single_pane: Cell<bool>,
    pub pr_done_open: bool,
    pr_page_load_wait: Option<f64>,
    pr_page_load_at: Option<f64>,
    pub(crate) pr_hover_prefetch_pending: Option<(Option<String>, String)>,
    pub(crate) pr_hover_prefetch_at: Option<f64>,
    pub pr_page_invalidating: bool,
    pub pr_detail_invalidating: bool,
    pub pr_page_detail_refresh_key: Option<String>,
    refresh_spins: HashMap<RefreshTarget, RefreshSpinEntry>,
    /// The pull request being merged on the page and the one to open once it has.
    pr_after_merge: Option<(String, String)>,
    /// The pull request and review thread that `pr_reply` answers.
    pr_reply_target: Option<(String, String)>,
    pub pr_reply: TextEdit,
    /// Top-level comment draft for the active pull request (`pullRequests.comment`).
    pub pr_comment: TextEdit,
    /// Replies that were closed before they were sent.
    pr_reply_drafts: HashMap<(String, String), TextEdit>,
    /// Reviews that aren't sent yet.
    pub pr_reviews: pr_review::PrReviews,
    /// The pull request that the open question is about closing.
    pr_confirm_close: Option<String>,
    pub pr_viewers: HashMap<String, String>,
    pub pull_requests: crate::tracked::TrackedVec<PullRequestEntry>,
    /// The lookup tables of each server, with a fingerprint of what they were made from.
    pr_project_indexes: std::cell::RefCell<HashMap<String, (u64, pr_projects::PrProjectIndex)>>,
    pr_project_index_pinned: Cell<bool>,
    pub issues: crate::tracked::TrackedVec<IssueEntry>,
    /// The issue open on the page.
    pub issue_view: Option<IssueView>,
    pub issue_comment: TextEdit,
    pub issue_action_busy: Option<String>,
    pub issue_linked_threads: HashMap<String, Vec<crate::protocol::IssueLinkedThread>>,
    pub issue_linked_threads_loading: HashSet<String>,
    /// What loaded of the issues opened so far, by `issue_key`.
    pub issue_details: HashMap<String, IssueDetail>,
    pub issue_detail_order: std::collections::VecDeque<String>,
    /// Monotonic counter tagging each `issues.detail` RPC so late replies can't overwrite newer ones.
    pub issue_detail_generation: u64,
    pub issue_detail_latest_gen: HashMap<String, u64>,

    // Automations (Workflows & Scheduled Tasks)
    pub workflows: WorkflowRunsSnapshot,
    pub workflows_feed: FeedState,
    /// Answers to workflow questions being written or sent, by run and question.
    pub workflow_replies: HashMap<(String, String), WorkflowReply>,
    /// Workflow definition files editor state (`workflows.getDefinition` / save / delete).
    pub workflow_defs: WorkflowDefinitionsState,
    /// Whether Hub may show the one-line "Set up with agent" GitHub banner (real live windows only,
    /// never demo scenes or headless snapshots).
    pub may_offer_github_setup: bool,
    /// The menu under the server's name in the top bar.
    pub nav_server_menu_open: bool,
    /// The `r3 hub` tester on the Automations page.
    pub hub_tester: HubTester,
    pub scheduled_tasks: Vec<ScheduledTaskSummary>,
    pub scheduled_tasks_feed: FeedState,
    /// Whether `SubscribeScheduledTasks` has already been requested for the current connection.
    pub(super) scheduled_tasks_subscribed: bool,
    /// The time zone the server reads a task's time of day in.
    pub scheduled_tasks_zone: Option<String>,
    /// Tasks the server was asked to run right now, until it answers.
    pub starting_tasks: HashSet<String>,
    /// Tasks whose webhook token rotation is in flight.
    pub rotating_webhook_tasks: HashSet<String>,
    /// Task id whose webhook deliveries panel is currently expanded.
    pub webhook_deliveries_task: Option<String>,
    pub webhook_deliveries: Vec<crate::protocol::ScheduledTaskWebhookDeliverySummary>,
    pub webhook_deliveries_loading: bool,
    pub webhook_deliveries_error: Option<String>,
    pub selected_webhook_delivery_id: Option<String>,
    pub selected_webhook_delivery: Option<crate::protocol::ScheduledTaskWebhookDelivery>,
    pub selected_webhook_delivery_loading: bool,
    /// Whether the form for a task shows on the Automations page.
    pub new_task_form_open: bool,
    /// Task id requested via an inline automation bubble's "Open automation" link while waiting
    /// for `scheduled_tasks` to finish loading.
    pub(super) pending_open_scheduled_task: Option<String>,
    pub new_task: TaskForm,
    /// Other forms that were left with something in them, by their task. A new one has no task.
    task_drafts: HashMap<Option<String>, TaskForm>,

    // Usage
    pub recaps: Recaps,
    pub recent_activity: crate::storage::RecentActivity,
    pub usage_summary: std::sync::Arc<UsageSummary>,
    /// The range `usage_summary` was loaded for, when that isn't `usage_window`.
    usage_summary_window: Option<UsageWindow>,
    pub usage_window: UsageWindow,
    pub usage_metric: UsageMetric,
    pub usage_breakdown: UsageBreakdownMode,
    pub limits_view_mode: LimitsViewMode,
    /// Per-provider selected window id in `Usage -> Limits` burndown mode.
    pub limits_selected_window: HashMap<String, String>,
    pub usage_hidden_providers: HashSet<String>,
    pub usage_loading: bool,
    pub usage_awaiting_fresh: bool,
    pub usage_error: Option<String>,
    pub wrapped_history: Option<Box<crate::protocol::WrappedHistory>>,
    pub wrapped_loading: bool,
    pub wrapped_error: Option<String>,
    /// Native Rune app handle (populated in `main.rs` on startup for tray open/quit).
    pub(crate) app_handle: Option<rune::AppHandle<AppState>>,
    /// Active menu-bar / system-tray icon when `keep_running_in_tray` is enabled.
    tray_icon: Option<rune::Tray>,
    pub limits_loading: bool,
    pub limits_error: Option<String>,
    pub usage_chart_hover_idx: Option<usize>,
    pub usage_bounds: crate::protocol::UsageWindowBounds,
    pub usage_activity: std::cell::OnceCell<UsageActivity>,
    pub usage_bar: usage_bar::UsageBarState,

    // Sidebar hover / snooze popover, group menu & floating thread workspace card
    pub sidebar_hovered_thread: Option<String>,
    pub sidebar_hovered_group: Option<String>,
    pub sidebar_snooze_menu_thread: Option<String>,
    /// The time being typed for a snooze, while its dialog is open.
    pub custom_snooze: Option<CustomSnooze>,
    /// The name being typed for a new group, while its dialog is open.
    pub new_group_dialog: Option<NewGroupDialog>,
    /// The time typed for the last one, offered again in the menus.
    pub last_custom_snooze: Option<String>,
    /// Monotonic counter bumped whenever a snoozed thread wakes up on time, so memoized sidebar
    /// and Hub views re-partition immediately without waiting for a server shell push.
    pub snooze_wake_rev: u64,
    /// `(env_id, thread_id, woke_at_ms)` wakes already noticed by `poll_snooze_wakes`.
    pub(super) snooze_announced_wakes: HashSet<(String, String, i64)>,
    /// A thread that moved in the list, until its row has been scrolled to.
    pub(super) sidebar_reveal_thread: Option<String>,
    pub sidebar_group_menu: Option<(String, String)>,
    pub sidebar_thread_menu: Option<String>,
    /// Fallback in-window popup menu request on platforms without native popups (Linux / Web).
    pub fallback_popup_menu: Option<rune::PopupMenuRequest>,
    pub sidebar_dragging_thread: Option<SidebarThreadDrag>,
    pub sidebar_drag_target: Option<SidebarDropTarget>,
    /// Undo/redo stacks for sidebar thread group moves (drag-and-drop, context menu, ungroup).
    pub sidebar_group_undo_stack: Vec<SidebarGroupUndoEntry>,
    pub sidebar_group_redo_stack: Vec<SidebarGroupUndoEntry>,
    /// Most-recently created or assigned group IDs (newest first) so newly created groups
    /// immediately surface at the top of the thread context menu's group picker.
    pub recent_group_ids: Vec<String>,
    pub draft_hero_project_menu_open: bool,
    pub draft_hero_base: BasePicker,
    pub scratch_workspace_root: Option<String>,
    pub new_projects_root: Option<String>,
    pub add_project_base_directory: Option<String>,
    pub ghq_clone_layout: bool,
    pub offered_source_control_providers: HashMap<String, bool>,
    pub source_control_discovery: Option<crate::protocol::SourceControlDiscoveryResult>,
    pub source_control_discovery_loading: bool,
    pending_scratch: Option<PendingScratch>,
    /// The header of the group being renamed, by collapse id: `pinned:{group}` or
    /// `active:{group}`.
    pub renaming_group: Option<String>,
    pub rename_group_input: TextEdit,
    pub thread_completed_unseen: crate::tracked::TrackedSet<String>,
    /// Local wall-clock UTC timestamp when each thread was observed transitioning from
    /// working/waiting to done, ensuring completed threads/groups/projects always rise to the top
    /// even across server clock skew or missing `latestRunCompletedAt` fields.
    pub observed_completed_at: crate::tracked::TrackedMap<String, String>,
    pub(crate) working_timer_cache: RefCell<WorkingTimerCache>,
    pub(crate) entity_cache: RefCell<EntityIndexCache>,
    pub(super) dock_badge_cache_key: Option<(bool, u64, u64, u64, u64)>,
    pub(super) window_title_cache_key: Option<(WorkspaceTab, Option<String>, u64, u64, u64)>,
    pub thread_workspace_card_open: bool = true,
    /// Whether the chat stage has room for the Thread Details card beside the conversation.
    /// The view sets it on every render.
    pub thread_card_fits: std::cell::Cell<bool> = std::cell::Cell::new(true),
    /// The widest the docked right panel can be beside the page; the view sets it on every
    /// render, and a drag on the panel's edge starts from it.
    pub inspector_fit_w: std::cell::Cell<f32> = std::cell::Cell::new(f32::INFINITY),
    /// How wide the right panel is on screen. The view sets it on every render.
    pub right_panel_w: std::cell::Cell<f32> = std::cell::Cell::new(f32::INFINITY),
    /// Shows the card over the conversation when it doesn't fit beside it.
    pub thread_card_popover: bool,
    pub thread_card_expanded_pr_groups: HashSet<String>,
    pub last_working_tick_sec: i64 = epoch_secs_now(),
    pub last_window_title: String = "r3".to_owned(),
    pub electron_fonts_applied: bool,
    pub thread_card_menu: Option<ThreadCardMenu>,
    pub available_editors: Vec<String>,
    pub remote_open_targets: Vec<crate::protocol::RemoteOpenTarget>,
    pub local_remote_editors: Vec<String> = types::default_local_remote_editors(),
    pub preferred_editor: Option<String>,
    /// Live host CPU/memory/IO/disk pressure streamed by `subscribeServerConfig`.
    pub host_pressure: Option<HostPressure>,
    /// Live host CPU/memory/disk readings polled via `server.getHostResources`.
    pub host_resources: HostResourcesState,
    /// Open state for the top-bar host overload warning popover.
    pub host_pressure_popover_open: bool,
    /// Last minute bucket observed for timed host-pressure hide expiration.
    pub host_pressure_last_tick_min: i64,
    /// `(environment_id, detected_at)` pairs already announced as host-freeze toasts.
    pub shown_event_loop_stalls: HashSet<(String, String)>,
    /// Active warning toast describing a recent server event-loop stall (host freeze).
    pub host_freeze_toast: Option<HostFreezeNotice>,
    pub host_freeze_toast_expires_at: Option<Instant>,
    /// `(environment_id, thread_id)` remote force-stop calls currently in flight.
    pub force_stopping_elsewhere: HashSet<(String, String)>,
    /// Measured `serverTime - localTime` clock offset in milliseconds (from config/probe).
    pub server_clock_offset_ms: Option<i64>,
    /// Tracks listed threads' working/run state across shell updates to prefetch newly-idle pages.
    pub seen_thread_runs: HashMap<String, SeenThreadRun>,
    /// Saved bounded pages for off-screen finished or prefetched threads (instant open + incremental WS resume).
    pub cached_thread_pages: HashMap<String, Arc<CachedThreadPage>>,
    pub cached_thread_page_order: std::collections::VecDeque<String>,
    /// Last known monotonic orchestration sequence per thread so revisiting any loaded or
    /// prefetched thread always resumes incrementally via `afterSequence`.
    pub thread_sequences: HashMap<String, u64>,
    /// Thread IDs currently queued for background HTTP `/bounded` prefetch.
    pub in_flight_idle_prefetches: HashSet<String>,
    /// Non-open focused-server threads whose cached `timelines` / `cached_thread_pages` are
    /// known to lag behind a newer shell update, so hover/press preloading refreshes them.
    pub(super) focused_stale_timelines: HashSet<String>,
    /// One-shot trigger set for already-idle off-screen threads that received a same-run update
    /// while cached; drained by `detect_and_prefetch_idle_threads` so failed fetches never loop.
    pub(super) focused_stale_idle_due: HashSet<String>,
    /// Hover-intent prefetch target waiting on the 150ms dwell timer (mirrors Electron `useThreadIntentPrefetch`).
    pub thread_hover_prefetch_pending: Option<String>,
    /// Environment ID owning `thread_hover_prefetch_pending` (`None` means the focused environment).
    pub thread_hover_prefetch_env: Option<String>,
    /// Which UI surface armed `thread_hover_prefetch_pending` so unmounted hover targets cancel safely.
    pub(crate) thread_hover_prefetch_source: ThreadHoverPrefetchSource,
    /// Wall-clock `t` deadline when `thread_hover_prefetch_pending` triggers HTTP prefetch.
    pub thread_hover_prefetch_at: Option<f64>,
    /// Environment ID for which startup top-inbox pre-warming has already been queued.
    pub initial_inbox_prewarmed_env: Option<String>,

    // Git / VCS
    pub shown_workspace: ActiveWorkspace,
    /// `None` until the server has looked at the workspace on screen.
    pub vcs_status: Option<VcsStatus>,
    /// Why there is no `vcs_status`.
    pub vcs_error: Option<String>,
    /// Changes under way, by the folder of their repository.
    pub vcs_in_flight: HashMap<String, VcsAction>,
    /// What was typed in the Git panel of workspaces left, by their folder.
    pub git_drafts: HashMap<String, GitDraft>,
    pub diff_load: DiffLoad,
    /// The file to scroll to once the open thread's patch is here.
    pub pending_diff_file: Option<String>,
    /// The comment on the diff to go to once its changes are here.
    pending_diff_note: Option<String>,
    /// The comment on lines of the diff that is being written.
    pub diff_note: Option<DiffNote>,
    /// Takes what is typed into a field whose comment is gone.
    no_diff_note: TextEdit,
    /// Safe fallback for modal text inputs if a dialog closes before an edit event lands.
    pub(crate) fallback_text_edit: TextEdit,
    pub vcs_refs: Vec<VcsRef>,
    pub new_branch_name: TextEdit,
    pub commit_message: TextEdit,

    // Terminal (`libghostty-vt` full VT100/xterm emulator)
    pub terminal_vt: GhosttyTerminal = terminal_vt,
    pub terminal_focused: bool,
    // The bundled mono font's advance at the terminal's size. Layout measures the real
    // one, but a wrong start shows misaligned columns for a frame.
    pub terminal_cell_w: f32 = 7.728,
    pub terminal_cell_h: f32 = 18.0,
    pub terminal_viewport_px: (f32, f32),
    pub terminal_wheel_accum: f32,
    pub terminal_status: String = "disconnected".to_owned(),
    pub terminal_attached_thread: Option<String>,
    /// Working directory confirmed by the attached terminal's snapshot.
    pub terminal_cwd: Option<String>,
    pub pending_terminal_command: Option<TerminalCommand>,
    terminals: Terminals,
    pub browser: Box<Browser>,
    pub other_servers: OtherServers,
    /// Where the server keeps the scripts of its projects.
    script_settings: ScriptSettings,

    // Composer attachments, inline HTML artifacts & drag-and-drop state
    pub window_waker: Option<Waker>,
    pub image_cache: ImageCache = ImageCache::new(Arc::new(|| {}))
        .with_default_limits(default_image_limits()),
    pub attachment_previews: HashMap<String, Image>,
    pub attachment_preview_order: std::collections::VecDeque<String>,
    pub attachment_raw_bytes: HashMap<String, Arc<[u8]>>,
    pub attachment_raw_order: std::collections::VecDeque<String>,
    pub image_lightbox: Option<ImageLightboxState>,
    pub requested_asset_previews: HashSet<String>,
    pub(super) media_prefetched_rev: HashMap<String, (u64, bool)>,
    pub html_views: HashMap<String, InlineHtmlView>,
    pub html_view_order: std::collections::VecDeque<String>,
    pub requested_html_artifacts: HashSet<String>,
    pub composer_attachments: Vec<ComposerAttachment>,
    pub composer_drop_hover: bool,
    pub pasted_image_counter: u32,

    // Markdown code block, message hover, steer badge & selection quote toolbar (#5)
    pub code_block_wrap_overrides: HashMap<String, bool>,
    /// Code block keys currently showing raw source instead of rendered Mermaid diagram.
    pub mermaid_source_blocks: HashSet<String>,
    pub copied_code_block: Option<String>,
    pub hovered_timeline_item: Option<String>,
    pub copied_message_id: Option<String>,
    pub copied_expires_at: Option<Instant>,
    pub steered_message_ids: HashSet<String>,
    pub selected_assistant_quote: Option<SelectedAssistantPassage>,
    pub citation_editor: Option<CitationCommentEditorState>,
    pub citation_comment_input: TextEdit,

    // Thread jump minimap rail, pagination & scroll state
    pub minimap_hovered_turn: Option<usize>,
    pub minimap_rail_hovered: bool,
    pub minimap_scrubbing: bool,
    pub minimap_visible_turns: HashSet<String>,
    /// Turn IDs whose `UserMessage` bubble is currently visible in the timeline viewport (not
    /// scrolled past the top edge). Used to pin the active turn's prompt at the top while scrolled
    /// deep into its response.
    pub visible_user_prompts: HashSet<String>,
    /// Turn ID whose sticky prompt banner is currently expanded inline to show all lines.
    pub sticky_prompt_expanded_turn: Option<String>,
    /// The turn last jumped to from the minimap, until the user scrolls away from it.
    pub minimap_active_turn_id: Option<String>,
    pub minimap_jumped_at: Option<Instant>,
    pub timeline_away_from_bottom: bool,
    pub timeline_at_bottom: bool = true,
    pub timeline_near_top: bool,
    pub pending_scroll_to_bottom: bool,
    pub pending_scroll_to_bottom_instant: bool,
    pub pending_restore_scroll: Option<PendingThreadScrollRestore>,
    /// Per-thread estimated turn height captured on thread switch from `SavedThreadScroll.content_h`
    /// so remounting `virtual_rows` restores saved scroll offsets without height-estimate drift.
    pub active_timeline_row_height_hint: f32 = 260.0,
    pub scroll_restore_guard: Rc<RefCell<Option<String>>>,
    /// Thread ID whose timeline is actively gliding to the bottom via `Tx::scroll_to_bottom`.
    /// Prevents mid-glide intermediate offsets from overwriting `at_bottom` or triggering
    /// `Scroll to end` if the user switches threads before the glide settles.
    pub scroll_bottom_glide_guard: Rc<RefCell<Option<String>>>,
    pub scroll_offset_rev: Rc<std::cell::Cell<u64>>,
    pub(super) last_scroll_anchor_rev: u64,
    pub thread_scroll_positions: Rc<RefCell<HashMap<String, SavedThreadScroll>>>,
    pub pending_keep_on_screen: Option<String>,
    pub pending_focus_composer: bool,
    pub pending_focus_composer_passes: u8,
    pub was_chat_composer_visible: bool,
    pub pending_composer_prefill: Option<String>,
    pub pending_thread_pr_link: Option<ResolvedThreadPr>,
    /// The thread to show once its server is open.
    pub pending_open_thread: Option<PendingOpen>,
    pub pending_side_chat_prefill: Option<String>,
    pub pending_side_chat_pr_link: Option<ResolvedThreadPr>,
    pub pending_focus_key: Option<String>,
    pub pending_scroll_to_key: Option<(String, f32)>,
    pub pending_scroll_to_subkey: Option<String>,
    pub pending_instant_layout: bool,
    pub pending_instant_commit: bool,
    pub pending_cold_trim: bool,
    // In-thread Find (`⌘F`)
    pub thread_find_open: bool,
    pub thread_find_query: TextEdit,
    pub thread_find_active_idx: usize,
    pub thread_find_active_item: Option<String>,
    pub thread_find_server_seq: u64,
    pub thread_find_server_query: String,
    pub thread_find_server_total: Option<usize>,
    pub thread_find_server_active_idx: usize,
    pub thread_find_server_loading: bool,
    pub thread_find_pending_entry_id: Option<String>,
    pub thread_find_history_hops: u8,
    pending_scroll_to_find_match: bool,
    // Composer prompt history (`↑`/`↓`) & Draft Stash
    /// Per-thread prompt history (`↑`/`↓`), isolated by thread ID and merged with each thread's
    /// loaded timeline messages and queued runs.
    pub prompt_history: HashMap<String, Vec<String>>,
    pub prompt_history_cursor: Option<usize>,
    pub prompt_history_saved_draft: String,
    pub composer_stashes: Vec<ComposerStashEntry>,
    pub composer_stash_menu_open: bool,
    // Queued runs (#3) & Worktree setup / Waiting background work (#6)
    pub queued_runs: HashMap<String, Vec<crate::protocol::QueuedRunItem>>,
    pub active_run_ids: HashMap<String, String>,
    pub run_stops: HashMap<String, crate::protocol::RunStops>,
    /// Threads whose agent is being force stopped.
    pub force_stopping: HashSet<String>,
    pub thread_changes: thread_changes::ThreadChangeSync,
    pub draft_keeper: draft_keeping::DraftKeeper,
    pub editing_queued_run: Option<(String, String)>,
    /// The main composer's own draft, while a queued message is edited in its place.
    pub composer_aside: Option<ComposerContent>,
    /// Messages that were not sent, by thread, until the thread is opened again.
    pub returned_messages: HashMap<String, ComposerContent>,
    pub worktree_setups: HashMap<String, crate::protocol::WorktreeSetupSnapshot>,
    /// Live prompt suggestions per thread (`orchestration.subscribePromptSuggestion`).
    pub prompt_suggestions: HashMap<String, crate::protocol::PromptSuggestion>,
    /// Dismissed/accepted suggestion run IDs per thread so replayed or re-entered threads stay quiet.
    pub dismissed_prompt_suggestions: HashMap<String, String>,
    /// Last thread id requested via `SubscribePromptSuggestion` for the focused session.
    pub(super) prompt_suggestion_subscribed_thread: Option<String>,
    pub activity_expanded: bool,
    // Reopen closed panel tab (`⌘⇧T`) & Hold-`⌘Q` quit guard (#10, Electron QuitHold parity)
    pub closed_right_panel_tabs: Vec<(String, RightPanelSurface)>,
    pub quit_hold: QuitHold,
    esc_stop: Option<(palette::StopTarget, Instant)>,
    /// What the user has had changed about r3 itself.
    pub custom: Custom = custom,
    pub quit_progress: QuitProgress,
    quit_keys: Option<std::sync::mpsc::Receiver<(QuitKey, Instant)>>,
    // Native OS integrations: focus/Dock badge, wake/network recovery, pop-out windows
    pub window_focused: bool = true,
    pub window_visible: bool = true,
    pub main_window_hidden: bool,
    pub focused_popout_windows: HashSet<String>,
    pub last_applied_dock_badge: Option<u32>,
    pub last_network_online: Option<bool>,
    pub last_network_kind: Option<rune::NetworkKind>,
    pub popout_threads: HashMap<String, rune::WindowHandle>,
    pub popout_composers: HashMap<String, TextEdit>,
    pub pending_popout_thread: Option<String>,
    pub(super) pending_copy: Option<String>,
    /// Window-global Master Thread orchestrator (`⌘.` floating chatbox, `⌘1` Hub).
    pub master: MasterThreadState,
    /// App-global Master Control Center stream, Split Rail state, and composer modes (never
    /// swapped out when focusing another server).
    pub master_feed: MasterFeedState,
    /// Unified thread transition detector feeding both macOS alerts and Master stream.
    pub work_news: work_news::WorkNewsEngine,
    // Multi-model fan-out & Subagents strip (#11)
    pub composer_fanout_models: Vec<ModelSelection>,
    // Native macOS Speech dictation & Screenshot annotation (#12)
    pub speech: crate::speech::SpeechController,
    pub speech_listening: bool,
    dictation: Option<DictationSession>,
    pub speech_level: f32,
    /// The dictated words last written to the message box, which the next transcript replaces.
    pub speech_partial: String,
    /// Where those words are: how much text is before them, and how much after.
    pub speech_written_at: (usize, usize),
    /// How many words of the transcript the user has made their own by editing them.
    pub speech_settled_words: usize,
    pub annotating_image: Option<crate::ui::annotate::ImageAnnotationSession>,
    /// Instant local draft threads (client-generated IDs) launched on first send in a single RPC.
    pub draft_threads: HashSet<String>,
    /// Whether the currently selected local draft already had saved prompt/attachment content when
    /// opened (matching Electron's `useSidebarDrafts` so fresh prompt-less drafts stay out of the
    /// sidebar while composing).
    pub selected_draft_was_listed: bool,
    pub draft_thread_worktree: HashMap<String, bool>,
    pub draft_thread_base_ref: HashMap<String, String>,
    pub draft_thread_pr_links: HashMap<String, ResolvedThreadPr>,
    /// Forked threads (e.g. from `/fork`) whose first send provisions a fresh worktree.
    pub forked_worktree_pending: HashSet<String>,
    /// Tracks in-flight `LaunchThread` requests so `ThreadLaunchFailed` restores exact draft/fork state + prompt.
    pub(crate) in_flight_launches: HashMap<String, InFlightLaunch>,
    /// Tracks threads whose requested worktree is still provisioning after `launchThread` returns,
    /// storing the requested base ref until `worktree_path` arrives or setup completes.
    pub(crate) pending_worktree_base: HashMap<String, String>,
    /// Tracks explicit user-triggered title regeneration requests (`thread_id -> command_id`) so
    /// completion outcomes (`failed` / `unchanged`) surface a banner when the server reports them.
    pub(crate) pending_title_regenerations: HashMap<String, String>,
    /// Cached default branch per project ID (populated from `VcsRefsLoaded` / `VcsStatusLoaded`),
    /// preventing worktree launches before `vcs_refs` finishes from falling back to `"HEAD"`.
    pub(crate) project_default_branches: HashMap<String, String>,
    /// Element keys queued to scroll into view (e.g. active PR switcher pill or right-panel tab).
    pub(crate) pending_scroll_into_view: Vec<String>,
    /// Threads launched silently in the background (e.g. `⌘+Click` on PR quick actions or fan-out),
    /// so `ClientEvent::ThreadLaunched` does not steal focus or navigate away.
    pub(crate) background_launched_threads: HashSet<String>,
    /// Background-launched threads whose worker opened a temporary side subscription while running;
    /// unsubscribed once the run completes or the thread is selected/evicted.
    pub(crate) background_side_sub_threads: HashSet<String>,
    /// Threads optimistically marked `"starting"` immediately on send before the server broadcasts.
    pub optimistic_running_threads: HashMap<String, Instant>,
    /// Saved vertical scroll offsets for Pull Requests (`0`) and Issues (`1`) subtabs.
    pub prs_scroll_positions: Rc<RefCell<HashMap<usize, f32>>>,
    pub prs_scroll_restore_guard: Rc<RefCell<Option<usize>>>,
    pub pending_restore_prs_scroll: Option<(usize, f32)>,
    pub pr_last_refreshed_at: Option<Instant>,
    pub pr_done_last_refreshed_at: Option<Instant>,
    pub prs_loaded_once: bool,
    pub issue_last_refreshed_at: Option<Instant>,
    pub issues_loaded_once: bool,
    pub issue_detail_loaded_at: HashMap<String, Instant>,
    pub(crate) last_user_activity_at: Instant = Instant::now(),
    pub pr_follow: pr_follow::PullRequestFollow,
    /// Tracks active PR quick-fix/review fork threads (`(repo_lower, pr_number) -> thread_id`)
    /// so PR views link straight to the opened fork instead of re-suggesting the quick fix.
    pub pr_quick_fix_threads: HashMap<(String, u64), String>,
    pub settings_search: TextEdit,
    pub confirming_revoke_others: bool,
    pub thread_history: HashMap<String, ThreadHistoryState>,
    pub fresh_session_armed_threads: HashSet<String>,
    pub side_chat_composers: HashMap<String, TextEdit>,
    pub side_chat_citations: HashMap<String, Vec<crate::protocol::AssistantCitation>>,
    pub side_chat_model_picker_thread: Option<String>,
    pub side_chat_fork_pending: bool,
    pub pending_side_chat_scroll_bottom: Option<String>,
    pub side_chat_away_from_bottom: HashSet<String>,
    pub composer_context_threads: Vec<(String, String, String)>,
    /// Comments on the diff that go with the message.
    pub composer_line_notes: Vec<LineNote>,
    pub active_tooltip: Option<ActiveTooltip>,
    pub usage_cache: HashMap<UsageWindow, std::sync::Arc<UsageSummary>>,

    // Sidebar search history & server-side context search
    pub search_history_open: bool,
    pub search_cursor: Option<SearchCursor>,
    pub search_status_filter: SearchStatusFilter,
    pub thread_search_last_dispatched: String,
    pub thread_search_pending: bool,
    pub thread_search_matches: HashMap<String, ThreadSearchMatch>,
    pub thread_search_extra_threads: Vec<ThreadShell>,

    // Command Palette server-side search for older settled threads & messages
    pub palette_thread_search_last_dispatched: String,
    pub palette_thread_search_pending: bool,
    pub palette_thread_search_error: Option<String>,
    pub palette_thread_search_matches: HashMap<String, ThreadSearchMatch>,
    pub palette_thread_search_extra_threads: Vec<ThreadShell>,

    // In-app Electron tabbed right panel, GitHub PR views, thread hover card & composer command menu
    pub right_panel_by_thread: HashMap<String, ThreadRightPanelState>,
    pub right_panel_add_menu_open: bool,
    /// What the open delete confirmation is about.
    pub pending_delete: Option<DeleteTarget>,
    /// What the open guest-share confirmation/link dialog is about.
    pub pending_guest_share: Option<PendingGuestShare>,
    pub thread_handoff_dialog: Option<ThreadHandoffDialogState>,
    pub adopting_handoff_threads: HashSet<String>,
    pub cancelling_handoff_threads: HashSet<String>,
    /// What panels asked to do, and what the user said.
    pub panel_access: PanelAccess,
    /// The checkpoint the open rollback confirmation is about.
    pub pending_rollback: Option<PendingRollback>,
    pub pending_commit: Option<commit::PendingCommit>,
    pub active_pr_view: Option<OpenPullRequestView>,
    pub cached_pr_views: HashMap<String, OpenPullRequestView>,
    pub cached_pr_view_order: std::collections::VecDeque<String>,
    pub pr_hover: HoverCardTimer<String>,
    pub pr_link_previews: HashMap<String, PullRequestPreview>,
    pub pr_link_preview_order: std::collections::VecDeque<String>,
    pub pr_link_preview_in_flight: HashSet<String>,
    pub pr_link_preview_failed: HashSet<String>,
    pub pr_link_hover: HoverCardTimer<PrLinkHoverState>,
    pub model_picker_permissions_open: bool,
    pub composer_menu_index: usize,
    pub composer_menu_dismissed_text: Option<String>,
    pub fetched_workspace_snapshots: Vec<FetchedWorkspaceSnapshot>,
    pub workspace_snapshot_refreshes: HashMap<(String, String), WorkspaceSnapshotRefreshState>,
    /// The slash command last picked from the menu, and whether it was the app's own.
    pub composer_picked_command: Option<(String, bool)>,

    // Banners & disclosure state
    pub error_banner: Option<String>,
    /// Thread that can be stopped straight from the error banner (set on `background_work_running`).
    pub error_banner_stop_thread: Option<String>,
    pub notice_banner: Option<String>,
    pub(super) pending_banner_wake: Cell<Option<Instant>>,
    pub notice_banner_expires_at: Option<Instant>,
    pub toasts: ToastStackState,
    pub alerts: ThreadAlerts,
    pub notice_banner_undo_for: Option<String>,
    pub notice_banner_undo_id: Option<u64>,
    pub next_sidebar_undo_id: u64 = 1,
    pub pr_refresh_epoch: u64,
    pub pr_refresh_epoch_started: u64,
    pub pr_refresh_expected_batches: usize,
    pub pr_refresh_received_batches: usize,
    pub pr_refresh_includes_done: bool = true,
    pub pr_refresh_incomplete: bool,
    pub pr_refresh_covered_projects: Vec<String>,
    pub pr_refresh_errored_projects: HashSet<String>,
    pub pr_refresh_seen_keys: HashSet<(String, u64)>,
    /// Why some of the last refresh could not load.
    pub pr_refresh_error: Option<String>,
    pub issue_refresh_epoch: u64,
    pub issue_refresh_epoch_started: u64,
    /// The last refresh that was answered.
    issue_refresh_settled: u64,
    pub issue_refresh_error: Option<String>,
    pub expanded_reasoning: HashSet<String>,
    pub expanded_commands: HashSet<String>,
    /// Commands that were opened while they ran, whose group is open for them.
    pub commands_read_live: HashSet<String>,
    pub expanded_work_groups: HashSet<String>,
    pub expanded_todos: HashSet<String>,
    /// Automation user-message rows expanded in the timeline (folded by default).
    pub expanded_automation_messages: HashSet<String>,
    /// Commands that show all of their output, not only its first and last lines.
    pub expanded_command_outputs: HashSet<String>,
    /// What open rows show that the server sends only when asked.
    pub item_details: ItemDetails,
    /// Why the last search for messages has no answer.
    pub thread_search_error: Option<String>,
    pub pending_message_jump: Option<MessageJump>,
    /// The timeline item a search result led to, and when it stops standing out.
    pub flashed_item: Option<(String, Instant)>,
    /// What the branches in the thread's card are filtered by.
    pub branch_filter: TextEdit,
    /// What the branches in the Details panel are filtered by.
    pub details_branch_filter: TextEdit,
    /// The thread whose diff lists the files its row of chips has no room for.
    pub diff_files_menu: Option<String>,
    pub terminal_drawer_h: f32 = panels::TERMINAL_DRAWER_H[1],
    /// Whether the terminal asks if its session should end, bound to `(thread_id, generation)`.
    pub confirm_end_terminal: Option<(Option<String>, u64)>,
    pub terminal_generation: u64,
    /// Original launch draft retained per thread while worktree setup runs so failed setup
    /// recovery preserves text, attachments, and context threads.
    pub(super) failed_launch_drafts: HashMap<String, crate::client::MessageDraft>,
    /// The width the user gave the file tree. `None` follows the panel's.
    pub files_tree_w: Option<f32>,
}
cfg {
    #[cfg(any(test, debug_assertions))]
    pub demo_file_contents: HashMap<String, String>,
}
}

fn new_thread_mode(supervised: bool) -> &'static str {
    if supervised { "approval-required" } else { "full-access" }
}

pub(super) fn toggle_set(set: &mut HashSet<String>, key: &str) {
    if !set.remove(key) {
        set.insert(key.to_owned());
    }
}

/// Replaces the matching item in place (scanning from the tail since live items sit at the end),
/// or pushes `item` to the back.
pub(super) fn upsert_by<T>(items: &mut Vec<T>, item: T, same: impl Fn(&T, &T) -> bool) {
    if let Some(slot) = items.iter_mut().rev().find(|existing| same(existing, &item)) {
        *slot = item;
    } else {
        items.push(item);
    }
}

/// Replaces the first item matching `same(existing, &item)` in place, or inserts `item` at index 0.
pub(super) fn upsert_front_by<T>(items: &mut Vec<T>, item: T, same: impl Fn(&T, &T) -> bool) {
    if let Some(slot) = items.iter_mut().find(|existing| same(existing, &item)) {
        *slot = item;
    } else {
        items.insert(0, item);
    }
}

/// Applies a root-turn / subagent lifecycle status and optional start/completion timestamps
/// onto a `ThreadShell`.
pub(super) fn apply_root_node_status(
    thread: &mut ThreadShell,
    status: &str,
    started_at: Option<&str>,
    completed_at: Option<&str>,
) {
    if !status.is_empty() {
        thread.status = match status {
            "pending" | "queued" => "queued".to_owned(),
            "starting" | "running" | "in_progress" => "running".to_owned(),
            "waiting" => "waiting".to_owned(),
            "failed" => "failed".to_owned(),
            _ => "idle".to_owned(),
        };
        thread.activity_run_status = Some(Box::<str>::from(status));
    }
    if let Some(st) = started_at.filter(|s| !s.is_empty()) {
        thread.activity_run_started_at = Some(Box::<str>::from(st));
        if thread.latest_run_started_at.is_none() {
            thread.latest_run_started_at = Some(Box::<str>::from(st));
        }
    }
    if let Some(ct) = completed_at.filter(|s| !s.is_empty()) {
        thread.latest_run_completed_at = Some(Box::<str>::from(ct));
    } else if crate::protocol::is_subagent_status_active(status) {
        thread.latest_run_completed_at = None;
    }
}

/// Returns true when `r3` was invoked in any headless/snapshot/debug-capture mode so real user
/// credentials, accounts, SSH hosts, and auto-connect are never loaded into capture output.
pub fn is_headless_cli_invocation() -> bool {
    std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--snap" | "--strip" | "--dump" | "--headless" | "--scene" | "--verify"
        ) || arg.starts_with("--snap=")
            || arg.starts_with("--strip=")
            || arg.starts_with("--scene=")
    })
}

fn ssh_scope_key(env_id: &str, destination: &str, ssh_port: Option<u16>, remote_port: u16) -> String {
    format!("{env_id}@ssh:{destination}:{}:{remote_port}", ssh_port.unwrap_or(22))
}

/// How `ActiveSshTunnelInfo` names this server: `user@host`, or `host`.
fn ssh_destination(ssh: &crate::storage::SavedSshTarget) -> String {
    match ssh.user.as_deref() {
        Some(user) if !user.is_empty() => format!("{user}@{}", ssh.host),
        _ => ssh.host.clone(),
    }
}

impl AppState {
    pub fn new(with_bridge: bool) -> Self {
        let is_headless_snap = is_headless_cli_invocation();
        let mut persisted = if with_bridge && !is_headless_snap {
            load_state()
        } else {
            PersistedState::default()
        };
        if with_bridge && !is_headless_snap {
            env_catalog::migrate_legacy_to_catalog(&mut persisted);
        }

        let cli_args = parse_cli_args();
        let suppress_auto_connect = is_headless_snap;

        let vault_unreadable = with_bridge
            && !is_headless_snap
            && crate::storage::is_credential_vault_unreadable();
        let dpop_key = if with_bridge && !is_headless_snap && !vault_unreadable {
            ensure_dpop_key(&mut persisted, true).ok()
        } else {
            persisted
                .dpop_key_pkcs8
                .as_deref()
                .and_then(|b64| DpopKeyPair::from_pkcs8_b64(b64).ok())
                .map(Arc::new)
        };

        let cloud_signed_in = persisted
            .cloud_account
            .as_ref()
            .is_some_and(PersistedCloudAccount::is_signed_in);
        let last_connect_env_id = persisted.last_connect_environment_id.clone();
        let last_connect_env_label = persisted.last_connect_environment_label.clone();

        let active_saved = persisted
            .active_environment_id
            .as_deref()
            .and_then(|id| persisted.saved_environments.iter().find(|e| e.id == id))
            .or_else(|| persisted.saved_environments.first())
            .cloned();

        let default_url = cli_args
            .url
            .clone()
            .or_else(|| std::env::var("T3CODE_URL").ok())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| active_saved.as_ref().map(|e| e.base_url.clone()))
            .unwrap_or_else(|| "http://127.0.0.1:3773".to_owned());

        let (default_cred, auth_mode) = if let Some(code) = cli_args.pairing_code.clone() {
            (code, AuthMode::PairingCode)
        } else if let Some(tok) = cli_args
            .token
            .clone()
            .or_else(|| std::env::var("T3CODE_TOKEN").ok())
            .or_else(|| std::env::var("T3CODE_DEV_AUTH_TOKEN").ok())
            .filter(|s| !s.trim().is_empty())
        {
            (tok, AuthMode::BearerToken)
        } else {
            // A saved token stays out of here: this field is on screen, and what is in it goes to
            // whichever server the URL field names.
            (String::new(), AuthMode::BearerToken)
        };

        let explicit_connect = with_bridge
            && (cli_args.url.is_some()
                || std::env::var("T3CODE_URL")
                    .ok()
                    .is_some_and(|s| !s.trim().is_empty()));
        let catalog_auto_target = if with_bridge
            && !explicit_connect
            && !cli_args.start_local
            && !suppress_auto_connect
            && persisted.auto_connect_on_startup
            && !persisted.environment_catalog.is_empty()
        {
            persisted
                .active_environment_id
                .as_deref()
                .and_then(|id| {
                    persisted.environment_catalog.iter().find(|e| {
                        e.environment_id == id
                            && e.enabled
                            && (!e.is_local || persisted.local_environment_enabled)
                            && !e.routes.is_empty()
                    })
                })
                .or_else(|| {
                    persisted.environment_catalog.iter().find(|e| {
                        e.enabled
                            && (!e.is_local || persisted.local_environment_enabled)
                            && !e.routes.is_empty()
                    })
                })
                .map(|e| e.environment_id.clone())
        } else {
            None
        };
        let active_saved_allowed = active_saved.as_ref().is_some_and(|e| {
            let is_local = e.managed_local || Self::is_loopback_origin(&e.base_url);
            !e.bearer_token.is_empty()
                && !e.managed_local
                && (!is_local || persisted.local_environment_enabled)
                && persisted
                    .environment_catalog
                    .iter()
                    .find(|c| c.environment_id == e.id)
                    .is_none_or(|c| c.enabled)
        });
        let cloud_auto_connect = with_bridge
            && !explicit_connect
            && !cli_args.start_local
            && !suppress_auto_connect
            && persisted.auto_connect_on_startup
            && catalog_auto_target.is_none()
            && cloud_signed_in
            && last_connect_env_id.as_deref().is_some_and(|id| {
                !id.is_empty()
                    && persisted
                        .environment_catalog
                        .iter()
                        .find(|c| c.environment_id == id)
                        .is_none_or(|c| c.enabled && (!c.is_local || persisted.local_environment_enabled))
            });
        let saved_auto_connect = with_bridge
            && !explicit_connect
            && !cli_args.start_local
            && catalog_auto_target.is_none()
            && !cloud_auto_connect
            && !suppress_auto_connect
            && persisted.auto_connect_on_startup
            && active_saved_allowed;

        let default_connect_tab = if explicit_connect
            || cli_args.start_local
            || (!cloud_signed_in && (active_saved.is_some() || !default_cred.is_empty()))
        {
            ConnectModalTab::Direct
        } else {
            ConnectModalTab::T3Connect
        };

        let bridge = if with_bridge {
            Some(ServerBridge::spawn())
        } else {
            None
        };
        let system_bridge = if with_bridge && !cfg!(test) {
            Some(ServerBridge::spawn())
        } else {
            None
        };

        let initial_pr_quick_fix_threads: HashMap<(String, u64), String> = persisted
            .pr_thread_memory
            .iter()
            .filter_map(|(k, tid)| {
                let (repo, num_str) = k.rsplit_once('#')?;
                let num = num_str.parse::<u64>().ok()?;
                (!repo.is_empty() && num > 0 && !tid.trim().is_empty())
                    .then(|| ((repo.to_ascii_lowercase(), num), tid.clone()))
            })
            .collect();
        let theme_override = persisted.theme_override;
        let boring_sidebar_enabled = persisted.boring_sidebar_enabled;
        let working_shelf_enabled = persisted.working_shelf_enabled;
        let initial_cloud_environments = if cloud_signed_in {
            let mut envs = persisted.cached_cloud_environments.clone();
            if envs.is_empty()
                && let Some(env_id) = last_connect_env_id.as_ref().filter(|s| !s.is_empty())
            {
                let cached_sess = persisted.cached_connect_sessions.get(env_id);
                let label = last_connect_env_label
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        cached_sess
                            .map(|c| c.label.clone())
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or_else(|| "T3 Connect host".to_owned());
                envs.push(RelayEnvironmentRecord {
                    environment_id: env_id.clone(),
                    label,
                    endpoint: crate::t3_connect::RelayManagedEndpoint {
                        http_base_url: cached_sess
                            .map(|c| c.http_base_url.clone())
                            .unwrap_or_default(),
                        ws_base_url: cached_sess
                            .map(|c| c.ws_base_url.clone())
                            .unwrap_or_default(),
                        provider_kind: "cloudflare_tunnel".to_owned(),
                    },
                    linked_at: String::new(),
                    live_status: None,
                });
            }
            envs
        } else {
            Vec::new()
        };
        let new_thread_worktree = persisted.new_thread_worktree;
        let new_thread_runtime_mode = new_thread_mode(persisted.new_thread_supervised).to_owned();
        let pr_sort_order = persisted.pr_sort_order;

        let mut state = Self::empty(
            GhosttyTerminal::new(100, 24, theme_override.unwrap_or(true)),
            Custom::new(with_bridge.then(Store::default_place).flatten()),
        );
        state.bridge = bridge;
        state.system_bridge = system_bridge;
        state.persisted = persisted;
        state.remember_opened_connect_servers();
        state.suppress_auto_connect = suppress_auto_connect;
        state.boring_sidebar_enabled = boring_sidebar_enabled;
        state.working_shelf_enabled = working_shelf_enabled;
        state.theme_override = theme_override;
        state.pr_sort_order = pr_sort_order;
        state.connect_tab = default_connect_tab;
        state.server_url = TextEdit::new(default_url);
        if !default_cred.is_empty() {
            state.fill_in_credential(default_cred);
        }
        state.auth_mode = auth_mode;
        state.dpop_key = dpop_key;
        state.cloud_environments = initial_cloud_environments;
        state.new_thread_worktree = new_thread_worktree;
        state.new_thread_runtime_mode = new_thread_runtime_mode;
        state.recent_activity = if with_bridge && !is_headless_snap {
            crate::storage::RecentActivity::load()
        } else {
            Default::default()
        };
        state.may_offer_github_setup = with_bridge && !is_headless_snap;
        state.master_feed = if with_bridge && !is_headless_snap {
            MasterFeedState::load_persisted()
        } else {
            MasterFeedState::default()
        };
        if with_bridge && !is_headless_snap && state.persisted.master_home_mode {
            state.active_tab = WorkspaceTab::Master;
            state.pending_focus_key = Some(MASTER_INPUT_KEY.to_owned());
        }
        if with_bridge
            && !is_headless_snap
            && let Some(dir) = crate::storage::drafts_dir()
        {
            state.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir);
        }
        state.pr_quick_fix_threads = initial_pr_quick_fix_threads;
        if vault_unreadable {
            state.set_error_banner(
                "Couldn’t read the OS credential store; saved tokens were not loaded and existing credentials were left untouched.",
            );
        }

        // Hydrate private local warm cache (<10ms) before connecting so cold start renders
        // projects, threads, and PR counts immediately on frame 1 while live sync runs.
        if !is_headless_snap {
            let warm_target_env = catalog_auto_target
                .as_deref()
                .or_else(|| cloud_auto_connect.then_some(last_connect_env_id.as_deref()).flatten())
                .or_else(|| {
                    saved_auto_connect
                        .then(|| active_saved.as_ref().map(|e| e.id.as_str()))
                        .flatten()
                });
            if let Some(env_id) = warm_target_env {
                state.hydrate_warm_cache(env_id);
            }
        }

        // Prioritize the startup connection FIRST so cold-start T3 Connect never waits behind
        // local server probing or Clerk/relay environment list + status checks (and never races
        // a rotating Clerk client_token on startup).
        if explicit_connect {
            state.connect_to_server();
        } else if with_bridge && cli_args.start_local {
            state.start_local_server();
        } else if let Some(cat_id) = catalog_auto_target {
            state.connect_catalog_environment_focused(&cat_id);
        } else if cloud_auto_connect
            && let Some(env_id) = last_connect_env_id
        {
            let label = last_connect_env_label
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "T3 Connect host".to_owned());
            state.connect_t3_connect_environment(env_id, label);
        } else if saved_auto_connect && let Some(env) = active_saved {
            state.connect_saved_environment(env);
        } else if with_bridge
            && !is_headless_snap
            && (cloud_signed_in
                || !state.persisted.saved_environments.is_empty()
                || !state.credential.text.is_empty())
        {
            // First launch shows the three connection paths together. Returning
            // users can resume sign-in or choose a saved environment immediately.
            state.active_modal = ActiveModal::Connect;
            if state.connect_tab == ConnectModalTab::Direct {
                state.server_url.focused = true;
            } else if !cloud_signed_in {
                state.cloud_email.focused = true;
            }
        }

        if with_bridge && !is_headless_snap {
            state.discover_local_servers();
            // When auto-connecting via T3 Connect, defer environment listing until Connected
            // (or when opening Connect modal) so cold start goes straight to the host.
            if cloud_signed_in && !cloud_auto_connect {
                state.cloud_refresh_environments();
            }
        }

        state
    }

    #[cfg(any(test, debug_assertions))]
    pub fn load_preview_fixtures(&mut self) {
        let demo = build_demo_workspace();
        let selected_thread = demo.threads.first().map(|t| t.id.clone());
        let initial_file = demo
            .files
            .iter()
            .find(|f| f.path.ends_with(".rs"))
            .or_else(|| demo.files.first())
            .map(|f| f.path.clone());
        let initial_file_contents: Rc<str> = initial_file
            .as_deref()
            .and_then(|p| demo.file_contents.get(p))
            .map(|s| Rc::<str>::from(s.as_str()))
            .unwrap_or_else(|| Rc::<str>::from(""));
        let initial_diff = selected_thread
            .as_deref()
            .and_then(|id| demo.thread_diffs.get(id))
            .map(|patch| {
                let mut parsed = parse_diff(patch);
                crate::ui::diff_view::trim_diff_word_changes(&mut parsed);
                DiffState::new(parsed)
            })
            .unwrap_or_else(|| DiffState::new(Vec::new()));

        self.environment = demo.environment;
        self.auth_session = demo.auth_session;
        self.auth_access = demo.auth_access;
        self.peer_links = demo.peer_links;
        self.providers = demo.providers.into();
        self.projects = demo.projects.into();
        self.scratch_workspace_root = Some("~/scratch".to_owned());
        self.threads = demo.threads.into();
        self.archived_threads.clear();
        self.timelines = demo
            .timelines
            .into_iter()
            .map(|(id, items)| (id, items.into()))
            .collect();
        self.thread_diffs = demo.thread_diffs;
        self.diff_state = initial_diff;
        self.diff_thread = selected_thread.clone();
        self.diff_dirty = false;
        self.selected_thread = selected_thread;
        self.file_entries = demo.files;
        self.selected_file = initial_file;
        self.list_demo_folders();
        self.file_editor = TextEdit::new("");
        self.selected_file_contents = initial_file_contents;
        self.demo_file_contents = demo.file_contents;
        self.pull_requests = demo.pull_requests.into();
        self.pr_viewers.clear();
        self.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
        self.issue_details = demo
            .issue_details
            .into_iter()
            .map(|detail| (issue_detail::issue_key(&detail.summary), detail))
            .collect();
        self.issues = demo.issues.into();
        self.workflows = demo.workflows;
        self.workflows_feed = FeedState::Ready;
        self.scheduled_tasks = demo.scheduled_tasks;
        self.scheduled_tasks_feed = FeedState::Ready;
        self.usage_summary = std::sync::Arc::new(demo.usage_summary);
        self.persisted.usage_quota_cleared_days = [
            "2026-12-13",
            "2026-12-14",
            "2026-12-15",
            "2026-12-16",
            "2026-12-17",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        self.seed_demo_limit_history();
        self.vcs_status = Some(demo.vcs_status);
        self.vcs_refs = demo.vcs_refs;
        self.terminal_vt.sync_theme(self.is_dark_theme());
        self.terminal_vt.reset();
        let demo_vt = demo.terminal_history.replace('\n', "\r\n");
        let _ = self.terminal_vt.feed(demo_vt.as_bytes());
        self.terminal_status = "running".to_owned();
        self.expanded_commands.insert("it-3".to_owned());
        self.shown_workspace = ActiveWorkspace {
            thread: self.selected_thread.clone(),
            cwd: self.active_workspace_cwd(),
        };
        self.active_tab = WorkspaceTab::Chat;
    }

    #[cfg(test)]
    pub fn new_with_fixtures() -> Self {
        let mut s = Self::new(false);
        s.load_preview_fixtures();
        s
    }

    /// UI permission gate mirroring `permissionAtom` (server remains authoritative).
    pub fn can(&self, scope: &str) -> bool {
        if !self.connection.is_live() {
            return self.bridge.is_none();
        }
        if self.auth_session.unknown {
            return false;
        }
        if !self.auth_session.authenticated {
            return true;
        }
        self.auth_session.grants_scope(scope)
    }

    pub(super) fn is_loopback_origin(url: &str) -> bool {
        url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(crate::protocol::is_loopback_host))
            .unwrap_or(false)
    }

    /// Environment-scoped storage key for unsent drafts, attachment files, and cached thread pages.
    /// - T3 Connect (both Relay and learned LAN/Tailscale routes) binds to `{env_id}@connect:{acct}`
    ///   so route upgrades preserve drafts while different cloud accounts remain strictly isolated.
    /// - Loopback binds to `{env_id}` (ports rotate across restarts).
    /// - Remote direct/SSH binds to its verified origin (or, for a learned route borrowing a parent
    ///   route's credentials, its parent manual route's origin) so route upgrades share drafts while
    ///   unrelated untrusted origins advertising the same `environment_id` never inherit drafts.
    pub(super) fn draft_server_key(&self) -> Option<String> {
        Self::server_scope_key(
            &self.persisted,
            &self.environment.environment_id,
            self.connected_via_t3_connect,
            self.active_ssh_tunnel.as_ref(),
            &self.connection,
        )
    }

    /// `draft_server_key` for any server, so one followed in the background gets the same key it
    /// has while it is the open one.
    pub(super) fn server_scope_key(
        persisted: &PersistedState,
        env_id: &str,
        via_t3_connect: bool,
        ssh_tunnel: Option<&crate::ssh::ActiveSshTunnelInfo>,
        connection: &ConnectionState,
    ) -> Option<String> {
        let env_id = env_id.trim();
        if env_id.is_empty() {
            return None;
        }
        if via_t3_connect {
            return Some(Self::connect_scope_key(persisted, env_id));
        }
        if let Some(tunnel) = ssh_tunnel {
            return Some(ssh_scope_key(
                env_id,
                &tunnel.destination,
                tunnel.ssh_port,
                tunnel.remote_port,
            ));
        }
        match connection {
            ConnectionState::Connected { base_url, .. } | ConnectionState::Connecting(base_url) => {
                Some(Self::direct_scope_key(persisted, env_id, base_url))
            }
            _ => Some(env_id.to_owned()),
        }
    }

    fn connect_scope_key(persisted: &PersistedState, env_id: &str) -> String {
        let acct = persisted
            .cloud_account
            .as_ref()
            .filter(|a| a.is_signed_in())
            .map(|a| a.account_id.as_str())
            .filter(|id| !id.is_empty())
            .unwrap_or("unknown");
        format!("{env_id}@connect:{acct}")
    }

    fn direct_scope_key(persisted: &PersistedState, env_id: &str, url: &str) -> String {
        if Self::is_loopback_origin(url) {
            return env_id.to_owned();
        }
        // If connected over a learned route borrowing another manual route's token, anchor to
        // the parent route's verified origin so upgrading/failing over preserves drafts without
        // relaxing cross-origin isolation for unrelated servers.
        let norm = env_catalog::normalize_origin(url)
            .unwrap_or_else(|| url.trim_end_matches('/').to_owned());
        let parent_url = persisted
            .catalog_entry(env_id)
            .and_then(|cat| {
                let matched = cat.routes.iter().find(|r| {
                    r.learned
                        && r.base_url
                            .as_deref()
                            .and_then(env_catalog::normalize_origin)
                            .as_deref()
                            == Some(norm.as_str())
                })?;
                let crate::storage::RouteAuth::Bearer {
                    shared_from_route_id: Some(parent_id),
                    ..
                } = &matched.auth
                else {
                    return None;
                };
                cat.routes
                    .iter()
                    .find(|r| r.id == *parent_id)
                    .and_then(|r| r.base_url.as_deref())
            });
        format!("{env_id}@direct:{}", parent_url.unwrap_or(url).trim_end_matches('/'))
    }

    /// Every key `env_id` can have over the ways to it that are saved. Empty when none is.
    pub(super) fn saved_scope_keys(persisted: &PersistedState, env_id: &str) -> Vec<String> {
        let mut keys = Vec::new();
        if env_id.is_empty() {
            return keys;
        }
        let ssh_key = |ssh: &crate::storage::SavedSshTarget| {
            ssh_scope_key(env_id, &ssh_destination(ssh), ssh.ssh_port, ssh.remote_port)
        };
        let catalog = persisted.environment_catalog.iter().filter(|c| c.environment_id == env_id);
        for route in catalog.flat_map(|c| &c.routes) {
            if route.kind == crate::storage::RouteKind::Relay
                || matches!(route.auth, crate::storage::RouteAuth::T3Connect)
            {
                keys.push(Self::connect_scope_key(persisted, env_id));
            } else if let Some(ssh) = route.ssh_target.as_ref() {
                keys.push(ssh_key(ssh));
            } else if let Some(url) = route.base_url.as_deref() {
                keys.push(Self::direct_scope_key(persisted, env_id, url));
            }
        }
        for saved in persisted.saved_environments.iter().filter(|e| e.id == env_id) {
            keys.push(Self::direct_scope_key(persisted, env_id, &saved.base_url));
        }
        for ssh in &persisted.saved_ssh_targets {
            if ssh.environment_id.as_deref() == Some(env_id) {
                keys.push(ssh_key(ssh));
            }
        }
        if persisted.opened_connect_servers.contains_key(env_id)
            || persisted.last_connect_environment_id.as_deref() == Some(env_id)
        {
            keys.push(Self::connect_scope_key(persisted, env_id));
        }
        keys.sort();
        keys.dedup();
        keys
    }

    pub(super) fn legacy_draft_server_key(&self) -> Option<String> {
        None
    }

    /// Has r3's own theme, and any other that can be either, be dark or light, or follow the
    /// system. One that is only dark or only light stays as it is.
    pub fn set_theme_override(&mut self, override_dark: Option<bool>) {
        self.persisted.left_theme = None;
        self.show_dark(override_dark);
    }

    /// Sends `cmd` to the background worker when connected to a live server.
    /// Returns `true` if the command was dispatched.
    pub(super) fn send_live(&self, cmd: ClientCommand) -> bool {
        if self.connection.is_live()
            && let Some(bridge) = self.bridge.as_ref()
        {
            bridge.send(cmd);
            return true;
        }
        false
    }

    /// Sends `cmd` to the background worker when connected and `thread_id` is a server-side
    /// thread (not an unlaunched local draft). Returns `true` if dispatched.
    pub(super) fn send_live_for_thread(&self, thread_id: &str, cmd: ClientCommand) -> bool {
        if !self.draft_threads.contains(thread_id) {
            self.send_live(cmd)
        } else {
            false
        }
    }

    /// Saves `self.persisted` to disk when running with a live bridge (skipped in demo/test mode).
    pub(super) fn save_persisted(&self) {
        if self.bridge.is_some() {
            self.thread_changes.on_disk.set(!self.persisted.queued_thread_changes.is_empty());
            save_state(&self.persisted);
        }
    }

    /// Removes all local-draft metadata (`draft_threads`, worktree, base ref, PR link) for
    /// `thread_id`. Returns `true` if `thread_id` was in `draft_threads`.
    pub(super) fn clear_draft_thread_meta(&mut self, thread_id: &str) -> bool {
        let was_draft = self.draft_threads.remove(thread_id);
        self.draft_thread_worktree.remove(thread_id);
        self.draft_thread_base_ref.remove(thread_id);
        self.draft_thread_pr_links.remove(thread_id);
        was_draft
    }

    /// Restores the saved scroll anchor (or offset fallback) for `thread_id`, or snaps cleanly to
    /// the bottom if none was saved or the user was already at the bottom.
    pub(super) fn restore_thread_scroll(&mut self, thread_id: &str) {
        let saved = self.thread_scroll_positions.borrow().get(thread_id).cloned();
        match saved {
            Some(s) if !s.at_bottom => {
                self.timeline_at_bottom = false;
                self.timeline_away_from_bottom = (s.max_y - s.offset_y) > 120.0;
                self.pending_restore_scroll = Some(PendingThreadScrollRestore {
                    thread_id: thread_id.to_owned(),
                    offset_y: s.offset_y,
                    anchors: s.anchors,
                });
                self.pending_scroll_to_bottom_instant = false;
            }
            _ => {
                self.timeline_at_bottom = true;
                self.timeline_away_from_bottom = false;
                self.pending_restore_scroll = None;
                self.pending_scroll_to_bottom_instant = true;
            }
        }
        self.pending_scroll_to_bottom = false;
        *self.scroll_bottom_glide_guard.borrow_mut() = None;
        *self.scroll_restore_guard.borrow_mut() = Some(thread_id.to_owned());
    }

    /// Marks the active thread as anchored at the bottom and arms `scroll_bottom_glide_guard`
    /// so an in-flight programmatic glide never persists a mid-glide `at_bottom: false` offset
    /// if the user switches threads before the glide settles.
    pub(crate) fn arm_timeline_bottom_glide(&mut self) {
        self.timeline_away_from_bottom = false;
        self.timeline_at_bottom = true;
        self.pending_restore_scroll = None;
        self.pending_scroll_to_bottom_instant = false;
        *self.scroll_restore_guard.borrow_mut() = None;
        if let Some(tid) = self.selected_thread.clone().filter(|t| !t.is_empty()) {
            let mut map = self.thread_scroll_positions.borrow_mut();
            if let Some(entry) = map.get_mut(&tid) {
                entry.offset_y = entry.max_y;
                entry.at_bottom = true;
                entry.anchors.clear();
            }
            *self.scroll_bottom_glide_guard.borrow_mut() = Some(tid);
        } else {
            *self.scroll_bottom_glide_guard.borrow_mut() = None;
        }
    }

    /// Schedules a smooth programmatic glide to the bottom of the active thread on the next
    /// layout effect pass (for state-only callers without a `Tx`).
    pub(crate) fn queue_timeline_scroll_to_bottom(&mut self) {
        self.arm_timeline_bottom_glide();
        self.pending_scroll_to_bottom = true;
    }

    /// Immediately starts a smooth programmatic glide to the bottom of the active thread on `tx`,
    /// clearing any duplicate `pending_scroll_to_bottom` flag so the next `poll()` never snaps
    /// the glide mid-flight.
    pub(crate) fn request_timeline_scroll_to_bottom(&mut self, tx: &mut rune::Tx) {
        self.arm_timeline_bottom_glide();
        self.pending_scroll_to_bottom = false;
        tx.scroll_to_bottom(self.active_timeline_scroll_key());
    }

    /// Applies an authoritative bounded timeline snapshot into live `AppState` while preserving
    /// any pending optimistic `local-*` user messages and any previously loaded earlier history
    /// pages. Returns `true` when the resulting timeline is non-empty.
    pub(super) fn apply_timeline_snapshot(
        &mut self,
        thread_id: &str,
        mut items: Vec<TimelineItem>,
        run_ids: HashMap<String, String>,
        history_cursor: Option<String>,
        has_more_history: bool,
    ) -> bool {
        // Preserve any optimistic `local-{msg_id}` user message not yet echoed in this
        // snapshot so a concurrent load never erases a prompt the user just sent.
        if let Some(existing) = self.timelines.get(thread_id) {
            let pending_locals: Vec<TimelineItem> = existing
                .iter()
                .filter(|it| it.id().starts_with("local-"))
                .filter(|local_it| match local_it {
                    TimelineItem::UserMessage {
                        message_id, text, ..
                    } => !items.iter().any(|inc| {
                        matches!(
                            inc,
                            TimelineItem::UserMessage {
                                message_id: inc_mid,
                                text: inc_text,
                                ..
                            } if (!message_id.is_empty() && inc_mid == message_id)
                                || inc_text == text
                        )
                    }),
                    _ => false,
                })
                .cloned()
                .collect();
            items.extend(pending_locals);
        }
        let prev_history = self.thread_history.get(thread_id).cloned();
        let preserve_earlier = prev_history
            .as_ref()
            .is_some_and(|h| h.loaded_earlier_pages > 0)
            && has_more_history;

        let merged_prefix: Option<Vec<TimelineItem>> = if preserve_earlier
            && let Some(existing) = self.timelines.get(thread_id)
            && !existing.is_empty()
        {
            let incoming_ids: HashSet<&str> = items.iter().map(TimelineItem::id).collect();
            items
                .iter()
                .find_map(|inc| existing.iter().position(|it| it.id() == inc.id()))
                .map(|pos| {
                    existing[..pos]
                        .iter()
                        .filter(|it| !incoming_ids.contains(it.id()))
                        .cloned()
                        .collect()
                })
        } else {
            None
        };
        if let Some(mut merged) = merged_prefix {
            merged.extend(items);
            self.timelines.insert(thread_id.to_owned(), merged);
            self.timeline_run_ids
                .entry(thread_id.to_owned())
                .or_default()
                .extend(run_ids);
            if let Some(mut kept) = prev_history {
                kept.loading = false;
                self.thread_history.insert(thread_id.to_owned(), kept);
            }
        } else {
            self.timelines.insert(thread_id.to_owned(), items);
            self.timeline_run_ids.insert(thread_id.to_owned(), run_ids);
            self.thread_history.insert(
                thread_id.to_owned(),
                ThreadHistoryState {
                    has_more: has_more_history && history_cursor.is_some(),
                    cursor: history_cursor,
                    ..ThreadHistoryState::default()
                },
            );
        }
        self.touch_timeline_lru(thread_id);
        self.prune_timelines();
        self.prune_answer_drafts(thread_id);
        if let Some(subs) = self.thread_subagents.get(thread_id).cloned()
            && let Some(tl) = self.timelines.get_mut(thread_id)
        {
            crate::protocol::reconcile_subagent_items(tl, &subs);
        }
        let has_items = self
            .timelines
            .get(thread_id)
            .is_some_and(|tl| !tl.is_empty());
        if has_items {
            let env_id = self.environment.environment_id.clone();
            self.record_thread_takeaway_from_env_slice(&env_id, thread_id);
        }
        has_items
    }

    /// Moves pre-extracted timeline items, run IDs, history pagination, queued runs, active run,
    /// run stops, and steered message IDs from a compact `CachedThreadPage` into live thread state.
    /// Returns `true` when the hydrated timeline is non-empty.
    pub(super) fn hydrate_cached_page(
        &mut self,
        thread_id: &str,
        page: Arc<CachedThreadPage>,
    ) -> bool {
        let page = Arc::try_unwrap(page).unwrap_or_else(|arc| (*arc).clone());
        let CachedThreadPage {
            items,
            run_ids,
            history_cursor,
            has_more_history,
            queued_runs,
            active_run_id,
            run_stops,
            steered_message_ids,
            shell_hint,
            subagents,
            ..
        } = page;
        self.upsert_projection_meta(thread_id, shell_hint.map(|s| *s), subagents);
        let has_items = self.apply_timeline_snapshot(
            thread_id,
            items,
            run_ids,
            history_cursor,
            has_more_history,
        );
        if queued_runs.is_empty() {
            self.queued_runs.remove(thread_id);
        } else {
            self.queued_runs.insert(thread_id.to_owned(), queued_runs);
        }
        if let Some(ar) = active_run_id {
            self.active_run_ids.insert(thread_id.to_owned(), ar);
        } else {
            self.active_run_ids.remove(thread_id);
        }
        self.set_run_stops(thread_id, run_stops);
        for id in steered_message_ids {
            self.steered_message_ids.insert(id);
        }
        has_items
    }

    /// Subscribes a side chat, subagent, or popout thread using an incremental `afterSequence`
    /// cursor only when `AppState` holds a hydrated timeline (and never when `force_snapshot`
    /// requests a full reload).
    pub(super) fn subscribe_side_thread(&mut self, thread_id: &str, force_snapshot: bool) -> bool {
        if !self.connection.is_live() || self.draft_threads.contains(thread_id) {
            return false;
        }
        let after_sequence = if force_snapshot {
            self.thread_sequences.remove(thread_id);
            None
        } else {
            self.try_hydrate_thread_from_cache(thread_id).or_else(|| {
                self.timelines
                    .contains_key(thread_id)
                    .then(|| self.thread_sequences.get(thread_id).copied())
                    .flatten()
            })
        };
        if self.timelines.contains_key(thread_id) {
            self.touch_timeline_lru(thread_id);
            self.prune_timelines();
            self.prefetch_thread_media(thread_id);
            self.ensure_scheduled_tasks_for_timeline(thread_id);
        }
        let needs_loading = force_snapshot || !self.timelines.contains_key(thread_id);
        let sent = self.send_live(ClientCommand::SubscribeSideThread {
            thread_id: thread_id.to_owned(),
            after_sequence,
        });
        if sent && needs_loading {
            self.loading_threads.insert(thread_id.to_owned());
        }
        sent
    }

    pub(super) fn touch_timeline_lru(&mut self, thread_id: &str) {
        self.timeline_lru.retain(|id| id != thread_id);
        self.timeline_lru.push_back(thread_id.to_owned());
    }

    pub(super) fn prune_timelines(&mut self) {
        self.prune_timelines_to_cap(24);
    }

    /// Whether a live side subscription for `thread_id` is still needed by a popout window,
    /// visible Master surface, or right-panel Side Chat / Subagent tab.
    pub(super) fn keeps_side_thread_subscription(&self, thread_id: &str) -> bool {
        self.popout_threads.contains_key(thread_id)
            || (self.is_master_surface_visible() && self.is_master_thread(thread_id))
            || self.right_panel_by_thread.values().any(|st| {
                st.surfaces.iter().any(|sf| {
                    matches!(
                        &sf.kind,
                        RightPanelSurfaceKind::SideChat { thread_id: stid, .. }
                            | RightPanelSurfaceKind::Subagent { thread_id: stid, .. }
                            if stid == thread_id
                    )
                })
            })
    }

    pub(super) fn prune_timelines_to_cap(&mut self, max_hydrated: usize) {
        if self.timelines.len() <= max_hydrated {
            return;
        }
        let mut pinned: HashSet<String> = HashSet::new();
        if let Some(tid) = self.selected_thread.as_ref() {
            pinned.insert(tid.clone());
            if let Some(panel) = self.right_panel_by_thread.get(tid) {
                for surface in &panel.surfaces {
                    match &surface.kind {
                        RightPanelSurfaceKind::SideChat { thread_id: stid, .. }
                        | RightPanelSurfaceKind::Subagent { thread_id: stid, .. } => {
                            pinned.insert(stid.clone());
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(rp_tid) = self.active_right_panel_thread_id() {
            pinned.insert(rp_tid.to_owned());
        }
        if let Some(master_tid) = self.master_thread_id() {
            pinned.insert(master_tid.to_owned());
        }
        pinned.extend(self.popout_threads.keys().cloned());
        pinned.extend(self.draft_threads.iter().cloned());
        pinned.extend(self.in_flight_launches.keys().cloned());
        pinned.extend(self.optimistic_running_threads.keys().cloned());
        pinned.extend(self.loading_threads.iter().cloned());
        for t in &self.threads {
            if t.is_working_or_waiting() {
                pinned.insert(t.id.clone());
            }
        }
        let mut evicted: Vec<String> = Vec::new();
        let mut idx = 0;
        while self.timelines.len() > max_hydrated && idx < self.timeline_lru.len() {
            if pinned.contains(&self.timeline_lru[idx]) {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.timeline_lru.remove(idx) {
                let env_id = self.environment.environment_id.clone();
                self.record_thread_takeaway_from_env_slice(&env_id, &evict);
                self.timelines.remove(&evict);
                self.timeline_run_ids.remove(&evict);
                self.thread_history.remove(&evict);
                self.thread_subagents.remove(&evict);
                self.background_side_sub_threads.remove(&evict);
                if !self.cached_thread_pages.contains_key(&evict) {
                    self.thread_sequences.remove(&evict);
                    self.focused_stale_timelines.remove(&evict);
                    self.focused_stale_idle_due.remove(&evict);
                }
                evicted.push(evict);
            }
        }
        if self.connection.is_live() {
            for evict in evicted {
                if !self.keeps_side_thread_subscription(&evict) {
                    self.send_live(ClientCommand::UnsubscribeSideThread(evict));
                }
            }
        }
    }

    pub(super) fn cache_thread_diff(&mut self, thread_id: String, diff: String) {
        const MAX_CACHED_THREAD_DIFFS: usize = 6;
        const MAX_CACHED_THREAD_DIFF_BYTES: usize = 16 * 1024 * 1024;

        self.thread_diff_order.retain(|id| id != &thread_id);
        self.thread_diff_order.push_back(thread_id.clone());
        self.thread_diffs.insert(thread_id.clone(), diff);

        let mut total_bytes: usize = self.thread_diffs.values().map(String::len).sum();
        let mut idx = 0;
        while (self.thread_diffs.len() > MAX_CACHED_THREAD_DIFFS
            || (total_bytes > MAX_CACHED_THREAD_DIFF_BYTES && self.thread_diffs.len() > 1))
            && idx < self.thread_diff_order.len()
        {
            let cand = &self.thread_diff_order[idx];
            if cand == &thread_id || self.selected_thread.as_deref() == Some(cand.as_str()) {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.thread_diff_order.remove(idx)
                && let Some(removed) = self.thread_diffs.remove(&evict)
            {
                total_bytes = total_bytes.saturating_sub(removed.len());
            }
        }
    }

    pub(super) fn cache_scoped_diff(&mut self, scope: DiffScope, patch: String) {
        const MAX_CACHED_SCOPED_DIFFS: usize = 6;
        const MAX_CACHED_SCOPED_DIFF_BYTES: usize = 16 * 1024 * 1024;

        self.scoped_diff_order.retain(|s| s != &scope);
        self.scoped_diff_order.push_back(scope.clone());
        self.scoped_diffs.insert(scope.clone(), patch);

        let mut total_bytes: usize = self.scoped_diffs.values().map(String::len).sum();
        let mut idx = 0;
        while (self.scoped_diffs.len() > MAX_CACHED_SCOPED_DIFFS
            || (total_bytes > MAX_CACHED_SCOPED_DIFF_BYTES && self.scoped_diffs.len() > 1))
            && idx < self.scoped_diff_order.len()
        {
            let cand = &self.scoped_diff_order[idx];
            if cand == &scope || cand == &self.diff_scope {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.scoped_diff_order.remove(idx)
                && let Some(removed) = self.scoped_diffs.remove(&evict)
            {
                total_bytes = total_bytes.saturating_sub(removed.len());
            }
        }
    }

    pub(super) fn store_cached_thread_page(
        &mut self,
        thread_id: String,
        page: Arc<CachedThreadPage>,
    ) {
        let env_id = self.environment.environment_id.clone();
        if !env_id.is_empty() {
            self.record_thread_takeaway_from_items(
                &env_id,
                &thread_id,
                &page.items,
                page.shell_hint.as_deref(),
            );
        }
        self.cached_thread_page_order.retain(|id| id != &thread_id);
        self.cached_thread_page_order.push_back(thread_id.clone());
        self.cached_thread_pages.insert(thread_id, page);
        while self.cached_thread_pages.len() > MAX_CACHED_THREAD_PAGES {
            let Some(oldest) = self.cached_thread_page_order.pop_front() else {
                break;
            };
            if !env_id.is_empty()
                && let Some(evicted) = self.cached_thread_pages.get(&oldest).cloned()
            {
                self.record_thread_takeaway_from_items(
                    &env_id,
                    &oldest,
                    &evicted.items,
                    evicted.shell_hint.as_deref(),
                );
            }
            self.cached_thread_pages.remove(&oldest);
            if !self.timelines.contains_key(&oldest) {
                self.thread_sequences.remove(&oldest);
            }
        }
    }

    pub(super) fn remove_cached_thread_page(
        &mut self,
        thread_id: &str,
    ) -> Option<Arc<CachedThreadPage>> {
        self.cached_thread_page_order.retain(|id| id != thread_id);
        self.cached_thread_pages.remove(thread_id)
    }

    pub(super) fn cache_pr_link_preview(&mut self, key: String, preview: PullRequestPreview) {
        const MAX_PR_LINK_PREVIEWS: usize = 128;
        self.pr_link_preview_order.retain(|k| k != &key);
        self.pr_link_preview_order.push_back(key.clone());
        self.pr_link_previews.insert(key, preview);
        while self.pr_link_previews.len() > MAX_PR_LINK_PREVIEWS {
            let Some(oldest) = self.pr_link_preview_order.pop_front() else {
                break;
            };
            self.pr_link_previews.remove(&oldest);
        }
    }

    pub(super) fn note_pr_link_preview_failed(&mut self, key: String) {
        const MAX_FAILED: usize = 128;
        if self.pr_link_preview_failed.len() >= MAX_FAILED {
            self.pr_link_preview_failed.clear();
        }
        self.pr_link_preview_failed.insert(key);
    }

    /// Resets per-connection server and workspace state shared by `disconnect_from_server`
    /// (`same_environment = false`) and `ClientEvent::Connected`.
    pub(super) fn reset_server_session_state(&mut self, same_environment: bool) {
        self.clear_error_banner();
        self.clear_notice_banner();
        self.pending_identity_mismatch = None;
        self.last_created_pairing = None;
        if !same_environment {
            // Keep drafts through a failed switch. Only the new server's arrival
            // makes the previous server's attachments and references unusable.
            self.forget_server_drafts();
            self.prompt_history.clear();
            self.prompt_history_cursor = None;
            self.prompt_history_saved_draft.clear();
            self.attachment_previews.clear();
            self.attachment_preview_order.clear();
            self.attachment_raw_bytes.clear();
            self.attachment_raw_order.clear();
            self.html_views.clear();
            self.html_view_order.clear();
            self.image_lightbox = None;
            self.bump_panel_net_rev();
            self.alerts.forget_threads_but(&self.thread_ids_elsewhere());
            self.terminals = Terminals::default();
            *self.browser = Browser::default();
            self.custom_snooze = None;
            self.master_feed.snooze_menu_target = None;
            self.master_feed.context_menu_target = None;
            self.snooze_announced_wakes.clear();
            self.new_group_dialog = None;
            if self.active_modal == ActiveModal::NewGroup {
                self.active_modal = ActiveModal::None;
            }
            self.guest_share_urls.clear();
            self.revoking_guest_shares.clear();
            self.pending_guest_share = None;
            self.steered_message_ids.clear();
            self.pr_link_previews.clear();
            self.pr_link_preview_order.clear();
            self.pr_link_preview_in_flight.clear();
            self.pr_link_preview_failed.clear();
            self.issue_detail_order.clear();
            self.expanded_commands.clear();
            self.commands_read_live.clear();
            self.expanded_command_outputs.clear();
            self.expanded_work_groups.clear();
            self.expanded_side_chat_parents.clear();
            self.expanded_reasoning.clear();
            self.expanded_todos.clear();
            self.expanded_automation_messages.clear();
            self.pending_open_scheduled_task = None;
            self.code_block_wrap_overrides.clear();
            self.observed_completed_at.clear();
            self.thread_completed_unseen.clear();
            self.panel_access.reset_server_jobs();
            for (_, handle) in self.popout_threads.drain() {
                if !handle.is_closed() {
                    handle.close();
                }
            }
            self.focused_popout_windows.clear();
        }
        self.requested_asset_previews.clear();
        self.requested_html_artifacts.clear();
        self.media_prefetched_rev.clear();
        self.lose_browser_page();
        self.scoped_project_id = None;
        self.project_scope_menu_open = false;
        self.archived_threads.clear();
        self.timelines.clear();
        self.timeline_lru.clear();
        self.timeline_run_ids.clear();
        self.thread_subagents.clear();
        self.thread_history.clear();
        self.queued_runs.clear();
        self.active_run_ids.clear();
        self.worktree_setups.clear();
        self.prompt_suggestions.clear();
        self.dismissed_prompt_suggestions.clear();
        self.prompt_suggestion_subscribed_thread = None;
        self.mermaid_source_blocks.clear();
        self.wrapped_history = None;
        self.wrapped_loading = false;
        self.wrapped_error = None;
        self.loading_threads.clear();
        self.forget_item_details();
        self.run_stops.clear();
        self.force_stopping.clear();
        self.host_pressure = None;
        self.host_resources.reset();
        self.host_pressure_popover_open = false;
        self.close_notifications_tray();
        self.seen_thread_runs.clear();
        self.cached_thread_pages.clear();
        self.cached_thread_page_order.clear();
        self.thread_sequences.clear();
        self.background_side_sub_threads.clear();
        self.in_flight_idle_prefetches.clear();
        self.focused_stale_timelines.clear();
        self.focused_stale_idle_due.clear();
        let reset_env = self.environment.environment_id.clone();
        self.clear_master_prefetches_for_env(&reset_env);
        self.thread_hover_prefetch_pending = None;
        self.thread_hover_prefetch_env = None;
        self.thread_hover_prefetch_source = ThreadHoverPrefetchSource::Sidebar;
        self.thread_hover_prefetch_at = None;
        self.initial_inbox_prewarmed_env = None;
        self.reset_runtime_requests();
        self.thread_scroll_positions.borrow_mut().clear();
        self.pending_restore_scroll = None;
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_to_bottom_instant = false;
        *self.scroll_restore_guard.borrow_mut() = None;
        *self.scroll_bottom_glide_guard.borrow_mut() = None;
        self.thread_diffs.clear();
        self.thread_diff_order.clear();
        self.reset_panel_searches();
        if self.file_entries.capacity() > 1024 {
            self.file_entries = Vec::new();
        } else {
            self.file_entries.clear();
        }
        self.file_entries_cwd = None;
        self.file_index_requested = None;
        self.file_tree = WorkspaceTree::default();
        if same_environment {
            self.set_file_edit_aside();
            self.cancel_in_flight_workspace_snapshots();
        } else {
            self.forget_task_edits();
            self.clear_sidebar_group_history();
            self.reset_sidebar_search();
            self.reset_palette_thread_search_state(true);
            self.failed_launch_drafts.clear();
            self.forget_workspaces();
            self.forget_pull_request_views();
            self.forget_issue_details();
            self.reset_workspace_snapshots();
        }
        self.close_workspace_file();
        self.clear_file_search_results();
        self.vcs_status = None;
        self.vcs_error = None;
        self.vcs_in_flight.clear();
        self.vcs_refs.clear();
        self.diff_load = DiffLoad::Settled;
        self.pull_requests.clear();
        self.issues.clear();
        self.pr_last_refreshed_at = None;
        self.pr_done_last_refreshed_at = None;
        self.prs_loaded_once = false;
        self.issue_last_refreshed_at = None;
        self.issues_loaded_once = false;
        self.issue_detail_loaded_at.clear();
        self.pr_hover_prefetch_pending = None;
        self.pr_hover_prefetch_at = None;
        self.reset_pr_refreshes();
        self.pr_follow = Default::default();
        self.reset_automations(same_environment);
        if same_environment {
            self.reset_recaps_on_reconnect();
        } else {
            self.reset_recaps();
        }
        self.reset_usage();
        self.auth_access = AuthAccessSnapshot::default();
        self.peer_links.clear();
        self.peer_links_loading = false;
        self.peer_links_error = None;
        self.guest_shares.clear();
        self.guest_shares_loading = false;
        self.guest_shares_error = None;
        self.older_settled = None;
        self.older_settled_loading = false;
        self.older_settled_exhausted = false;
        self.older_settled_error = None;
        self.older_settled_cursor = None;
        self.older_settled_cursor_scope = None;
        self.thread_handoff_dialog = None;
        self.adopting_handoff_threads.clear();
        self.cancelling_handoff_threads.clear();
        self.fast_worktree_checkout = false;
        self.server_settings = crate::protocol::ServerRuntimeSettings::default();
        self.confirmed_server_settings = None;
        self.updating_providers.clear();
        self.provider_auth_states.clear();
        self.provider_auth_busy.clear();
        self.opened_provider_auth_flows.clear();
        self.latest_server_release = None;
        self.server_release_checking = false;
        self.server_updating = false;
        self.storage_cleanup_running = false;
        self.last_storage_cleanup = None;
        self.db_storage = None;
        self.db_storage_loading = false;
        self.confirming_db_reclaim = false;
        self.db_reclaiming = false;
        self.thread_agent_tools.clear();
        self.thread_agent_tools_loading.clear();
        self.thread_agent_tools_reload_pending.clear();
        self.thread_tool_overrides_saving.clear();
        self.reset_thread_find_server_state();
        self.direct_endpoints.clear();
        self.remote_open_targets.clear();
        if !same_environment {
            self.active_route_id = None;
            self.refused_route_ids.clear();
        }
        self.rebuild_diff_state();
    }

    /// Clears local T3 Connect account, auth flow, and cached relay machine state, and persists
    /// the updated `PersistedState` when running with a live bridge.
    pub(super) fn clear_cloud_auth_state(&mut self) {
        self.cloud_busy = false;
        self.finish_refresh_spin(RefreshTarget::CloudEnvironments);
        self.cloud_auth_step = ClerkAuthStep::Idle;
        self.cloud_environments.clear();
        self.cloud_environments_error = None;
        self.host_cloud_link_busy = false;
        self.pending_connect_approval = None;
        self.persisted.cloud_account = None;
        self.persisted.last_connect_environment_id = None;
        self.persisted.last_connect_environment_label = None;
        self.persisted.cached_connect_sessions.clear();
        self.persisted.cached_cloud_environments.clear();
        self.persisted.opened_connect_servers.clear();
        env_catalog::prune_t3_connect_routes(&mut self.persisted.environment_catalog);
        // Rotate the device DPoP keypair on cloud sign-out so a subsequent account on this
        // device is not linkable via the previous account's thumbprint.
        if let Ok(fresh_key) = crate::t3_connect::DpopKeyPair::generate() {
            self.persisted.dpop_key_pkcs8 = Some(fresh_key.to_pkcs8_b64());
            self.dpop_key = Some(Arc::new(fresh_key));
        } else {
            self.persisted.dpop_key_pkcs8 = None;
            self.dpop_key = None;
        }
        self.save_persisted();
    }

    pub(super) fn show_dark(&mut self, override_dark: Option<bool>) {
        self.theme_override = override_dark;
        self.persisted.theme_override = override_dark;
        self.poll_appearance();
        self.save_persisted();
    }

    pub fn set_compact_chat(&mut self, compact: bool) {
        self.persisted.compact_chat = compact;
        self.save_persisted();
    }

    pub fn toggle_fold_background_updates(&mut self) {
        self.persisted.fold_background_updates = !self.persisted.fold_background_updates;
        self.save_persisted();
    }

    pub fn toggle_t3_connect_publish_activity(&mut self) {
        self.persisted.t3_connect_publish_activity = !self.persisted.t3_connect_publish_activity;
        self.save_persisted();
    }

    pub fn toggle_dictation_on_device_only(&mut self) {
        self.persisted.dictation_on_device_only = !self.persisted.dictation_on_device_only;
        self.save_persisted();
    }

    /// How new threads start. Drafts change it too, so the next thread starts like the last one.
    pub fn set_new_thread_worktree(&mut self, worktree: bool) {
        self.new_thread_worktree = worktree;
        self.persisted.new_thread_worktree = worktree;
        self.save_persisted();
    }

    pub fn set_new_thread_supervised(&mut self, supervised: bool) {
        self.new_thread_runtime_mode = new_thread_mode(supervised).to_owned();
        self.persisted.new_thread_supervised = supervised;
        self.save_persisted();
    }

    pub fn set_scheduled_tasks_allow_full_access(&mut self, allow: bool) {
        self.persisted.scheduled_tasks_allow_full_access = allow;
        self.save_persisted();
    }

    pub fn toggle_scheduled_tasks_allow_full_access(&mut self) {
        self.set_scheduled_tasks_allow_full_access(!self.persisted.scheduled_tasks_allow_full_access);
    }

    pub fn toggle_auto_connect_on_startup(&mut self) {
        self.persisted.auto_connect_on_startup = !self.persisted.auto_connect_on_startup;
        self.save_persisted();
    }

    pub fn start_refresh_spin(&mut self, target: RefreshTarget, track_in_flight: bool) {
        let entry = self.refresh_spins.entry(target).or_default();
        entry.spin_pending = true;
        entry.in_flight = track_in_flight;
        entry.in_flight_deadline = None;
    }

    pub fn finish_refresh_spin(&mut self, target: RefreshTarget) {
        if let Some(entry) = self.refresh_spins.get_mut(&target) {
            entry.in_flight = false;
            entry.in_flight_deadline = None;
        }
    }

    pub fn clear_in_flight_refresh_spins(&mut self) {
        for entry in self.refresh_spins.values_mut() {
            entry.in_flight = false;
            entry.in_flight_deadline = None;
        }
    }

    pub fn is_refresh_spinning(&self, target: RefreshTarget) -> bool {
        let tracked = self.refresh_spins.get(&target).is_some_and(|e| {
            e.in_flight || e.spin_pending || e.spin_until.is_some()
        });
        if tracked {
            return true;
        }
        match target {
            RefreshTarget::PrPage => {
                self.pr_page_invalidating
                    || self.pr_page_detail_refresh_key.is_some()
                    || (self.pr_refresh_expected_batches > 0
                        && self.pr_refresh_received_batches < self.pr_refresh_expected_batches)
                    || self.pooled_pull_requests_loading()
            }
            RefreshTarget::PrDetail => {
                self.pr_detail_invalidating
                    || self.active_pr_view.as_ref().is_some_and(|v| v.loading)
            }
            RefreshTarget::Files => self.file_tree.is_loading(),
            RefreshTarget::Usage => self.usage_loading,
            RefreshTarget::CloudEnvironments => self.cloud_busy,
            _ => false,
        }
    }

    pub fn poll_refresh_spins(&mut self, t: f64, tx: &mut rune::Tx) -> bool {
        let mut dirty = false;
        let mut next_wake_secs: Option<f64> = None;
        for entry in self.refresh_spins.values_mut() {
            if entry.spin_pending {
                entry.spin_pending = false;
                entry.spin_until = Some(t + 0.65);
                next_wake_secs = Some(next_wake_secs.map_or(0.66, |w| w.min(0.66)));
                dirty = true;
            }
            if let Some(until) = entry.spin_until {
                if t >= until {
                    entry.spin_until = None;
                    dirty = true;
                } else {
                    let rem = (until - t).clamp(0.016, 0.7);
                    next_wake_secs = Some(next_wake_secs.map_or(rem, |w| w.min(rem)));
                }
            }
            if entry.in_flight {
                match entry.in_flight_deadline {
                    None => {
                        entry.in_flight_deadline = Some(t + 15.0);
                        next_wake_secs = Some(next_wake_secs.map_or(15.0, |w| w.min(15.0)));
                    }
                    Some(deadline) if t >= deadline => {
                        entry.in_flight = false;
                        entry.in_flight_deadline = None;
                        dirty = true;
                    }
                    Some(deadline) => {
                        let rem = (deadline - t).clamp(0.05, 15.0);
                        next_wake_secs = Some(next_wake_secs.map_or(rem, |w| w.min(rem)));
                    }
                }
            }
        }
        self.refresh_spins
            .retain(|_, e| e.in_flight || e.spin_pending || e.spin_until.is_some());
        if let Some(secs) = next_wake_secs {
            tx.wake_after(Duration::from_secs_f64(secs));
        }
        dirty
    }

    pub fn set_image_waker(&mut self, waker: Waker) {
        self.window_waker = Some(waker.clone());
        self.image_cache = ImageCache::new(waker).with_default_limits(default_image_limits());
    }

    pub(super) fn touch_and_prune_html_views(&mut self, keep_id: &str) {
        self.html_view_order.retain(|id| id != keep_id);
        self.html_view_order.push_back(keep_id.to_owned());
        self.prune_html_views(Some(keep_id), 6, 32 * 1024 * 1024);
    }

    pub(super) fn prune_html_views(
        &mut self,
        keep_id: Option<&str>,
        max_unbacked: usize,
        max_bytes: usize,
    ) {
        let mut pinned: HashSet<&str> = HashSet::new();
        if let Some(id) = keep_id {
            pinned.insert(id);
        }
        let mut active_tids: Vec<&str> = self
            .selected_thread
            .iter()
            .chain(self.popout_threads.keys())
            .map(String::as_str)
            .collect();
        if let Some(rp_tid) = self.active_right_panel_thread_id() {
            active_tids.push(rp_tid);
        }
        for tid in active_tids {
            if let Some(items) = self.timelines.get(tid) {
                for item in items {
                    if let TimelineItem::HtmlArtifact { attachment_id, .. } = item {
                        pinned.insert(attachment_id.as_str());
                    }
                }
            }
        }

        let mut unbacked_count = 0usize;
        let mut unbacked_bytes = 0usize;
        let mut candidates: Vec<String> = Vec::new();
        for id in &self.html_view_order {
            if let Some(view) = self.html_views.get(id)
                && !view.slot.is_backed()
            {
                unbacked_count += 1;
                unbacked_bytes = unbacked_bytes
                    .saturating_add(view.loaded_html.as_ref().map_or(0, String::len));
                if !pinned.contains(id.as_str()) {
                    candidates.push(id.clone());
                }
            }
        }
        let mut evicted_any = false;
        for evict in candidates {
            if unbacked_count <= max_unbacked && unbacked_bytes <= max_bytes {
                break;
            }
            if let Some(view) = self.html_views.remove(&evict) {
                unbacked_count = unbacked_count.saturating_sub(1);
                unbacked_bytes = unbacked_bytes
                    .saturating_sub(view.loaded_html.as_ref().map_or(0, String::len));
                self.html_view_order.retain(|id| id != &evict);
                self.requested_html_artifacts.remove(&evict);
                evicted_any = true;
            }
        }
        if evicted_any {
            self.media_prefetched_rev.clear();
        }
    }

    /// Releases the retained Retina damage-copy GPU texture when the window goes off screen.
    pub fn handle_visibility(&mut self, visible: bool, tx: &mut rune::Tx) {
        self.window_visible = visible;
        if !visible {
            tx.release_damage_copy();
        }
    }

    /// Periodic sustained-active trim piggybacking on Rune's 30 s cadence while streaming or timers
    /// keep `on_rest` from firing.
    pub fn handle_active_trim(&mut self, _tx: &mut rune::Tx) -> bool {
        self.diff_state.trim_chunks_to_visible();
        if let Some(view) = self.active_pr_view.as_ref() {
            view.diff_state.trim_chunks_to_visible();
        }
        for view in self.cached_pr_views.values() {
            view.diff_state.trim_chunks_to_visible();
        }
        self.prune_timelines();
        self.item_details.prune_closed(128, 16 * 1024 * 1024);
        self.prune_html_views(None, 6, 32 * 1024 * 1024);
        false
    }

    /// Trims off-screen caches once the window rests (idle, hidden, minimized, or occluded).
    pub fn handle_rest(&mut self, _tx: &mut rune::Tx) -> bool {
        if self.is_diff_visible() {
            self.diff_state.trim_chunks_to_visible();
        } else {
            self.diff_state.rest();
        }
        if let Some(view) = self.active_pr_view.as_ref() {
            if self.is_active_pr_on_screen() {
                view.diff_state.trim_chunks_to_visible();
            } else {
                view.diff_state.rest();
            }
        }
        for view in self.cached_pr_views.values() {
            view.diff_state.rest();
        }
        self.prune_timelines();
        self.item_details.prune_closed(64, 8 * 1024 * 1024);
        self.prune_html_views(None, 2, 8 * 1024 * 1024);
        false
    }

    /// Aggressive memory-pressure sweep invoked on OS low-memory warnings (macOS GCD pressure).
    pub fn handle_memory_warning(&mut self, tx: &mut rune::Tx) -> bool {
        self.diff_state.rest();
        if let Some(view) = self.active_pr_view.as_ref() {
            view.diff_state.rest();
        }
        for view in self.cached_pr_views.values_mut() {
            view.evict_heavy_data();
        }
        // Keep only the active thread's diff and active diff scope.
        let keep_thread = self.selected_thread.clone();
        self.thread_diffs.retain(|tid, _| keep_thread.as_deref() == Some(tid.as_str()));
        self.thread_diff_order
            .retain(|tid| self.thread_diffs.contains_key(tid));
        let keep_scope = self.diff_scope.clone();
        self.scoped_diffs.retain(|scope, _| *scope == keep_scope);
        self.scoped_diff_order
            .retain(|scope| self.scoped_diffs.contains_key(scope));

        // Preserve lightweight Hub takeaways before sweeping heavy timelines and cached pages,
        // and clear `preview_prefetched` so rows lacking a cached takeaway can re-prefetch cleanly.
        self.snapshot_focus_takeaways_before_clear();
        self.master_feed.clear_all_preview_prefetched();

        // Drop all unpinned hydrated timelines, closed item details, and in-memory cached thread pages (still on disk).
        self.prune_timelines_to_cap(0);
        self.item_details.prune_closed(0, 0);
        self.cached_thread_pages.clear();
        self.cached_thread_page_order.clear();
        self.thread_sequences
            .retain(|tid, _| self.timelines.contains_key(tid));
        self.focused_stale_timelines
            .retain(|tid| self.timelines.contains_key(tid));
        self.focused_stale_idle_due
            .retain(|tid| self.timelines.contains_key(tid));

        // Drop unbacked off-screen HTML artifacts and non-essential preview/metadata caches.
        self.prune_html_views(None, 0, 0);
        self.attachment_raw_bytes.clear();
        self.attachment_raw_order.clear();
        self.pr_link_previews.clear();
        self.pr_link_preview_order.clear();
        self.pr_link_preview_failed.clear();
        self.recaps.clear_usage_cache();
        let open_issue = self.issue_view.as_ref().map(|v| v.key.clone());
        self.issue_details
            .retain(|k, _| open_issue.as_deref() == Some(k.as_str()));
        self.issue_detail_order
            .retain(|k| self.issue_details.contains_key(k));

        tx.request_cold_trim();
        false
    }

    /// Whether the app draws dark: as the theme does, or else what was picked in Settings, or else
    /// the system.
    pub fn is_dark_theme(&self) -> bool {
        let own = self.theme_override.unwrap_or_else(|| self.system_dark.get());
        crate::ui::custom::kit::is_dark(self.custom.look.spec.current_theme(), own)
    }

    /// Notes the system's appearance. Only a view can read it, so a change wakes the app for
    /// [`Self::poll_appearance`] to pass on.
    pub fn observe_system_dark(&self, dark: bool) {
        if self.system_dark.replace(dark) != dark
            && let Some(waker) = &self.window_waker
        {
            waker();
        }
    }

    /// Gives the terminal, which keeps its own colors, the current theme.
    pub fn poll_appearance(&mut self) -> bool {
        self.terminal_vt.sync_theme(self.is_dark_theme())
    }

    pub(super) fn schedule_banner_wake(&self, delay: Duration) {
        let target = Instant::now() + delay;
        let next = match self.pending_banner_wake.get() {
            Some(existing) if existing <= target => existing,
            _ => target,
        };
        self.pending_banner_wake.set(Some(next));
    }

    /// Rewrites noisy raw server/RPC errors (e.g. raw `thread:project:<uuid>:<uuid>` IDs)
    /// into crisp, human-readable messages.
    pub fn humanize_server_error(&self, raw: &str) -> String {
        let mut msg = raw.trim().to_owned();
        for prefix in [
            "RPC error: ",
            "OrchestratorDispatchError: ",
            "OrchestratorError: ",
            "Error: ",
        ] {
            if let Some(rest) = msg.strip_prefix(prefix) {
                msg = rest.trim().to_owned();
            }
        }
        let lower = msg.to_ascii_lowercase();
        if lower.contains("has an active turn") && lower.contains("provider selection") {
            return "Wait for the current turn to finish before switching providers.".to_owned();
        }
        if lower.contains("has an active turn") {
            return "Wait for the current turn to finish before retrying.".to_owned();
        }
        // Strip raw `Thread thread:...` UUID identifiers cleanly if present.
        if let Some(rest) = msg.strip_prefix("Thread thread:")
            && let Some(space_idx) = rest.find(' ')
        {
            let tid = format!("thread:{}", &rest[..space_idx]);
            let tail = &rest[space_idx..];
            if let Some(thr) = self.all_threads_iter().find(|t| t.id == tid)
                && !thr.title.trim().is_empty()
            {
                return format!("\"{}\"{tail}", thr.title.trim());
            }
            return format!("This thread{tail}");
        }
        msg
    }

    pub fn set_error_banner(&mut self, raw: impl Into<String>) {
        let msg = crate::protocol::redact_sensitive_text(&self.humanize_server_error(&raw.into()));
        self.error_banner = Some(msg);
        self.error_banner_stop_thread = None;
    }

    pub fn clear_error_banner(&mut self) {
        self.error_banner = None;
        self.error_banner_stop_thread = None;
    }

    pub fn toggle_thread_card_pr_group(&mut self, group_key: &str) {
        toggle_set(&mut self.thread_card_expanded_pr_groups, group_key);
    }

    /// Current Unix timestamp in milliseconds adjusted by the measured `serverTime - localTime`
    /// clock offset (so remote servers' `Working` elapsed timers stay aligned to the exact second).
    pub fn adjusted_epoch_ms(&self) -> i64 {
        let local_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        local_ms.saturating_add(self.server_clock_offset_ms.unwrap_or(0))
    }

    /// Stable whole-second wall clock for UI rendering & `memo(...)` keys within a frame.
    pub fn clock_now_secs(&self) -> i64 {
        if self.last_working_tick_sec > 0 {
            self.last_working_tick_sec
        } else {
            self.adjusted_epoch_ms().div_euclid(1000)
        }
    }

    pub(crate) fn working_timer_cache(&self) -> std::cell::Ref<'_, WorkingTimerCache> {
        let key = (
            self.threads.rev(),
            self.archived_threads.rev(),
            self.other_servers.rev(),
        );
        {
            let mut cache = self.working_timer_cache.borrow_mut();
            if cache.key != key {
                cache.key = key;
                cache.main.clear();
                for (idx, t) in self.threads.iter().enumerate() {
                    if !t.is_working_or_waiting() {
                        continue;
                    }
                    let start_secs = if t.is_waiting() {
                        t.waiting_started_secs()
                    } else {
                        t.working_started_secs()
                    };
                    cache.main.push(WorkingThreadEntry {
                        idx,
                        is_busy: t.is_busy(),
                        has_bg_tasks: !t.pending_background_tasks.is_empty(),
                        start_secs,
                    });
                }
                cache.archived.clear();
                for (idx, t) in self.archived_threads.iter().enumerate() {
                    if !t.is_working_or_waiting() {
                        continue;
                    }
                    let start_secs = if t.is_waiting() {
                        t.waiting_started_secs()
                    } else {
                        t.working_started_secs()
                    };
                    cache.archived.push(WorkingThreadEntry {
                        idx,
                        is_busy: t.is_busy(),
                        has_bg_tasks: !t.pending_background_tasks.is_empty(),
                        start_secs,
                    });
                }
                cache.other.clear();
                for other in self.other_servers.list() {
                    for t in &other.threads {
                        if !t.is_working_or_waiting() {
                            continue;
                        }
                        let start_secs = if t.is_waiting() {
                            t.waiting_started_secs()
                        } else {
                            t.working_started_secs()
                        };
                        cache.other.push(OtherWorkingEntry {
                            id: t.id.clone(),
                            start_secs,
                        });
                    }
                }
            }
        }
        self.working_timer_cache.borrow()
    }

    /// Refreshes `Working <elapsed>` / `Waiting <elapsed>` / `Working for <Xm Ys>` timers on
    /// exact second boundaries (or exact `start + 60s` minute boundaries when all busy threads are
    /// at least 60s and no timeline header displays seconds), scheduling `tx.wake_after` so Rune
    /// never sleeps across a tick. Schedules zero timers (0% CPU/GPU) whenever idle.
    pub fn poll_working_timers(&mut self, tx: &mut rune::Tx) -> bool {
        let now_ms = self.adjusted_epoch_ms();
        let now_secs = now_ms.div_euclid(1000);
        let mut any_active = false;
        let mut needs_1hz = false;
        let mut next_minute_change_secs: Option<i64> = None;

        {
            let cache = self.working_timer_cache();
            for entry in &cache.main {
                let Some(t) = self.threads.get(entry.idx) else {
                    continue;
                };
                any_active = true;
                let actively_read_live =
                    (entry.is_busy || entry.has_bg_tasks) && self.is_thread_actively_read(&t.id);
                match entry.start_secs {
                    Some(s) if (now_secs - s) < 60 => {
                        needs_1hz = true;
                    }
                    Some(_) if actively_read_live => {
                        // Active timeline header shows `Working for Xm Ys` and `Waiting · ... 2m 30s`
                        // with 1-second resolution.
                        needs_1hz = true;
                    }
                    Some(s) => {
                        let elapsed = (now_secs - s).max(0);
                        let next_flip = s + ((elapsed / 60) + 1) * 60;
                        next_minute_change_secs = Some(match next_minute_change_secs {
                            Some(cur) => cur.min(next_flip),
                            None => next_flip,
                        });
                    }
                    None => {
                        if actively_read_live {
                            needs_1hz = true;
                        }
                    }
                }
            }
        }

        if let Some(active_tid) = self.selected_thread.as_deref() {
            if self
                .timelines
                .get(active_tid)
                .is_some_and(|items| {
                    items.iter().rev().any(|it| {
                        matches!(
                            it,
                            TimelineItem::Subagent(sub)
                                if crate::protocol::is_subagent_status_active(&sub.status)
                        )
                    })
                })
            {
                any_active = true;
                needs_1hz = true;
            }
            if let Some(side_tid) = self.active_right_panel_side_chat_id()
                && self.is_thread_effectively_busy(side_tid)
            {
                any_active = true;
                needs_1hz = true;
            }
        }

        let pr_guide_dirty = self.poll_active_pr_review_guide(tx);
        if !any_active {
            // Keep relative ages fresh when the app wakes for user/network activity without
            // scheduling background wakeups while completely idle.
            if (now_secs / 60) != (self.last_working_tick_sec / 60) {
                self.last_working_tick_sec = now_secs;
                return true;
            }
            return pr_guide_dirty;
        }

        let delay = if needs_1hz {
            let rem_ms = 1000 - now_ms.rem_euclid(1000);
            Duration::from_millis((rem_ms as u64 + 4).clamp(16, 1008))
        } else {
            let target_ms = next_minute_change_secs
                .map(|s| s.saturating_mul(1000))
                .unwrap_or_else(|| ((now_secs / 60) + 1) * 60_000);
            let rem_ms = target_ms.saturating_sub(now_ms).max(250);
            Duration::from_millis((rem_ms as u64 + 50).clamp(250, 60_050))
        };
        tx.wake_after(delay);

        let changed = if needs_1hz {
            now_secs != self.last_working_tick_sec
        } else {
            // Re-render whenever any >=60s thread's displayed minute flips (relative to its own start)
            // OR the wall-clock minute changes.
            let prev = self.last_working_tick_sec;
            (now_secs / 60) != (prev / 60)
                || self.working_timer_cache().main.iter().any(|entry| {
                    entry
                        .start_secs
                        .is_some_and(|s| ((now_secs - s) / 60) != ((prev - s) / 60))
                })
        };
        if changed {
            self.last_working_tick_sec = now_secs;
        }
        changed || pr_guide_dirty
    }

    /// Hydrates non-secret workspace metadata from the local `0600` warm cache on cold start so
    /// frame 1 paints projects, threads, and PR counts immediately while live sync connects.
    pub fn hydrate_warm_cache(&mut self, expected_env_id: &str) {
        if expected_env_id.is_empty() {
            return;
        }
        let Some(cache) = load_warm_cache() else {
            return;
        };
        if cache.environment_id != expected_env_id {
            return;
        }
        if !cache.environment_label.is_empty() {
            self.environment.environment_id = cache.environment_id;
            self.environment.label = cache.environment_label;
        }
        if self.projects.is_empty() && !cache.projects.is_empty() {
            self.projects = cache.projects.into();
        }
        if self.threads.is_empty() && !cache.threads.is_empty() {
            self.threads = cache.threads.into();
            self.selected_thread = pick_initial_thread(&self.threads).map(|t| t.id.clone());
        }
        if self.pull_requests.is_empty() && !cache.pull_requests.is_empty() {
            self.pull_requests = cache.pull_requests.into();
        }
        if self.pr_viewers.is_empty() && !cache.pr_viewers.is_empty() {
            self.pr_viewers = cache.pr_viewers;
        }
        if self.issues.is_empty() && !cache.issues.is_empty() {
            self.issues = cache.issues.into();
        }
        self.show_queued_changes();
        self.restore_drafts();
        self.hydrate_cached_thread_pages(expected_env_id);
        self.sync_active_workspace();
    }

    pub fn hydrate_cached_thread_pages(&mut self, expected_env_id: &str) {
        if expected_env_id.is_empty() {
            return;
        }
        let store = load_cached_thread_pages(expected_env_id, &self.thread_page_scopes(expected_env_id));
        self.show_cached_thread_pages(expected_env_id, store);
    }

    /// The keys cached pages of `env_id` may be shown under. With a server that answered, only its
    /// own: another one that says it has the same ID must not put its threads here. Before that,
    /// any way to it the user saved.
    pub(super) fn thread_page_scopes(&self, env_id: &str) -> Vec<String> {
        if self.environment.environment_id == env_id
            && let Some(key) = self.draft_server_key()
            && (key != env_id || matches!(self.connection, ConnectionState::Connected { .. }))
        {
            return vec![key];
        }
        let saved = Self::saved_scope_keys(&self.persisted, env_id);
        if saved.is_empty() { vec![env_id.to_owned()] } else { saved }
    }

    pub(super) fn show_cached_thread_pages(
        &mut self,
        expected_env_id: &str,
        store: crate::storage::CachedThreadPages,
    ) {
        let mut entries: Vec<(String, u64, Arc<CachedThreadPage>)> = store
            .pages
            .into_iter()
            .map(|(tid, entry)| (tid, entry.saved_at_epoch_ms, entry.page))
            .collect();
        entries.sort_by_key(|(_, ts, _)| *ts);
        for (tid, _, page) in entries {
            let should_insert = self
                .cached_thread_pages
                .get(&tid)
                .is_none_or(|cur| page.snapshot_sequence > cur.snapshot_sequence);
            if should_insert {
                self.record_thread_takeaway_from_items(
                    expected_env_id,
                    &tid,
                    &page.items,
                    page.shell_hint.as_deref(),
                );
                self.store_cached_thread_page(tid, page);
            }
        }
    }

    pub fn is_thread_actively_read(&self, thread_id: &str) -> bool {
        if self.selected_thread.as_deref() == Some(thread_id) {
            return true;
        }
        if self.popout_threads.contains_key(thread_id) {
            return true;
        }
        if self.is_master_conversation_shown() && self.is_master_thread(thread_id) {
            return true;
        }
        self.is_side_chat_actively_visible(thread_id)
    }

    pub fn any_window_focused(&self) -> bool {
        self.window_focused || !self.focused_popout_windows.is_empty()
    }

    /// The Dock badge while r3 is in the background: threads in the inbox that need you, have a
    /// subagent or side chat that does, or finished while you were away. Mirrors
    /// `apps/desktop/src/ipc/methods/notificationBadge.ts`.
    pub fn dock_badge_count(&self) -> u32 {
        let asks = self.child_asks();
        let focused_env = master_feed::norm_env_id(&self.environment.environment_id);
        let count = self
            .threads
            .iter()
            .filter(|t| {
                !self.is_master_thread(&t.id)
                    && t.is_in_inbox()
                    && (t.needs_attention()
                        || asks.contains_key(t.id.as_str())
                        || (self.thread_completed_unseen.contains(&t.id)
                            && !self.is_hub_feeder_automation_thread(&focused_env, t)))
            })
            .count()
            + self.threads_to_look_at_elsewhere();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Syncs the native macOS Dock / taskbar badge: hidden while any app window has focus,
    /// showing `dock_badge_count()` when unfocused. Deduplicates OS calls.
    pub fn sync_dock_badge(&mut self) {
        let focused = self.any_window_focused();
        let cache_key = (
            focused,
            self.threads.rev(),
            self.thread_completed_unseen.rev(),
            self.other_servers.rev(),
            self.persisted.thread_last_visited_at.rev(),
        );
        if self.dock_badge_cache_key == Some(cache_key) {
            return;
        }
        self.dock_badge_cache_key = Some(cache_key);
        let target = if focused {
            None
        } else {
            let n = self.dock_badge_count();
            (n > 0).then_some(n)
        };
        if target == self.last_applied_dock_badge {
            return;
        }
        self.last_applied_dock_badge = target;
        if cfg!(test) || self.bridge.is_none() {
            return;
        }
        let _ = rune::taskbar::set_app_badge(target);
    }

    pub fn note_user_activity(&mut self) {
        self.last_user_activity_at = Instant::now();
    }

    pub fn handle_window_focus(&mut self, focused: bool) {
        self.window_focused = focused;
        if focused {
            self.last_user_activity_at = Instant::now();
            self.main_window_hidden = false;
            self.see_threads_on_screen();
            // The user may have been in System Settings.
            self.alerts.ask_permission_state();
            // Returning to r3 while a connection is backing off should reconnect immediately.
            if !matches!(self.connection, ConnectionState::Disconnected)
                && self.is_connection_offline_or_reconnecting()
                && let Some(bridge) = self.bridge.as_ref()
            {
                bridge.send(ClientCommand::WakeProbe);
            }
            self.wake_offline_other_servers();
        } else {
            self.esc_stop = None;
            self.quit_hold.focus_lost();
        }
        self.recap_focus_at(focused, jiff::Zoned::now());
        self.sync_dock_badge();
    }

    pub fn handle_power_event(&mut self, event: rune::PowerEvent) {
        if matches!(event, rune::PowerEvent::WillSleep | rune::PowerEvent::ScreenLocked) && self.bridge.is_some() {
            self.recent_activity.flush(true);
            self.master_feed.flush(true);
        }
        self.recap_power_at(event, jiff::Zoned::now());
        match event {
            rune::PowerEvent::DidWake { .. }
            | rune::PowerEvent::ScreenUnlocked
            | rune::PowerEvent::SessionActive => {
                if !matches!(self.connection, ConnectionState::Disconnected)
                    && let Some(bridge) = self.bridge.as_ref()
                {
                    bridge.send(ClientCommand::WakeProbe);
                }
                self.wake_other_servers();
            }
            _ => {}
        }
    }

    pub fn handle_network_change(&mut self, status: rune::NetworkStatus) {
        let prev = self.last_network_online;
        let prev_kind = self.last_network_kind;
        self.last_network_online = Some(status.online);
        self.last_network_kind = Some(status.kind);
        let interface_switched = prev_kind.is_some_and(|k| {
            k != status.kind
                && !matches!(k, rune::NetworkKind::Unknown | rune::NetworkKind::Offline)
        });
        if status.online && (prev != Some(true) || interface_switched) {
            if !matches!(self.connection, ConnectionState::Disconnected)
                && let Some(bridge) = self.bridge.as_ref()
            {
                bridge.send(ClientCommand::WakeProbe);
            }
            self.wake_other_servers();
            if self.cloud_account().is_some()
                && (self.cloud_environments_error.is_some() || self.cloud_environments.is_empty())
            {
                self.cloud_refresh_environments();
            }
        }
    }

    pub fn handle_reopen(&mut self, has_visible: bool, tx: &mut rune::Tx) -> bool {
        let was_hidden = std::mem::take(&mut self.main_window_hidden);
        self.window_focused = true;
        self.last_user_activity_at = Instant::now();
        self.sync_dock_badge();
        if has_visible && !was_hidden {
            tx.focus_window("main");
            true
        } else {
            // Returning false lets Rune restore and activate the hidden/closed main window
            // (even when secondary popout windows are still open).
            false
        }
    }

    pub fn set_app_handle(&mut self, handle: rune::AppHandle<AppState>) {
        self.app_handle = Some(handle);
        self.sync_tray_icon();
    }

    pub fn toggle_keep_running_in_tray(&mut self) {
        self.persisted.keep_running_in_tray = !self.persisted.keep_running_in_tray;
        self.save_persisted();
        self.sync_tray_icon();
    }

    /// Intercepts user window close (red traffic light / ⌘W / Alt+F4). When `keep_running_in_tray`
    /// is enabled and a tray icon is available, lets Rune close/hide the window while keeping the
    /// app running in the tray; otherwise routes through `request_quit()` so unsaved-work and
    /// quit-confirmation guards still run.
    pub fn handle_close_request(&mut self, tx: &mut rune::Tx) -> rune::CloseResponse {
        if self.persisted.keep_running_in_tray {
            self.sync_tray_icon();
            if cfg!(test) || self.tray_icon.is_some() {
                self.window_focused = false;
                self.main_window_hidden = true;
                return rune::CloseResponse::Close;
            }
        }
        tx.request_quit();
        rune::CloseResponse::Defer
    }

    /// Handles "Quit r3" from the system tray menu: exits directly when nothing unsaved would be
    /// lost (so a hidden tray window isn't trapped behind `QuitHold`), or opens the main window
    /// first and requests a guarded quit so any unsaved-work warning is visible.
    pub fn handle_tray_quit(&mut self, tx: &mut rune::Tx) {
        if self.unsaved_work_items(false).is_empty() {
            tx.quit();
        } else {
            if self.main_window_hidden {
                self.main_window_hidden = false;
                if let Some(handle) = self.app_handle.as_ref() {
                    handle.open();
                }
            }
            tx.request_quit();
        }
    }

    /// Creates or tears down the native OS menu-bar / system-tray icon to match
    /// `persisted.keep_running_in_tray`. No-op in headless tests.
    pub fn sync_tray_icon(&mut self) {
        if cfg!(test) {
            return;
        }
        if !self.persisted.keep_running_in_tray {
            self.tray_icon = None;
            return;
        }
        if self.tray_icon.is_some() {
            return;
        }
        let Some(handle) = self.app_handle.clone() else {
            return;
        };
        let icon = build_tray_template_icon();
        let spec = rune::TraySpec::new("dev.siong.r3", "r3", icon)
            .tooltip("r3 — T3 Code")
            .menu(vec![
                rune::TrayItem::action("open", "Open r3"),
                rune::TrayItem::Separator,
                rune::TrayItem::action("quit", "Quit r3"),
            ]);
        let handle_for_tray = handle.clone();
        if let Ok(tray) = rune::Tray::new(spec, move |ev| match ev {
            rune::TrayEvent::Activate { .. } => handle_for_tray.open(),
            rune::TrayEvent::Menu(id) if id == "open" => handle_for_tray.open(),
            rune::TrayEvent::Menu(id) if id == "quit" => {
                handle_for_tray.update(|s: &mut AppState, tx| s.handle_tray_quit(tx));
            }
            _ => {}
        }) {
            self.tray_icon = Some(tray);
        }
    }

    pub fn handle_open_url(&mut self, url: &str, tx: &mut rune::Tx) {
        tx.focus_window("main");
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return;
        }
        // Handle `t3://thread/<id>` or `r3://thread/<id>` deep links.
        if let Some(tid) = trimmed
            .strip_prefix("t3://thread/")
            .or_else(|| trimmed.strip_prefix("r3://thread/"))
            .map(|rest| rest.split(['?', '#']).next().unwrap_or("").trim())
            .filter(|id| !id.is_empty())
        {
            self.select_thread(tid.to_owned());
            self.apply_pending_layout_effects(tx);
            return;
        }
        // Handle pairing URLs (`https://.../pair#token=...` or `t3code://pair?pairingUrl=...`).
        // Pre-fill and open the Connect modal so the user explicitly reviews the target server
        // before transmitting a pairing code or switching servers.
        if let Some((base_url, code)) = crate::client::parse_pairing_url(trimmed) {
            self.server_url = TextEdit::new(base_url);
            self.fill_in_credential(code);
            self.auth_mode = AuthMode::PairingCode;
            self.connect_tab = ConnectModalTab::Direct;
            self.open_modal(ActiveModal::Connect);
        }
    }

    pub fn on_app_quit(&mut self) {
        self.tray_icon = None;
        self.leave_server_for_good();
        if self.bridge.is_some() {
            // Preserve a prior workday's timestamp if quitting before the morning check runs.
            let now = jiff::Zoned::now();
            if self.may_overwrite_last_active(&now) {
                self.persisted.last_active_epoch_secs = Some(now.timestamp().as_second());
                self.save_persisted();
            }
            crate::storage::flush_credential_vault();
            self.save_drafts();
            self.save_pooled_drafts();
            self.draft_keeper.files.finish();
            self.recent_activity.flush(true);
            self.master_feed.flush(true);
        }
        self.last_applied_dock_badge = None;
        if !cfg!(test) {
            let _ = rune::taskbar::set_app_badge(None);
        }
        if let Some(hb) = self.host_bridge() {
            hb.send(ClientCommand::StopManagedLocalServer);
        }
        if self.system_bridge.is_some()
            && let Some(bridge) = self.bridge.as_ref()
        {
            bridge.send(ClientCommand::StopLocalServer);
        }
        crate::webview::cleanup_artifact_temp_dir();
    }

    /// True when the active connection targets a local loopback server directly (not via a remote
    /// host or SSH tunnel), meaning workspace paths can be dragged natively as local filesystem URLs.
    pub fn is_local_unproxied_server(&self) -> bool {
        if self.active_ssh_tunnel.is_some() {
            return false;
        }
        let base_url = match &self.connection {
            ConnectionState::Connected { base_url, .. } => base_url.as_str(),
            ConnectionState::Connecting(base_url) => base_url.as_str(),
            ConnectionState::Offline { .. } | ConnectionState::Disconnected => return false,
        };
        let host = url::Url::parse(base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase));
        matches!(host.as_deref(), Some("localhost" | "127.0.0.1" | "::1" | "[::1]"))
    }

    /// Resolves a workspace-relative path to a verified local file on disk when connected directly
    /// to a local server. Rejects absolute paths, `..` traversal, and symlink escapes outside the
    /// workspace root.
    pub fn local_drag_file_path(&self, relative_path: &str) -> Option<std::path::PathBuf> {
        if !self.is_local_unproxied_server() {
            return None;
        }
        let rel_trimmed = relative_path.trim();
        if rel_trimmed.is_empty()
            || rel_trimmed.starts_with('/')
            || rel_trimmed.starts_with('\\')
        {
            return None;
        }
        let rel = std::path::Path::new(rel_trimmed);
        for comp in rel.components() {
            match comp {
                std::path::Component::Normal(_) | std::path::Component::CurDir => {}
                std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => return None,
            }
        }
        let root_str = self.active_workspace_cwd()?;
        let root = std::path::Path::new(&root_str);
        let full = root.join(rel);
        if !full.exists() {
            return None;
        }
        if let (Ok(canon_root), Ok(canon_full)) = (root.canonicalize(), full.canonicalize()) {
            if !canon_full.starts_with(&canon_root) {
                return None;
            }
            return Some(canon_full);
        }
        None
    }

    /// Builds a native OS drag payload for a workspace file (Finder, editors, Slack, etc.).
    /// Uses a real local file reference when connected directly to a local server, and falls back
    /// to a lazy promised file for loaded remote files.
    pub fn drag_item_for_workspace_file(&self, relative_path: &str) -> Option<rune::DragItem> {
        if let Some(local_path) = self.local_drag_file_path(relative_path) {
            return Some(rune::DragItem::new().file(local_path));
        }
        let trimmed = relative_path.trim();
        if trimmed.is_empty() || trimmed.contains("..") {
            return None;
        }
        if self.selected_file.as_deref() == Some(trimmed) && !self.selected_file_contents.is_empty() {
            let leaf = trimmed
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("file.txt")
                .to_owned();
            let bytes = self.selected_file_contents.as_bytes().to_vec();
            return Some(rune::DragItem::new().promise_bytes(leaf, move || Ok(bytes)));
        }
        None
    }

    /// Opens (or focuses) a standalone shared native window for `thread_id`.
    pub fn pop_out_thread(&mut self, thread_id: &str, tx: &mut rune::Tx) {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return;
        }
        let key = crate::ui::popout::popout_window_key(tid);
        if let Some(handle) = self.popout_threads.get(tid) {
            if !handle.is_closed() {
                handle.raise();
                tx.focus_window(key);
                return;
            }
            self.popout_threads.remove(tid);
        }

        let title = self
            .all_threads_iter()
            .find(|t| t.id == tid)
            .map(|t| t.title.trim())
            .filter(|t| !t.is_empty())
            .map(|t| format!("{t} — r3"))
            .unwrap_or_else(|| "Thread — r3".to_owned());

        let spec = rune::SharedWindowSpec::new(
            key,
            title,
            (760.0, 680.0),
            crate::ui::popout::popout_thread_view,
        )
        .min_size((480.0, 420.0))
        .ambient_fps(60.0)
        .unfocused_fps(15.0)
        .chrome(POPOUT_WINDOW_CHROME)
        .on_key(crate::ui::popout::handle_popout_key)
        .on_focus(|s, focused, tx| s.handle_popout_focus(focused, tx))
        .on_close(|s, tx| s.handle_popout_closed(tx));

        let handle = tx.open_shared_window(spec);
        self.popout_threads.insert(tid.to_owned(), handle);
        self.subscribe_side_thread(tid, false);
        self.mark_thread_opened(tid);
        self.sync_dock_badge();
    }

    pub fn focus_thread_in_main(&mut self, thread_id: &str, tx: &mut rune::Tx) {
        self.select_thread(thread_id.to_owned());
        self.apply_pending_layout_effects(tx);
        tx.focus_window("main");
        self.window_focused = true;
        self.sync_dock_badge();
    }

    pub fn handle_popout_focus(&mut self, focused: bool, tx: &mut rune::Tx) {
        let Some(tid) = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            .map(str::to_owned)
        else {
            return;
        };
        if focused {
            self.focused_popout_windows.insert(tid.clone());
            self.mark_thread_visited(&tid);
        } else {
            self.focused_popout_windows.remove(&tid);
            self.quit_hold.focus_lost();
        }
        self.sync_dock_badge();
    }

    pub fn handle_popout_closed(&mut self, tx: &mut rune::Tx) {
        let Some(tid) = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            .map(str::to_owned)
        else {
            return;
        };
        self.popout_threads.remove(&tid);
        if self
            .pending_rollback
            .as_ref()
            .is_some_and(|p| p.in_popout && p.target.thread_id == tid)
        {
            self.pending_rollback = None;
        }
        self.runtime_requests.popout_reviews.remove(&tid);
        self.focused_popout_windows.remove(&tid);
        // Keep an unsent reply separate from any draft in the main window.
        if let Some(edit) = self.popout_composers.get_mut(&tid) {
            edit.focused = false;
            if edit.text.trim().is_empty() {
                self.popout_composers.remove(&tid);
            }
        }
        let kept_in_master = self.is_master_surface_visible() && self.is_master_thread(&tid);
        if self.is_master_thread(&tid) && !kept_in_master {
            self.master.input.focused = false;
            self.master.switch_menu_open = false;
            self.master.mention_open = false;
        }
        if !self.keeps_side_thread_subscription(&tid) {
            self.background_side_sub_threads.remove(&tid);
            self.send_live(ClientCommand::UnsubscribeSideThread(tid));
        }
        tx.request_cold_trim();
        self.sync_dock_badge();
    }

    /// Detects listed threads that stopped working (or received same-run idle updates) while
    /// off-screen and queues background HTTP `/bounded` fetches (never WS subscriptions) so they
    /// open instantaneously with up-to-date messages.
    pub fn detect_and_prefetch_idle_threads(&mut self) {
        let mut excluded: HashSet<String> = HashSet::new();
        if let Some(ref sel) = self.selected_thread {
            excluded.insert(sel.clone());
        }
        if let Some(side) = self.active_right_panel_side_chat_id() {
            excluded.insert(side.to_owned());
        }
        for tid in self.popout_threads.keys() {
            excluded.insert(tid.clone());
        }
        if self.is_master_surface_visible()
            && let Some(mtid) = self.master_thread_id()
        {
            excluded.insert(mtid.to_owned());
        }
        for panel in self.right_panel_by_thread.values() {
            for surface in &panel.surfaces {
                if let RightPanelSurfaceKind::SideChat { thread_id, .. }
                | RightPanelSurfaceKind::Subagent { thread_id, .. } = &surface.kind
                {
                    excluded.insert(thread_id.clone());
                }
            }
        }
        let mut candidates =
            threads_that_went_idle(&mut self.seen_thread_runs, &self.threads, &excluded);
        let due_stale = std::mem::take(&mut self.focused_stale_idle_due);
        if !due_stale.is_empty() {
            let mut extra: Vec<&ThreadShell> = self
                .threads
                .iter()
                .filter(|t| {
                    due_stale.contains(&t.id)
                        && t.is_listed()
                        && !t.is_archived()
                        && !t.is_settled()
                        && !t.is_snoozed()
                        && !t.is_working_or_waiting()
                        && !excluded.contains(&t.id)
                        && (self.timelines.contains_key(&t.id)
                            || self.cached_thread_pages.contains_key(&t.id))
                        && !candidates.iter().any(|existing| existing == &t.id)
                })
                .collect();
            extra.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
            for thr in extra {
                if candidates.len() >= idle_cache::MAX_IDLE_PAGES_PER_UPDATE {
                    break;
                }
                candidates.push(thr.id.clone());
            }
        }
        if candidates.is_empty() || !self.connection.is_live() {
            return;
        }
        let to_fetch: Vec<String> = candidates
            .into_iter()
            .filter(|tid| {
                !self.draft_threads.contains(tid)
                    && !self.loading_threads.contains(tid)
                    && !self.in_flight_idle_prefetches.contains(tid)
            })
            .collect();
        if to_fetch.is_empty() {
            return;
        }
        for tid in &to_fetch {
            self.in_flight_idle_prefetches.insert(tid.clone());
        }
        self.send_live(ClientCommand::PrefetchIdleThreadSnapshots(to_fetch));
    }

    /// Quietly pre-warms the top 5 most recent visible uncached threads once per connection
    /// via serialized background HTTP `/bounded` fetches so first clicks open instantaneously.
    pub fn prewarm_top_inbox_threads(&mut self) {
        if !self.connection.is_live() || self.environment.environment_id.is_empty() {
            return;
        }
        if self.initial_inbox_prewarmed_env.as_deref()
            == Some(self.environment.environment_id.as_str())
        {
            return;
        }
        self.initial_inbox_prewarmed_env = Some(self.environment.environment_id.clone());
        let parts = self.partition_lab_threads();
        let mut candidates: Vec<String> = Vec::with_capacity(5);
        for thr in parts
            .pinned
            .into_iter()
            .chain(parts.active)
            .chain(parts.working)
        {
            if candidates.len() >= 5 {
                break;
            }
            if self.should_prefetch_thread(&thr.id)
                && !candidates.iter().any(|existing| existing == &thr.id)
            {
                candidates.push(thr.id.clone());
            }
        }
        if candidates.is_empty() {
            return;
        }
        for tid in &candidates {
            self.in_flight_idle_prefetches.insert(tid.clone());
        }
        self.send_live(ClientCommand::PrefetchIdleThreadSnapshots(candidates));
    }

    /// Hydrates `thread_id`'s timeline from a saved background copy if not already in memory,
    /// returning its `snapshot_sequence` so the subsequent `subscribeThread` resumes incrementally.
    pub fn try_hydrate_thread_from_cache(&mut self, thread_id: &str) -> Option<u64> {
        if self.timelines.contains_key(thread_id) {
            return None;
        }
        let page = self.remove_cached_thread_page(thread_id)?;
        let seq = page.snapshot_sequence;
        self.thread_sequences
            .entry(thread_id.to_owned())
            .and_modify(|cur| *cur = (*cur).max(seq))
            .or_insert(seq);
        self.hydrate_cached_page(thread_id, page);
        Some(seq)
    }

    pub(super) fn persist_warm_cache(&self) {
        if self.bridge.is_none() || self.environment.environment_id.is_empty() {
            return;
        }
        let cache = WarmWorkspaceCache {
            environment_id: self.environment.environment_id.clone(),
            environment_label: self.environment.label.clone(),
            projects: self.projects.to_vec(),
            // Threads that aren't on the server are kept with their drafts.
            // Strip message preview text so warm-cache.json retains metadata only.
            threads: self
                .threads
                .iter()
                .filter(|t| !self.draft_threads.contains(&t.id))
                .map(|t| {
                    let mut shell = t.clone();
                    shell.latest_visible_message = None;
                    shell
                })
                .collect(),
            pull_requests: self.pull_requests.to_vec(),
            pr_viewers: self.pr_viewers.clone(),
            issues: self.issues.to_vec(),
            cached_server_config: None,
        };
        save_warm_cache_async(cache);
    }

    pub(super) fn remember_model_selection(&mut self, selection: &ModelSelection) {
        if selection.model.trim().is_empty() {
            return;
        }
        let key = Self::model_favorite_key(selection.provider_label(), &selection.model);
        if let Some(opts) = selection.options.as_ref().filter(|v| !v.is_null()) {
            self.persisted.sticky_model_options.insert(key, opts.clone());
        }
        self.persisted.last_model_selection = Some(selection.clone());
        self.save_persisted();
    }

    pub(crate) fn remember_last_project(&mut self, env_id: &str, project_id: &str) {
        let pid = project_id.trim();
        if pid.is_empty() {
            return;
        }
        let env = master_feed::norm_env_id(env_id);
        let Some(project) = self
            .projects_in_env(&env)
            .into_iter()
            .find(|p| p.id == pid && p.archived_at.is_none())
        else {
            return;
        };
        if self.is_project_scratch_in_env(&env, &project) {
            return;
        }
        if self.persisted.last_project_by_env.get(&env).map(String::as_str) == Some(pid) {
            return;
        }
        self.persisted
            .last_project_by_env
            .insert(env, pid.to_owned());
        self.save_persisted();
    }

    pub(crate) fn last_project_in_env(&self, env_id: &str) -> Option<ProjectShell> {
        let env = master_feed::norm_env_id(env_id);
        let pid = self.persisted.last_project_by_env.get(&env)?;
        self.projects_in_env(&env).into_iter().find(|p| {
            p.id == *pid
                && p.archived_at.is_none()
                && !self.is_project_scratch_in_env(&env, p)
        })
    }

    pub(crate) fn default_project_in_env(&self, env_id: &str) -> Option<ProjectShell> {
        let env = master_feed::norm_env_id(env_id);
        self.last_project_in_env(&env).or_else(|| {
            self.projects_in_env(&env)
                .into_iter()
                .find(|p| p.archived_at.is_none() && !self.is_project_scratch_in_env(&env, p))
        })
    }

    /// Resolves options when picking a model: keeps current options when re-clicking the same
    /// model, otherwise restores any sticky per-model options saved earlier (e.g. `Extra` / `xhigh`).
    pub(super) fn resolve_sticky_model_selection(
        &self,
        mut selection: ModelSelection,
        current: Option<&ModelSelection>,
    ) -> ModelSelection {
        if selection.options.is_none() {
            let same_model = current.is_some_and(|c| {
                c.model == selection.model && c.provider_label() == selection.provider_label()
            });
            if same_model
                && let Some(opts) = current.and_then(|c| c.options.clone())
            {
                selection.options = Some(opts);
            } else {
                let key = Self::model_favorite_key(selection.provider_label(), &selection.model);
                if let Some(saved_opts) = self.persisted.sticky_model_options.get(&key) {
                    selection.options = Some(saved_opts.clone());
                }
            }
        }
        selection
    }

    pub(super) fn preferred_new_thread_model(&self, project: &ProjectShell) -> ModelSelection {
        let base = self
            .persisted
            .last_model_selection
            .clone()
            .filter(|m| !m.model.trim().is_empty())
            .or_else(|| {
                self.active_thread()
                    .map(|t| (*t.model_selection).clone())
                    .filter(|m| !m.model.trim().is_empty())
            })
            .or_else(|| project.default_model_selection.as_deref().cloned())
            .or_else(|| self.available_models().into_iter().next().map(|(_, sel)| sel))
            .unwrap_or_else(|| ModelSelection::new("claude-code", "claude-sonnet-4-6"));
        self.resolve_sticky_model_selection(base, None)
    }

    pub fn all_threads_iter(&self) -> impl Iterator<Item = &ThreadShell> {
        self.threads.iter().chain(self.archived_threads.iter())
    }

    pub fn subagent_record_for(
        &self,
        parent_tid: &str,
        subagent_id: Option<&str>,
        child_thread_id: Option<&str>,
    ) -> Option<&crate::protocol::ProjectedSubagent> {
        let list = self.thread_subagents.get(parent_tid)?;
        subagent_id
            .and_then(|sid| list.iter().rev().find(|s| s.id == sid))
            .or_else(|| {
                child_thread_id.and_then(|cid| {
                    list.iter()
                        .rev()
                        .find(|s| s.child_thread_id.as_deref() == Some(cid))
                })
            })
    }

    pub fn subagent_record_for_child(
        &self,
        child_thread_id: &str,
    ) -> Option<&crate::protocol::ProjectedSubagent> {
        if let Some(parent_id) = self
            .thread_by_id(child_thread_id)
            .and_then(|t| t.lineage.as_ref())
            .and_then(|l| l.parent_thread_id.as_deref())
            && let Some(rec) = self.subagent_record_for(parent_id, None, Some(child_thread_id))
        {
            return Some(rec);
        }
        self.thread_subagents.values().find_map(|list| {
            list.iter()
                .rev()
                .find(|s| s.child_thread_id.as_deref() == Some(child_thread_id))
        })
    }

    /// True when `thread_id` is running/waiting either via its own `ThreadShell` or via its
    /// parent thread's live `projection.subagents` record (needed for runless provider-native subagents).
    pub fn is_thread_effectively_busy(&self, thread_id: &str) -> bool {
        if self
            .thread_by_id(thread_id)
            .is_some_and(ThreadShell::is_busy)
        {
            return true;
        }
        self.subagent_record_for_child(thread_id)
            .is_some_and(|sub| crate::protocol::is_subagent_status_active(&sub.status))
    }

    pub(super) fn upsert_projection_meta(
        &mut self,
        thread_id: &str,
        shell_hint: Option<ThreadShell>,
        subagents: Vec<crate::protocol::ProjectedSubagent>,
    ) {
        if let Some(hint) = shell_hint
            && !hint.id.is_empty()
        {
            if let Some(existing) = self.threads.iter_mut().find(|t| t.id == hint.id) {
                if existing.creation_source.is_none() && hint.creation_source.is_some() {
                    existing.creation_source = hint.creation_source.clone();
                }
                if existing.lineage.is_none() && hint.lineage.is_some() {
                    existing.lineage = hint.lineage.clone();
                }
                if existing.title.trim().is_empty() && !hint.title.trim().is_empty() {
                    existing.title = hint.title.clone();
                }
                if existing
                    .worktree_path
                    .as_deref()
                    .is_none_or(|p| p.trim().is_empty())
                    && hint
                        .worktree_path
                        .as_deref()
                        .is_some_and(|p| !p.trim().is_empty())
                {
                    existing.worktree_path = hint.worktree_path.clone();
                }
                if hint.branch.as_deref().is_some_and(|b| !b.trim().is_empty())
                    && (existing.branch.as_deref().is_none_or(|b| b.trim().is_empty())
                        || existing.worktree_path == hint.worktree_path)
                {
                    existing.branch = hint.branch.clone();
                }
                let updated_shell = existing.clone();
                // Provider-native subagents have runless root_turn nodes whose status is authoritative.
                if existing.is_provider_native_subagent() || hint.is_provider_native_subagent() {
                    existing.status = hint.status.clone();
                    if hint.activity_run_status.is_some() {
                        existing.activity_run_status = hint.activity_run_status.clone();
                    }
                    if hint.activity_run_started_at.is_some() {
                        existing.activity_run_started_at = hint.activity_run_started_at.clone();
                    }
                    if hint.latest_run_completed_at.is_some() {
                        existing.latest_run_completed_at = hint.latest_run_completed_at.clone();
                    }
                }
                self.clear_pending_worktree_if_resolved(&updated_shell);
            } else if !self.archived_threads.iter().any(|t| t.id == hint.id) {
                // Hydrate unlisted subagent/child shells omitted by `omitIdleSubagents=1`.
                // `ThreadShell::is_listed()` excludes subagents so they never leak into the sidebar.
                self.threads.push(hint);
            }
        }
        if !subagents.is_empty() {
            for sub in &subagents {
                if let Some(cid) = sub.child_thread_id.as_deref() {
                    self.sync_subagent_child_shell(cid, sub);
                }
            }
            if let Some(items) = self.timelines.get_mut(thread_id) {
                crate::protocol::reconcile_subagent_items(items, &subagents);
            }
            self.thread_subagents.insert(thread_id.to_owned(), subagents);
        }
    }

    pub(super) fn sync_subagent_child_shell(
        &mut self,
        child_thread_id: &str,
        sub: &crate::protocol::ProjectedSubagent,
    ) {
        let Some(slot) = self.threads.iter_mut().find(|t| t.id == child_thread_id) else {
            return;
        };
        if !slot.is_provider_native_subagent() && sub.origin.as_deref() != Some("provider_native") {
            return;
        }
        if slot.creation_source.is_none() && sub.origin.as_deref() == Some("provider_native") {
            slot.creation_source = Some("provider".into());
        }
        apply_root_node_status(
            slot,
            &sub.status,
            sub.started_at.as_deref(),
            sub.completed_at.as_deref(),
        );
    }

    pub(crate) fn refresh_thread_idx_cache(&self, cache: &mut EntityIndexCache) {
        let t_rev = self.threads.rev();
        let a_rev = self.archived_threads.rev();
        if cache.threads_rev != t_rev {
            cache.threads_rev = t_rev;
            cache.thread_idx.clear();
            cache.thread_idx.reserve(self.threads.len());
            for (i, t) in self.threads.iter().enumerate() {
                cache.thread_idx.entry(t.id.clone()).or_insert(i);
            }
            cache.selected_cache = None;
        }
        if cache.archived_rev != a_rev {
            cache.archived_rev = a_rev;
            cache.archived_idx.clear();
            cache.archived_idx.reserve(self.archived_threads.len());
            for (i, t) in self.archived_threads.iter().enumerate() {
                cache.archived_idx.entry(t.id.clone()).or_insert(i);
            }
            cache.selected_cache = None;
        }
    }

    pub(crate) fn ensure_child_asks_cache(&self) {
        let t_rev = self.threads.rev();
        if self.entity_cache.borrow().child_asks_rev == t_rev {
            return;
        }
        let asks_map = sidebar_index::child_asks_among(&self.threads);
        let mut cache = self.entity_cache.borrow_mut();
        self.refresh_thread_idx_cache(&mut cache);
        cache.child_asks.clear();
        for (parent_id, child) in &asks_map {
            if let Some(&idx) = cache.thread_idx.get(child.id.as_str()) {
                cache.child_asks.insert((*parent_id).to_owned(), idx);
            }
        }
        cache.waiting_on_user_count = self
            .threads
            .iter()
            .filter(|t| {
                t.is_in_inbox()
                    && (t.is_waiting_on_user()
                        || t.has_unseen_permission_denial()
                        || asks_map.contains_key(t.id.as_str()))
            })
            .count();
        cache.child_asks_rev = t_rev;
    }

    pub fn active_thread(&self) -> Option<&ThreadShell> {
        let id = self.selected_thread.as_deref()?;
        let slot = {
            let mut cache = self.entity_cache.borrow_mut();
            self.refresh_thread_idx_cache(&mut cache);
            if let Some((cached_id, slot)) = cache.selected_cache.as_ref()
                && cached_id == id
            {
                *slot
            } else {
                let resolved = cache
                    .thread_idx
                    .get(id)
                    .copied()
                    .map(|i| (false, i))
                    .or_else(|| cache.archived_idx.get(id).copied().map(|i| (true, i)));
                cache.selected_cache = Some((id.to_owned(), resolved));
                resolved
            }
        }?;
        if slot.0 {
            self.archived_threads.get(slot.1)
        } else {
            self.threads.get(slot.1)
        }
    }

    pub fn active_thread_mut(&mut self) -> Option<&mut ThreadShell> {
        let id = self.selected_thread.clone()?;
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == id) {
            return Some(t);
        }
        self.archived_threads.iter_mut().find(|t| t.id == id)
    }

    pub fn project_for(&self, project_id: &str) -> Option<&ProjectShell> {
        let idx = {
            let mut cache = self.entity_cache.borrow_mut();
            let p_rev = self.projects.rev();
            if cache.projects_rev != p_rev {
                cache.projects_rev = p_rev;
                cache.project_idx.clear();
                cache.project_idx.reserve(self.projects.len());
                for (i, p) in self.projects.iter().enumerate() {
                    cache.project_idx.entry(p.id.clone()).or_insert(i);
                }
            }
            cache.project_idx.get(project_id).copied()
        }?;
        self.projects.get(idx)
    }

    pub fn pr_entry_for(
        &self,
        repository: &str,
        project_id: &str,
        number: u64,
    ) -> Option<&PullRequestEntry> {
        let idx = {
            let mut cache = self.entity_cache.borrow_mut();
            let pr_rev = self.pull_requests.rev();
            if cache.pr_idx_rev != pr_rev {
                cache.pr_idx_rev = pr_rev;
                cache.pr_by_num.clear();
                for (i, e) in self.pull_requests.iter().enumerate() {
                    cache.pr_by_num.entry(e.number).or_default().push(i);
                }
            }
            let candidates = cache.pr_by_num.get(&number)?;
            candidates.iter().copied().find(|&i| {
                let Some(e) = self.pull_requests.get(i) else {
                    return false;
                };
                if !repository.is_empty() && !e.repository.is_empty() {
                    e.repository.eq_ignore_ascii_case(repository)
                } else if !project_id.is_empty() && !e.project_id.is_empty() {
                    e.project_id == project_id
                } else {
                    repository.is_empty() && e.repository.is_empty()
                }
            })
        }?;
        self.pull_requests.get(idx)
    }

    /// Whether `thread_id` is currently waiting for a freshly requested Git worktree to be created.
    /// Draft threads stay `false` so the Draft Hero still loads `vcs_refs` from the project root.
    pub fn is_thread_preparing_worktree(&self, thread_id: &str) -> bool {
        if self.draft_threads.contains(thread_id) {
            return false;
        }
        let Some(thr) = self.thread_by_id(thread_id) else {
            return false;
        };
        if thr
            .worktree_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty())
        {
            return false;
        }
        self.in_flight_launches
            .get(thread_id)
            .is_some_and(|l| l.use_worktree)
            || self.pending_worktree_base.contains_key(thread_id)
            || self
                .worktree_setups
                .get(thread_id)
                .is_some_and(|s| matches!(s.phase.as_str(), "running" | "failed"))
            || thr.effective_runtime_status() == "preparing"
    }

    pub fn is_active_thread_preparing_worktree(&self) -> bool {
        self.selected_thread
            .as_deref()
            .is_some_and(|tid| self.is_thread_preparing_worktree(tid))
    }

    /// Best known branch or base ref for a thread whose worktree is still being prepared.
    pub fn thread_preparing_worktree_base(&self, thread_id: &str) -> Option<&str> {
        self.worktree_setups
            .get(thread_id)
            .and_then(|s| s.branch.as_deref().or(s.base_ref.as_deref()))
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.pending_worktree_base
                    .get(thread_id)
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                self.in_flight_launches
                    .get(thread_id)
                    .and_then(|l| l.worktree_base_ref.as_deref())
                    .filter(|s| !s.trim().is_empty())
            })
    }

    /// Concise status label for the branch row while a worktree is still being created.
    pub fn preparing_worktree_branch_label(&self) -> String {
        let Some(tid) = self.selected_thread.as_deref() else {
            return "Creating worktree…".to_owned();
        };
        if self
            .worktree_setups
            .get(tid)
            .is_some_and(|snap| snap.phase == "failed")
        {
            return "Worktree setup failed".to_owned();
        }
        if let Some(claimed) = self
            .worktree_setups
            .get(tid)
            .and_then(|snap| snap.branch.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return format!("Creating {claimed}…");
        }
        if let Some(base) = self
            .thread_preparing_worktree_base(tid)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("HEAD"))
        {
            let short = base.strip_prefix("refs/remotes/").unwrap_or(base);
            return format!("Creating from {short}…");
        }
        "Creating worktree…".to_owned()
    }

    pub(super) fn clear_pending_worktree_if_resolved(&mut self, thread: &ThreadShell) {
        let has_wt = thread
            .worktree_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let setup_active = self
            .worktree_setups
            .get(&thread.id)
            .is_some_and(|s| matches!(s.phase.as_str(), "running" | "failed"));
        let still_launching = self.in_flight_launches.contains_key(&thread.id);
        let still_preparing = matches!(
            thread.effective_runtime_status(),
            "preparing" | "starting" | "queued"
        );
        if has_wt || (!still_launching && !setup_active && !still_preparing) {
            self.pending_worktree_base.remove(&thread.id);
        }
    }

    /// Resolves which project owns `cwd` (either as `workspace_root` or as any thread's worktree).
    pub(super) fn project_id_for_cwd(&self, cwd: &str) -> Option<String> {
        if let Some(proj) = self.projects.iter().find(|p| p.workspace_root == cwd) {
            return Some(proj.id.clone());
        }
        if let Some(thr) = self
            .all_threads_iter()
            .find(|t| t.worktree_path.as_deref() == Some(cwd))
        {
            return Some(thr.project_id.clone());
        }
        None
    }

    pub(super) fn remember_project_default_branch_from_refs(&mut self, cwd: &str, refs: &[VcsRef]) {
        let Some(project_id) = self.project_id_for_cwd(cwd) else {
            return;
        };
        let default_name = refs
            .iter()
            .find(|r| r.is_default && !r.name.trim().is_empty())
            .map(|r| r.name.trim().to_owned())
            .or_else(|| {
                ["main", "master", "origin/main", "origin/master"]
                    .into_iter()
                    .find_map(|preferred| {
                        refs.iter()
                            .find(|r| r.name == preferred)
                            .map(|r| r.name.clone())
                    })
            });
        if let Some(name) = default_name {
            self.project_default_branches.insert(project_id, name);
        }
    }

    pub(super) fn seed_project_default_branch_from_status(
        &mut self,
        cwd: &str,
        status: &VcsStatus,
    ) {
        let Some(base) = status
            .branch_changes
            .as_ref()
            .and_then(|b| b.base_ref.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let Some(project_id) = self.project_id_for_cwd(cwd) else {
            return;
        };
        let normalized = base
            .strip_prefix("refs/remotes/origin/")
            .or_else(|| base.strip_prefix("origin/"))
            .unwrap_or(base)
            .trim();
        if !normalized.is_empty() {
            self.project_default_branches
                .entry(project_id)
                .or_insert_with(|| normalized.to_owned());
        }
    }

    pub fn active_workspace_cwd(&self) -> Option<String> {
        if let Some(thr) = self.active_thread() {
            if let Some(wt) = thr.worktree_path.as_deref().filter(|s| !s.is_empty()) {
                return Some(wt.to_owned());
            }
            if self.is_thread_preparing_worktree(&thr.id) {
                return None;
            }
            return self
                .project_for(&thr.project_id)
                .map(|proj| proj.workspace_root.clone())
                .filter(|s| !s.is_empty());
        }
        self.projects
            .first()
            .map(|p| p.workspace_root.clone())
            .filter(|s| !s.is_empty())
    }

    pub fn active_timeline(&self) -> &[TimelineItem] {
        let Some(id) = self.selected_thread.as_deref() else {
            return &[];
        };
        self.timelines
            .get(id)
            .map(crate::tracked::TrackedVec::as_slice)
            .unwrap_or(&[])
    }

    pub fn providers_for_env(&self, env_id: &str) -> &[ServerProvider] {
        let env = master_feed::norm_env_id(env_id);
        if master_feed::norm_env_id(&self.environment.environment_id) == env {
            self.providers.as_slice()
        } else {
            self.other_servers
                .get(&env)
                .map(|o| o.live.providers.as_slice())
                .unwrap_or(&[])
        }
    }

    pub fn providers_for_target(&self, target_tid: Option<&str>) -> &[ServerProvider] {
        if target_tid == Some(MASTER_NEW_WORK_MODEL_TARGET) {
            let env = self.master_new_work_env_id();
            self.providers_for_env(&env)
        } else if target_tid == Some(PR_COMPOSER_MODEL_TARGET) {
            let env = self.active_pr_composer_env_id();
            self.providers_for_env(&env)
        } else {
            self.providers.as_slice()
        }
    }

    pub fn provider_of_for_target(
        &self,
        target_tid: Option<&str>,
        selection: &ModelSelection,
    ) -> Option<&ServerProvider> {
        Self::provider_in(self.providers_for_target(target_tid), selection)
    }

    fn provider_in<'a>(
        providers: &'a [ServerProvider],
        selection: &ModelSelection,
    ) -> Option<&'a ServerProvider> {
        let provider = selection.provider_label();
        providers
            .iter()
            .find(|p| p.instance_id == provider)
            .or_else(|| providers.iter().find(|p| p.driver == provider))
    }

    /// The name people know a model by, or its id when the server didn't list it.
    pub fn model_name(&self, selection: &ModelSelection) -> String {
        Self::model_name_in(self.providers.as_slice(), selection)
    }

    pub fn model_name_for_target(
        &self,
        target_tid: Option<&str>,
        selection: &ModelSelection,
    ) -> String {
        Self::model_name_in(self.providers_for_target(target_tid), selection)
    }

    fn model_name_in(providers: &[ServerProvider], selection: &ModelSelection) -> String {
        let provider = selection.provider_label();
        providers
            .iter()
            .find(|p| p.instance_id == provider || p.driver == provider)
            .and_then(|p| p.models.iter().find(|m| m.slug == selection.model))
            .map(|m| m.short_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&m.name))
            .filter(|name| !name.is_empty())
            .map_or_else(|| selection.display_label(), str::to_owned)
    }

    /// [`Self::model_name`] for a model id on its own, as usage reports it.
    pub fn model_name_for_slug(&self, slug: &str) -> String {
        self.providers
            .iter()
            .flat_map(|p| &p.models)
            .find(|m| m.slug == slug && !m.name.is_empty())
            .map_or_else(|| slug.to_owned(), |m| m.name.clone())
    }

    pub fn available_models(&self) -> Vec<(String, ModelSelection)> {
        let mut out = Vec::new();
        // The first one is what a new thread starts with, so what can't run comes last.
        let mut providers: Vec<_> = self.providers.iter().filter(|p| p.is_usable()).collect();
        providers.sort_by_key(|p| p.health().cannot_run());
        for p in providers {
            for m in &p.models {
                if m.is_legacy == Some(true) {
                    continue;
                }
                let label = format!("{} · {}", p.label(), m.short_name.as_deref().unwrap_or(&m.name));
                out.push((label, ModelSelection::new(&p.instance_id, &m.slug)));
            }
        }
        if out.is_empty() {
            out.push((
                "Claude Code · Sonnet 4.6".to_owned(),
                ModelSelection::new("claude-code", "claude-sonnet-4-6"),
            ));
            out.push((
                "Codex · GPT-5.4".to_owned(),
                ModelSelection::new("codex", "gpt-5.4"),
            ));
        }
        out
    }

    pub fn toggle_project_collapsed(&mut self, project_id: &str) {
        toggle_set(&mut self.collapsed_projects, project_id);
    }

    pub fn toggle_reasoning(&mut self, id: &str) {
        toggle_set(&mut self.expanded_reasoning, id);
    }

    pub fn toggle_command(&mut self, id: &str) {
        toggle_set(&mut self.expanded_commands, id);
    }

    pub fn toggle_command_output(&mut self, id: &str) {
        if !self.expanded_command_outputs.remove(id) {
            self.expanded_command_outputs.insert(id.to_owned());
        }
    }

    /// Opens or closes a command that runs.
    pub fn toggle_live_command(&mut self, id: &str) {
        self.toggle_command(id);
        if self.expanded_commands.contains(id) {
            self.commands_read_live.insert(id.to_owned());
        } else {
            self.commands_read_live.remove(id);
        }
    }

    pub fn toggle_work_group(&mut self, id: &str) {
        toggle_set(&mut self.expanded_work_groups, id);
    }

    /// Like [`Self::toggle_work_group`], for a group that may be open for the commands in
    /// `read_live`.
    pub fn toggle_command_group(&mut self, id: &str, read_live: &[String]) {
        if read_live.is_empty() {
            self.toggle_work_group(id);
            return;
        }
        self.expanded_work_groups.remove(id);
        for command in read_live {
            self.commands_read_live.remove(command);
        }
    }

    pub fn toggle_todo(&mut self, id: &str) {
        toggle_set(&mut self.expanded_todos, id);
    }

    pub fn toggle_automation_message(&mut self, id: &str) {
        toggle_set(&mut self.expanded_automation_messages, id);
    }

    /// Returns the display title of a scheduled task by id, if loaded and non-empty.
    pub fn scheduled_task_title(&self, task_id: &str) -> Option<&str> {
        self.scheduled_tasks
            .iter()
            .find(|t| t.id == task_id)
            .map(|t| t.title.trim())
            .filter(|t| !t.is_empty())
    }

    /// Subscribes to scheduled tasks on demand when an open timeline contains an automation
    /// message so its folded header can display the automation's title (matching Electron's
    /// `useScheduledTaskTitle`).
    pub fn ensure_scheduled_tasks_for_timeline(&mut self, thread_id: &str) {
        if !self.connection.is_live()
            || self.bridge.is_none()
            || self.scheduled_tasks_subscribed
            || self.scheduled_tasks_feed == FeedState::Ready
        {
            return;
        }
        let has_automation_task = self.timelines.get(thread_id).is_some_and(|items| {
            items.iter().any(|it| {
                matches!(
                    it,
                    TimelineItem::UserMessage {
                        automation: Some(auto),
                        ..
                    } if auto.scheduled_task_id.is_some()
                )
            })
        });
        if has_automation_task {
            self.scheduled_tasks_subscribed = true;
            self.scheduled_tasks_feed = FeedState::Loading;
            self.send_live(ClientCommand::SubscribeScheduledTasks);
        }
    }
}

/// Builds a crisp 36x36 monochrome template icon (18x18 pt @2x) for the OS menu bar / tray.
fn build_tray_template_icon() -> rune::TrayIcon {
    const W: usize = 36;
    const H: usize = 36;
    let mut rgba = vec![0u8; W * H * 4];
    let mut set_px = |x: usize, y: usize, a: u8| {
        if x < W && y < H {
            let i = (y * W + x) * 4;
            rgba[i] = 0;
            rgba[i + 1] = 0;
            rgba[i + 2] = 0;
            rgba[i + 3] = a;
        }
    };
    // Rounded outer terminal frame.
    for y in 4..32 {
        for x in 4..32 {
            let corner = !(7..=28).contains(&x) && !(7..=28).contains(&y);
            let on_border = x <= 6 || x >= 29 || y <= 6 || y >= 29;
            if on_border && !corner {
                set_px(x, y, 255);
            }
        }
    }
    // Crisp `>_` prompt glyph inside the frame.
    for step in 0..6 {
        for dy in 0..3 {
            set_px(10 + step, 13 + step + dy, 255);
            set_px(10 + step, 23 - step - dy, 255);
        }
    }
    for x in 18..26 {
        for y in 22..25 {
            set_px(x, y, 255);
        }
    }
    rune::TrayIcon::rgba(W as u32, H as u32, rgba)
        .point_size(18.0, 18.0)
        .template(true)
}

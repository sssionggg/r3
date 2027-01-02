#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;

use rune::credentials::{CredentialError, Credentials};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use uuid::Uuid;

use crate::protocol::{
    CachedThreadPage, HostPressureDismissal, IssueEntry, ModelSelection, ProjectShell,
    PullRequestEntry, ThreadChange, ThreadPlace, ThreadProgress, ThreadShell,
    strip_transient_server_config_fields,
};
use crate::t3_connect::{DpopKeyPair, PersistedCloudAccount, RelayEnvironmentRecord};

/// Matches Electron's `QuitConfirmationMode` (`packages/contracts/src/settings.ts`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum QuitConfirmationMode {
    #[default]
    Hold,
    DoubleClick,
    Direct,
}

impl QuitConfirmationMode {
    pub const ALL: [Self; 3] = [Self::Hold, Self::DoubleClick, Self::Direct];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hold => "Hold ⌘Q",
            Self::DoubleClick => "Press twice",
            Self::Direct => "Quit immediately",
        }
    }
}

/// What r3 sends a system notification for while it is in the background.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AlertWhen {
    Never,
    /// A thread asks for something, or failed.
    NeedsYou,
    /// Also when a thread finishes.
    #[default]
    Always,
}

/// How open pull requests are grouped and ordered on the Pull Requests page.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PrSortOrder {
    /// Actionable status lanes (`Needs fixing`, `To review`, `Ready to merge`, `Waiting on others`,
    /// `Drafts`), sorted stably by creation order inside each lane so CI ticks never shuffle rows.
    #[default]
    Status,
    /// Grouped by tracked project, ordered by immutable PR number descending (zero lane jumps).
    Project,
    /// Flat list ordered by immutable creation timestamp / PR number descending.
    Newest,
    /// Flat list ordered by most recently updated descending.
    Updated,
}

impl PrSortOrder {
    pub const ALL: [Self; 4] = [Self::Status, Self::Project, Self::Newest, Self::Updated];

    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Project => "project",
            Self::Newest => "newest",
            Self::Updated => "updated",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Status => "By status",
            Self::Project => "By project",
            Self::Newest => "Newest first",
            Self::Updated => "Recently updated",
        }
    }
}

/// A change to a thread that the server hasn't confirmed. It outlives a lost connection and r3
/// itself, and is made on the server once that can be reached.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedThreadChange {
    pub environment_id: String,
    pub thread_id: String,
    /// The server does it once however often it hears of it.
    pub command_id: String,
    pub change: ThreadChange,
    /// The thread as the server had it before, when it was in the list.
    #[serde(default)]
    pub before: Option<(ThreadPlace, ThreadProgress)>,
    /// Where the change left the thread here.
    #[serde(default)]
    pub after: ThreadPlace,
    /// The server may already have heard of it.
    #[serde(default)]
    pub tried: bool,
}

/// Reads what this version knows of a list, so that one entry from a newer r3 doesn't cost the
/// user everything else in the file.
fn known_entries<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned,
{
    let entries = Vec::<Value>::deserialize(deserializer)?;
    Ok(entries.into_iter().filter_map(|entry| serde_json::from_value(entry).ok()).collect())
}

/// Saved SSH tunnel target for remote T3 Code servers reached over SSH local port forwarding.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedSshTarget {
    pub host: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default = "default_remote_t3_port")]
    pub remote_port: u16,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub bearer_token: String,
}

impl fmt::Debug for SavedSshTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedSshTarget")
            .field("host", &self.host)
            .field("user", &self.user)
            .field("ssh_port", &self.ssh_port)
            .field("remote_port", &self.remote_port)
            .field("label", &self.label)
            .field("environment_id", &self.environment_id)
            .field("bearer_token", &if self.bearer_token.is_empty() { "<empty>" } else { "[REDACTED]" })
            .finish()
    }
}

impl SavedSshTarget {
    /// Whether this is the server `target` reaches: the same account, on the same ports.
    pub fn is_target(&self, target: &crate::ssh::SshTunnelTarget) -> bool {
        self.host == target.host
            && self.user == target.user
            && self.ssh_port == target.ssh_port
            && self.remote_port == target.remote_port
    }

    pub(crate) fn vault_key(&self) -> String {
        let user = self.user.as_deref().unwrap_or("");
        let ssh_port = self.ssh_port.unwrap_or(22);
        format!("{user}@{}:{ssh_port}:{}", self.host, self.remote_port)
    }
}

fn default_remote_t3_port() -> u16 {
    crate::ssh::DEFAULT_REMOTE_T3_PORT
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedEnvironment {
    pub id: String,
    pub label: String,
    pub base_url: String,
    #[serde(default)]
    pub bearer_token: String,
    #[serde(default)]
    pub managed_local: bool,
    /// Enforces HTTPS downgrade protection: tokens paired over HTTPS are never sent over plain HTTP.
    #[serde(default)]
    pub paired_over_https: bool,
}

impl fmt::Debug for SavedEnvironment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedEnvironment")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("base_url", &self.base_url)
            .field("bearer_token", &if self.bearer_token.is_empty() { "<empty>" } else { "[REDACTED]" })
            .field("managed_local", &self.managed_local)
            .field("paired_over_https", &self.paired_over_https)
            .finish()
    }
}

/// Cached 1-hour DPoP-bound T3 Connect host session (mirrors Electron's `RemoteDpopAccessToken`).
/// Bound to `dpop_key_pkcs8`, never self-renewed on the host, and cleared on sign-out/revocation.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedConnectHostSession {
    pub environment_id: String,
    #[serde(default)]
    pub account_id: String,
    pub label: String,
    pub http_base_url: String,
    pub ws_base_url: String,
    pub access_token: String,
    pub expires_at_epoch_ms: u64,
    pub dpop_thumbprint: String,
}

impl fmt::Debug for PersistedConnectHostSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersistedConnectHostSession")
            .field("environment_id", &self.environment_id)
            .field("account_id", &self.account_id)
            .field("label", &self.label)
            .field("http_base_url", &self.http_base_url)
            .field("ws_base_url", &self.ws_base_url)
            .field("access_token", &if self.access_token.is_empty() { "<empty>" } else { "[REDACTED]" })
            .field("expires_at_epoch_ms", &self.expires_at_epoch_ms)
            .field("dpop_thumbprint", &self.dpop_thumbprint)
            .finish()
    }
}

/// Display mode for Settings -> Environments (matches Electron's Map / List toggle).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum EnvironmentsViewMode {
    #[default]
    Map,
    List,
}

/// Transport classification for an environment route (priority order matches `t3code/routes.ts`).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum RouteKind {
    Loopback,
    Lan,
    Tailnet,
    Vpn,
    #[default]
    Public,
    Ssh,
    Relay,
}

impl RouteKind {
    pub const fn rank(self) -> u8 {
        match self {
            Self::Loopback => 0,
            Self::Lan => 1,
            Self::Tailnet | Self::Vpn => 2,
            Self::Public => 3,
            Self::Ssh => 4,
            Self::Relay => 5,
        }
    }

    pub const fn is_nearby(self) -> bool {
        matches!(self, Self::Loopback | Self::Lan)
    }
}

/// How a catalog route authenticates to its host.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RouteAuth {
    #[default]
    None,
    Bearer {
        #[serde(default)]
        token: String,
        #[serde(default)]
        paired_over_https: bool,
        /// When learned from another paired bearer route, references that route's id so we reuse
        /// its credential and honor its HTTPS-downgrade rules.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        shared_from_route_id: Option<String>,
    },
    T3Connect,
}

impl fmt::Debug for RouteAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => write!(f, "None"),
            Self::Bearer {
                token,
                paired_over_https,
                shared_from_route_id,
            } => f
                .debug_struct("Bearer")
                .field("token", &if token.is_empty() { "<empty>" } else { "[REDACTED]" })
                .field("paired_over_https", paired_over_https)
                .field("shared_from_route_id", shared_from_route_id)
                .finish(),
            Self::T3Connect => write!(f, "T3Connect"),
        }
    }
}

/// One transport route to reach a `CatalogEnvironment` (e.g. `LAN` [In use] + `T3 Connect` [Standby]).
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogRoute {
    pub id: String,
    #[serde(default)]
    pub kind: RouteKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_target: Option<SavedSshTarget>,
    #[serde(default)]
    pub auth: RouteAuth,
    /// Automatically discovered from `ServerConfig.directEndpoints` rather than manually added.
    #[serde(default)]
    pub learned: bool,
    /// Host confirmed this address belongs to a Tailscale tailnet (`kind == "tailnet"`).
    #[serde(default)]
    pub tailscale_network: bool,
    /// True for a managed local `t3 serve` process started by r3.
    #[serde(default)]
    pub managed_local: bool,
}

impl fmt::Debug for CatalogRoute {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogRoute")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("base_url", &self.base_url)
            .field("ssh_target", &self.ssh_target)
            .field("auth", &self.auth)
            .field("learned", &self.learned)
            .field("tailscale_network", &self.tailscale_network)
            .field("managed_local", &self.managed_local)
            .finish()
    }
}

/// One saved environment in r3's simultaneous multi-environment catalog.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogEnvironment {
    pub environment_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_kind: Option<String>,
    /// True for the local machine environment (controlled by the Local environment toggle).
    #[serde(default)]
    pub is_local: bool,
    /// Whether r3 keeps a live simultaneous connection open to this environment.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Pinned environments appear first in Settings -> Environments -> List view.
    #[serde(default)]
    pub pinned: bool,
    /// Candidate routes ordered by connection preference / failover priority.
    #[serde(default)]
    pub routes: Vec<CatalogRoute>,
}

fn default_true() -> bool {
    true
}

/// One observed quota-remaining reading for a provider limit window, plotted as a burndown curve.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageLimitSample {
    pub at_secs: i64,
    pub remaining_pct: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_secs: Option<i64>,
}

/// A theme that is only light or only dark, and gave way to r3's own to switch to the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftTheme {
    pub name: String,
    /// What was picked for r3's own theme then.
    pub theme_override: Option<bool>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PersistedState {
    #[serde(default)]
    pub saved_environments: Vec<SavedEnvironment>,
    #[serde(default)]
    pub active_environment_id: Option<String>,
    /// Whether a theme that can be either is dark (`true`) or light. `None` follows the system.
    #[serde(default)]
    pub theme_override: Option<bool>,
    /// The theme that switching between light and dark left, to come back to.
    #[serde(default)]
    pub left_theme: Option<LeftTheme>,
    /// Reconnect to the last saved environment (or matching running local server) on startup.
    #[serde(default = "default_true")]
    pub auto_connect_on_startup: bool,
    #[serde(default = "default_true")]
    pub show_wake_recaps: bool,
    /// Show the slim bottom usage & daily quota target status bar.
    #[serde(default = "default_true")]
    pub show_usage_status_bar: bool,
    /// Local dates (`YYYY-MM-DD`) on which the user cleared their daily quota target (for streak).
    #[serde(default)]
    pub usage_quota_cleared_days: Vec<String>,
    /// Observed quota-remaining history keyed by `"{instance_id}/{window_id}"` for the Limits burndown curve.
    #[serde(default)]
    pub usage_limit_history: HashMap<String, Vec<UsageLimitSample>>,
    /// Local date of the last wake update offered in each environment.
    #[serde(default)]
    pub recap_wake_days: HashMap<String, String>,
    /// The script that ran last in each project.
    #[serde(default)]
    pub last_scripts: HashMap<String, String>,
    /// Unix timestamp (seconds) of the last observed user activity / sleep / quit, so a fresh
    /// morning launch after an overnight break still offers the daily update once.
    #[serde(default)]
    pub last_active_epoch_secs: Option<i64>,
    /// Signed-in T3 Connect Clerk native account session (stored in 0600 private state.json).
    #[serde(default)]
    pub cloud_account: Option<PersistedCloudAccount>,
    /// Persistent ES256 PKCS#8 DPoP keypair (base64) used to bind T3 Connect sessions and device approval.
    #[serde(default)]
    pub dpop_key_pkcs8: Option<String>,
    /// Last connected T3 Connect relay environment ID for seamless startup reconnect.
    #[serde(default)]
    pub last_connect_environment_id: Option<String>,
    /// Friendly label for `last_connect_environment_id` shown during cold-start reconnect.
    #[serde(default)]
    pub last_connect_environment_label: Option<String>,
    /// Cached 1-hour DPoP host sessions keyed by `environment_id` to skip Clerk/relay on warm restarts.
    #[serde(default)]
    pub cached_connect_sessions: HashMap<String, PersistedConnectHostSession>,
    /// Last-known linked T3 Connect machines persisted so the Connect modal never blanks out offline.
    #[serde(default)]
    pub cached_cloud_environments: Vec<RelayEnvironmentRecord>,
    /// When false (default), uses T3 Code's Lab Sidebar (flat chronological cards, project scope
    /// menu, thread groups, and bottom shelves). When true, groups threads into project folders.
    #[serde(default)]
    pub boring_sidebar_enabled: bool,
    /// When true (Nightly default), running/working threads collect in a bottom `Working` shelf
    /// so ready/done/needs-attention threads stay at the top of the inbox.
    #[serde(default = "default_true")]
    pub working_shelf_enabled: bool,
    /// Favorited model keys (`"{instance_id}::{slug}"`) shown in the Model Picker's Favorites tab.
    #[serde(default)]
    pub favorite_models: Vec<String>,
    /// Recent sidebar thread search queries (newest first, capped at 12).
    #[serde(default)]
    pub recent_searches: Vec<String>,
    /// Last-visited ISO timestamps per thread ID, matching Electron's `hasUnseenCompletion` ("Done").
    #[serde(default)]
    pub thread_last_visited_at: crate::tracked::TrackedMap<String, String>,
    /// Last model + options selected by the user, reused as the default for new threads.
    #[serde(default)]
    pub last_model_selection: Option<ModelSelection>,
    /// Last non-scratch project selected for new threads per server environment
    /// (`environment_id` -> `project_id`).
    #[serde(default)]
    pub last_project_by_env: HashMap<String, String>,
    /// Sticky per-model (keyed by `"{instance_id}::{slug}"`) option overrides (e.g. Thinking Level:
    /// Extra, Reasoning Effort: xhigh, Fast Mode) so re-picking a model remembers its settings.
    #[serde(default)]
    pub sticky_model_options: HashMap<String, Value>,
    /// Quit confirmation mode (`hold`, `double-click`, or `direct`), matching Electron's `QuitHold`.
    #[serde(default)]
    pub quit_confirmation_mode: QuitConfirmationMode,
    /// When true, closing the main window hides r3 to the menu bar / tray instead of quitting,
    /// matching upstream `keepRunningInTray`.
    #[serde(default)]
    pub keep_running_in_tray: bool,
    /// Recently used SSH tunnel targets for remote T3 Code servers.
    #[serde(default)]
    pub saved_ssh_targets: Vec<SavedSshTarget>,
    /// Sets conversations in smaller text with less space between lines and messages.
    #[serde(default)]
    pub compact_chat: bool,
    /// Folds brief background wake updates (subagents, pull requests, monitors) once a newer reply
    /// replaces them, matching upstream `foldBackgroundUpdates`.
    #[serde(default)]
    pub fold_background_updates: bool,
    /// Dedicated PR action thread per pull request (`"{repo_lower}#{number}"` -> `thread_id`) so
    /// subsequent review/fix rounds keep using the same forked PR thread instead of spawning a new
    /// one each time.
    #[serde(default)]
    pub pr_thread_memory: HashMap<String, String>,
    /// Schema version for `pr_thread_memory`. Version `2` stores ONLY dedicated forked/created PR
    /// action threads (never shared or original parent threads from older builds).
    #[serde(default)]
    pub pr_thread_memory_version: u8,
    /// New threads start in their own git worktree.
    #[serde(default)]
    pub new_thread_worktree: bool,
    /// New threads ask before running commands or editing files.
    #[serde(default)]
    pub new_thread_supervised: bool,
    /// Scheduled tasks and r3-launched automation setups (such as GitHub → Hub) may run
    /// unattended with `full-access`.
    #[serde(default)]
    pub scheduled_tasks_allow_full_access: bool,
    /// What the panels of a customized r3 may do without asking.
    #[serde(default)]
    pub panel_permissions: crate::custom::permission::Permissions,
    /// Preferred grouping & ordering for open pull requests on the Pull Requests page.
    #[serde(default)]
    pub pr_sort_order: PrSortOrder,
    #[serde(default)]
    pub alert_when: AlertWhen,
    /// Notifications make the system's sound.
    #[serde(default)]
    pub alert_sound: bool,
    /// Threads settled, snoozed, archived or read while the server couldn't be told.
    #[serde(default, deserialize_with = "known_entries")]
    pub queued_thread_changes: Vec<QueuedThreadChange>,
    /// User-configurable opt-in for publishing live agent activity, notifications, and Live
    /// Activities when linking a host to T3 Connect (defaults to off for privacy).
    #[serde(default)]
    pub t3_connect_publish_activity: bool,
    /// Require on-device macOS speech recognition rather than sending dictation audio to Apple
    /// servers (defaults to true).
    #[serde(default = "default_true")]
    pub dictation_on_device_only: bool,
    /// Servers whose threads are left out of the list of all servers' threads.
    #[serde(default)]
    pub hidden_servers: Vec<String>,
    /// The T3 Connect servers opened from this device, and what they are called.
    #[serde(default)]
    pub opened_connect_servers: HashMap<String, String>,
    /// Whether the local environment on this computer is enabled (mirrors Electron's Local
    /// environment toggle in Settings -> Environments).
    #[serde(default = "default_true")]
    pub local_environment_enabled: bool,
    /// Simultaneous multi-environment catalog with ordered failover routes per environment.
    #[serde(default)]
    pub environment_catalog: Vec<CatalogEnvironment>,
    /// Active view mode in Settings -> Environments (`map` or `list`).
    #[serde(default)]
    pub environments_view_mode: EnvironmentsViewMode,
    /// Environments hidden from the multi-environment sidebar filter.
    #[serde(default)]
    pub excluded_sidebar_environments: Vec<String>,
    /// Schema migration version for one-time legacy -> `environment_catalog` migration.
    #[serde(default)]
    pub catalog_migration_version: u32,
    /// Designated Master Thread ID per server environment (`environment_id` -> `thread_id`).
    #[serde(default)]
    pub master_threads: HashMap<String, String>,
    /// Pinned Home Master environment ID across multi-server setups so focusing another server
    /// does not swap the user's Master conversation.
    #[serde(default)]
    pub primary_master_env_id: Option<String>,
    /// Whether r3 opens directly on Hub (`⌘1`) on startup.
    #[serde(default = "default_true")]
    pub master_home_mode: bool,
    /// User-resized width and height `(w, h)` for the floating Master chatbox.
    #[serde(default)]
    pub master_chatbox_size: Option<(f32, f32)>,
    /// User-resized width for the docked Hub stream beside an open sheet.
    #[serde(default)]
    pub hub_dock_width: Option<f32>,
    /// Whether plain read rows in Hub compress to a single compact line (default `true`).
    #[serde(default = "default_true")]
    pub hub_compact_read_rows: bool,
    /// Whether the inline `Needs you` section in Hub is collapsed to its header bar.
    #[serde(default)]
    pub hub_needs_you_collapsed: bool,
    /// GitHub → Hub was set up once, so the Hub setup banner isn't offered again.
    #[serde(default)]
    pub github_onboarding_done: bool,
    /// The user closed or launched the one-line Hub banner that offers GitHub → Hub setup.
    #[serde(default)]
    pub github_setup_banner_hidden: bool,
    /// Where the custom events of a source land in Hub, whatever level they were pushed with.
    /// The keys are source names in lowercase.
    #[serde(default, deserialize_with = "known_entries")]
    pub hub_source_routes: Vec<HubSourceRoute>,
    /// Dismissed host overload / resource pressure warnings (episode or timed hides).
    #[serde(default, deserialize_with = "known_entries")]
    pub host_pressure_dismissals: Vec<HostPressureDismissal>,
}

impl PersistedState {
    /// The saved environment with this id.
    pub fn catalog_entry(&self, env_id: &str) -> Option<&CatalogEnvironment> {
        self.environment_catalog.iter().find(|e| e.environment_id == env_id)
    }

    pub fn catalog_entry_mut(&mut self, env_id: &str) -> Option<&mut CatalogEnvironment> {
        self.environment_catalog.iter_mut().find(|e| e.environment_id == env_id)
    }
}

/// The user's own rule for one source of custom Hub events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubSourceRoute {
    /// The source's name in lowercase.
    pub source: String,
    pub route: crate::hub_events::HubRoute,
}

impl fmt::Debug for PersistedState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PersistedState")
            .field("saved_environments", &self.saved_environments)
            .field("active_environment_id", &self.active_environment_id)
            .field("cloud_account", &self.cloud_account)
            .field("dpop_key_pkcs8", &self.dpop_key_pkcs8.as_ref().map(|_| "[REDACTED]"))
            .field("cached_connect_sessions", &self.cached_connect_sessions)
            .field("saved_ssh_targets", &self.saved_ssh_targets)
            .finish_non_exhaustive()
    }
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            saved_environments: Vec::new(),
            active_environment_id: None,
            theme_override: None,
            left_theme: None,
            auto_connect_on_startup: true,
            show_wake_recaps: true,
            show_usage_status_bar: true,
            usage_quota_cleared_days: Vec::new(),
            usage_limit_history: HashMap::new(),
            recap_wake_days: HashMap::new(),
            last_scripts: HashMap::new(),
            last_active_epoch_secs: None,
            cloud_account: None,
            dpop_key_pkcs8: None,
            last_connect_environment_id: None,
            last_connect_environment_label: None,
            cached_connect_sessions: HashMap::new(),
            cached_cloud_environments: Vec::new(),
            boring_sidebar_enabled: false,
            working_shelf_enabled: true,
            favorite_models: Vec::new(),
            recent_searches: Vec::new(),
            thread_last_visited_at: crate::tracked::TrackedMap::new(),
            last_model_selection: None,
            last_project_by_env: HashMap::new(),
            sticky_model_options: HashMap::new(),
            quit_confirmation_mode: QuitConfirmationMode::Hold,
            keep_running_in_tray: false,
            saved_ssh_targets: Vec::new(),
            compact_chat: false,
            fold_background_updates: false,
            pr_thread_memory: HashMap::new(),
            pr_thread_memory_version: 2,
            new_thread_worktree: false,
            new_thread_supervised: false,
            scheduled_tasks_allow_full_access: false,
            panel_permissions: Default::default(),
            pr_sort_order: PrSortOrder::Status,
            alert_when: AlertWhen::Always,
            alert_sound: false,
            queued_thread_changes: Vec::new(),
            t3_connect_publish_activity: false,
            dictation_on_device_only: true,
            hidden_servers: Vec::new(),
            opened_connect_servers: HashMap::new(),
            local_environment_enabled: true,
            environment_catalog: Vec::new(),
            environments_view_mode: EnvironmentsViewMode::Map,
            excluded_sidebar_environments: Vec::new(),
            catalog_migration_version: 0,
            master_threads: HashMap::new(),
            primary_master_env_id: None,
            master_home_mode: true,
            master_chatbox_size: None,
            hub_dock_width: None,
            hub_compact_read_rows: true,
            hub_needs_you_collapsed: false,
            github_onboarding_done: false,
            github_setup_banner_hidden: false,
            hub_source_routes: Vec::new(),
            host_pressure_dismissals: Vec::new(),
        }
    }
}

mod serde_arc {
    use std::sync::Arc;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(v: &Arc<T>, s: S) -> Result<S::Ok, S::Error> {
        v.as_ref().serialize(s)
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Arc<T>, D::Error> {
        T::deserialize(d).map(Arc::new)
    }
}

mod serde_opt_arc {
    use std::sync::Arc;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<T: Serialize, S: Serializer>(
        v: &Option<Arc<T>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            Some(inner) => inner.as_ref().serialize(s),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Arc<T>>, D::Error> {
        Option::<T>::deserialize(d).map(|opt| opt.map(Arc::new))
    }
}

/// Non-secret workspace metadata cached privately (`0600`) for instant frame-1 cold-start hydration
/// before the live network snapshot arrives. Never stores tokens, keys, or message contents.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WarmWorkspaceCache {
    pub environment_id: String,
    #[serde(default)]
    pub environment_label: String,
    #[serde(default)]
    pub projects: Vec<ProjectShell>,
    #[serde(default)]
    pub threads: Vec<ThreadShell>,
    #[serde(default)]
    pub pull_requests: Vec<PullRequestEntry>,
    #[serde(default)]
    pub pr_viewers: HashMap<String, String>,
    #[serde(default)]
    pub issues: Vec<IssueEntry>,
    /// Cached canonical `ServerConfig` JSON (transient fields stripped) used to compute
    /// `knownConfigDigest` on reconnect and warm restart so the server replies `snapshotUnchanged`.
    #[serde(default, with = "serde_opt_arc")]
    pub cached_server_config: Option<std::sync::Arc<Value>>,
}

/// Persisted bounded thread pages (`0600`) for instant open of threads that finished while the user
/// was viewing another thread or screen (mirrors `packages/client-runtime/src/state/idleThreadPages.ts`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CachedThreadPageEntry {
    pub saved_at_epoch_ms: u64,
    #[serde(with = "serde_arc")]
    pub page: std::sync::Arc<CachedThreadPage>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CachedThreadPages {
    pub environment_id: String,
    /// The `AppState::draft_server_key` the pages were read under. An `environment_id` is only what
    /// a server says about itself, so pages belong to the origin, SSH host, or account they came
    /// from. Empty in files from before this was kept, which counts as the bare environment ID.
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub pages: HashMap<String, CachedThreadPageEntry>,
}

impl CachedThreadPages {
    fn is_from(&self, env_id: &str, scope: &str) -> bool {
        !self.scope.is_empty() && self.environment_id == env_id && self.scope == scope
    }
}

pub const MAX_CACHED_THREAD_PAGES: usize = 24;

struct ThreadPageUpsert {
    env_id: String,
    scope: String,
    thread_id: String,
    page: std::sync::Arc<CachedThreadPage>,
    saved_at_epoch_ms: u64,
}

#[derive(Default)]
struct ThreadPagesPending {
    queued: Vec<ThreadPageUpsert>,
    /// Goes up whenever pages are forgotten, so a write under way doesn't bring them back.
    forgotten: u64,
}

struct ThreadPagesWriter {
    state: std::sync::Mutex<ThreadPagesPending>,
    wake: std::sync::Condvar,
}

fn thread_pages_writer() -> &'static ThreadPagesWriter {
    static WRITER: std::sync::OnceLock<ThreadPagesWriter> = std::sync::OnceLock::new();
    WRITER.get_or_init(|| {
        let writer = ThreadPagesWriter {
            state: std::sync::Mutex::new(ThreadPagesPending::default()),
            wake: std::sync::Condvar::new(),
        };
        if !cfg!(test) {
            let _ = std::thread::Builder::new()
                .name("r3-thread-pages".to_owned())
                .spawn(|| write_thread_pages(thread_pages_writer()));
        }
        writer
    })
}

fn write_thread_pages(w: &ThreadPagesWriter) {
    let mut store: Option<CachedThreadPages> = None;
    let mut seen_forgotten = 0;
    loop {
        let queued = {
            let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
            while guard.queued.is_empty() {
                if store.is_some() {
                    let (next, wait) = w
                        .wake
                        .wait_timeout(guard, std::time::Duration::from_secs(5))
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next;
                    if wait.timed_out() && guard.queued.is_empty() {
                        // Release the in-memory duplicate once idle after flushing.
                        store = None;
                    }
                } else {
                    guard = w.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
            }
            if guard.forgotten != seen_forgotten {
                seen_forgotten = guard.forgotten;
                store = None;
            }
            std::mem::take(&mut guard.queued)
        };
        let Some(path) = app_file_path("thread-pages.json") else { continue };
        let pages = store
            .get_or_insert_with(|| load_json_from::<CachedThreadPages>(&path).unwrap_or_default());
        let mut changed = false;
        for new in queued {
            changed |= apply_thread_page_upsert(
                pages,
                &new.env_id,
                &new.scope,
                &new.thread_id,
                new.page,
                new.saved_at_epoch_ms,
                false,
            );
        }
        if changed && let Ok(json) = serde_json::to_vec(pages) {
            let _ = write_private_atomic(&path, &json);
        }
        let guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.forgotten != seen_forgotten {
            let _ = fs::remove_file(&path);
        }
    }
}

/// Lets go of pages that are queued or held in memory. The caller removes the file.
fn forget_queued_thread_pages(env_id: Option<&str>) {
    let mut guard = thread_pages_writer()
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    guard.queued.retain(|q| env_id.is_some_and(|id| q.env_id != id));
    guard.forgotten += 1;
}

fn apply_thread_page_upsert(
    store: &mut CachedThreadPages,
    env_id: &str,
    scope: &str,
    thread_id: &str,
    page: std::sync::Arc<CachedThreadPage>,
    saved_at_epoch_ms: u64,
    force_replace: bool,
) -> bool {
    if !store.is_from(env_id, scope) {
        store.environment_id = env_id.to_owned();
        store.pages.clear();
    }
    store.scope = scope.to_owned();
    if !force_replace
        && let Some(existing) = store.pages.get(thread_id)
        && existing.page.snapshot_sequence >= page.snapshot_sequence
    {
        return false;
    }
    store.pages.insert(
        thread_id.to_owned(),
        CachedThreadPageEntry { saved_at_epoch_ms, page },
    );
    if store.pages.len() > MAX_CACHED_THREAD_PAGES {
        let mut by_age: Vec<(String, u64)> = store
            .pages
            .iter()
            .map(|(k, v)| (k.clone(), v.saved_at_epoch_ms))
            .collect();
        by_age.sort_by_key(|(_, ts)| *ts);
        let drop_count = store.pages.len() - MAX_CACHED_THREAD_PAGES;
        for (k, _) in by_age.into_iter().take(drop_count) {
            store.pages.remove(&k);
        }
    }
    true
}

/// Loads the persistent ES256 DPoP keypair from `state`, generating and saving one if missing.
pub fn ensure_dpop_key(state: &mut PersistedState, persist: bool) -> Result<Arc<DpopKeyPair>, String> {
    if let Some(encoded) = state.dpop_key_pkcs8.as_deref()
        && let Ok(key) = DpopKeyPair::from_pkcs8_b64(encoded)
    {
        return Ok(Arc::new(key));
    }
    let key = DpopKeyPair::generate()?;
    state.dpop_key_pkcs8 = Some(key.to_pkcs8_b64());
    if persist {
        save_state(state);
    }
    Ok(Arc::new(key))
}

fn config_root() -> Option<PathBuf> {
    // Tests must neither read what the user has saved nor write over it.
    if cfg!(test) {
        return None;
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
}

pub(crate) fn app_file_path(name: &str) -> Option<PathBuf> {
    Some(config_root()?.join("r3").join(name))
}

fn legacy_app_file_path(name: &str) -> Option<PathBuf> {
    Some(config_root()?.join("t3-desktop-rune").join(name))
}

pub(crate) fn load_json_from<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn load_json_with_legacy<T: DeserializeOwned>(name: &str) -> Option<T> {
    let path = app_file_path(name)?;
    if path.exists() {
        return load_json_from(&path);
    }
    // Preserve saved data when migrating from the legacy `t3-desktop-rune` config directory.
    load_json_from(&legacy_app_file_path(name)?)
}

/// The folder with unsent messages.
pub(crate) fn drafts_dir() -> Option<PathBuf> {
    app_file_path("drafts")
}

/// The folder with the user's changes to r3's own interface.
pub(crate) fn ui_dir() -> Option<PathBuf> {
    app_file_path("ui")
}

/// Retain the entire longest Usage window, including the first local midnight.
#[derive(Default, Serialize, Deserialize)]
pub struct RecentActivity {
    pub environments: HashMap<String, HashMap<String, crate::protocol::ThreadActivity>>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    last_save: Option<std::time::Instant>,
}

impl RecentActivity {
    pub fn load() -> Self {
        let mut log: Self = app_file_path("recap-activity.json")
            .as_deref()
            .and_then(load_json_from)
            .unwrap_or_default();
        log.prune(Self::cutoff());
        log
    }

    fn cutoff() -> i64 {
        use crate::protocol::{USAGE_HISTORY_DAYS, usage_start_day};
        let now = jiff::Zoned::now();
        usage_start_day(&now, USAGE_HISTORY_DAYS)
            .to_zoned(now.time_zone().clone())
            .map(|start| start.timestamp().as_millisecond())
            .unwrap_or_else(|_| {
                now.timestamp().as_millisecond() - i64::from(USAGE_HISTORY_DAYS) * 86_400_000
            })
    }

    fn prune(&mut self, cutoff: i64) {
        self.environments.retain(|_, threads| {
            threads.retain(|_, history| {
                let before = history.prompts.len() + history.runs.len();
                history.retain_since(cutoff);
                self.dirty |= before != history.prompts.len() + history.runs.len();
                !history.is_empty()
            });
            !threads.is_empty()
        });
    }

    pub fn record(
        &mut self,
        env: &str,
        thread: &str,
        mut incoming: crate::protocol::ThreadActivity,
    ) {
        incoming.retain_since(Self::cutoff());
        if !incoming.is_empty() && !env.is_empty() && !thread.is_empty() {
            self.dirty |= self
                .environments
                .entry(env.to_owned())
                .or_default()
                .entry(thread.to_owned())
                .or_default()
                .merge(incoming);
        }
    }

    pub fn flush(&mut self, force: bool) {
        if !self.dirty || (!force && self.last_save.is_some_and(|t| t.elapsed().as_secs() < 60)) {
            return;
        }
        self.prune(Self::cutoff());
        self.last_save = Some(std::time::Instant::now());
        if let Some(path) = app_file_path("recap-activity.json")
            && let Ok(bytes) = serde_json::to_vec(self)
            && write_private_atomic(&path, &bytes).is_ok()
        {
            self.dirty = false;
        }
    }
}

#[derive(Default)]
struct WarmCachePending {
    snapshot: Option<WarmWorkspaceCache>,
    server_config: Option<(String, std::sync::Arc<Value>)>,
}

struct WarmCacheWriter {
    state: std::sync::Mutex<WarmCachePending>,
    wake: std::sync::Condvar,
}

fn warm_cache_writer() -> &'static WarmCacheWriter {
    static WRITER: std::sync::OnceLock<WarmCacheWriter> = std::sync::OnceLock::new();
    WRITER.get_or_init(|| {
        let writer = WarmCacheWriter {
            state: std::sync::Mutex::new(WarmCachePending::default()),
            wake: std::sync::Condvar::new(),
        };
        if !cfg!(test) {
            let _ = std::thread::Builder::new()
                .name("r3-warm-cache".to_owned())
                .spawn(|| {
                    let w = warm_cache_writer();
                    loop {
                        let (snapshot, cfg_only) = {
                            let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
                            while guard.snapshot.is_none() && guard.server_config.is_none() {
                                guard = w.wake.wait(guard).unwrap_or_else(|e| e.into_inner());
                            }
                            (guard.snapshot.take(), guard.server_config.take())
                        };
                        if let Some(mut cache) = snapshot {
                            if cache.cached_server_config.is_none()
                                && let Some((env_id, cfg)) = cfg_only.as_ref()
                                && env_id == &cache.environment_id
                            {
                                cache.cached_server_config = Some(cfg.clone());
                            }
                            save_warm_cache(&cache);
                        } else if let Some((env_id, stripped)) = cfg_only {
                            let mut cache = load_warm_cache()
                                .filter(|c| c.environment_id == env_id)
                                .unwrap_or_else(|| WarmWorkspaceCache {
                                    environment_id: env_id,
                                    ..WarmWorkspaceCache::default()
                                });
                            cache.cached_server_config = Some(stripped);
                            save_warm_cache(&cache);
                        }
                    }
                });
        }
        writer
    })
}

type WarmServerConfigSlot = Option<(String, std::sync::Arc<Value>)>;

fn cached_server_config_mem() -> &'static std::sync::Mutex<WarmServerConfigSlot> {
    static MEM: std::sync::OnceLock<std::sync::Mutex<WarmServerConfigSlot>> =
        std::sync::OnceLock::new();
    MEM.get_or_init(|| std::sync::Mutex::new(None))
}

pub fn load_warm_cache() -> Option<WarmWorkspaceCache> {
    let cache: WarmWorkspaceCache = load_json_with_legacy("warm-cache.json")?;
    if let Some(cfg) = cache.cached_server_config.as_ref()
        && !cache.environment_id.is_empty()
    {
        *cached_server_config_mem()
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some((cache.environment_id.clone(), std::sync::Arc::clone(cfg)));
    }
    Some(cache)
}

pub fn save_warm_cache(cache: &WarmWorkspaceCache) {
    if let Some(path) = app_file_path("warm-cache.json") {
        let _ = save_warm_cache_to(&path, cache);
    }
}

/// Persists `cache` off the UI thread with latest-wins coalescing so rapid PR/thread updates never
/// stall input or frame rendering on JSON serialization or atomic disk flushes.
pub fn save_warm_cache_async(mut cache: WarmWorkspaceCache) {
    if cfg!(test) || cache.environment_id.is_empty() {
        return;
    }
    if cache.cached_server_config.is_none()
        && let Some((env_id, cfg)) = cached_server_config_mem()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        && env_id == &cache.environment_id
    {
        cache.cached_server_config = Some(std::sync::Arc::clone(cfg));
    }
    let w = warm_cache_writer();
    {
        let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.snapshot = Some(cache);
    }
    w.wake.notify_one();
}

pub fn save_warm_cache_to(path: &Path, cache: &WarmWorkspaceCache) -> std::io::Result<()> {
    let json = serde_json::to_vec(cache).map_err(std::io::Error::other)?;
    write_private_atomic(path, &json)
}

/// Loads a cached canonical `ServerConfig` JSON matching `expected_env_id` for `knownConfigDigest`.
pub fn load_cached_server_config(expected_env_id: &str) -> Option<Value> {
    if expected_env_id.is_empty() {
        return None;
    }
    if let Some((env_id, cfg)) = cached_server_config_mem()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        && env_id == expected_env_id
    {
        return Some((**cfg).clone());
    }
    let cache = load_warm_cache()?;
    if cache.environment_id != expected_env_id {
        return None;
    }
    cache.cached_server_config.map(|arc| (*arc).clone())
}

/// Updates only `cached_server_config` inside `warm-cache.json` (preserving workspace rows).
pub fn save_cached_server_config(env_id: &str, raw_config: &Value) {
    if env_id.is_empty() {
        return;
    }
    let stripped = std::sync::Arc::new(strip_transient_server_config_fields(raw_config));
    *cached_server_config_mem()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) =
        Some((env_id.to_owned(), std::sync::Arc::clone(&stripped)));
    if cfg!(test) {
        return;
    }
    let w = warm_cache_writer();
    {
        let mut guard = w.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(snap) = guard.snapshot.as_mut()
            && snap.environment_id == env_id
        {
            snap.cached_server_config = Some(std::sync::Arc::clone(&stripped));
        }
        guard.server_config = Some((env_id.to_owned(), stripped));
    }
    w.wake.notify_one();
}

/// The pages kept for `expected_env_id`, if they were read under one of `scopes`.
pub fn load_cached_thread_pages(expected_env_id: &str, scopes: &[String]) -> CachedThreadPages {
    if expected_env_id.is_empty() {
        return CachedThreadPages::default();
    }
    let Some(path) = app_file_path("thread-pages.json") else {
        return CachedThreadPages::default();
    };
    load_cached_thread_pages_from(&path, expected_env_id, scopes)
}

pub fn load_cached_thread_pages_from(
    path: &Path,
    expected_env_id: &str,
    scopes: &[String],
) -> CachedThreadPages {
    load_json_from::<CachedThreadPages>(path)
        .filter(|pages| scopes.iter().any(|scope| pages.is_from(expected_env_id, scope)))
        .unwrap_or_default()
}

/// Enqueues a compact bounded thread page into `thread-pages.json` only if no entry exists or
/// the new `snapshot_sequence` is strictly newer (monotonic guard, matching `09_connection-runtime.md`).
/// Reads and writes of the file happen off-thread, so neither the window nor a network worker
/// stalls on them.
pub fn upsert_cached_thread_page(
    env_id: &str,
    scope: &str,
    thread_id: &str,
    page: std::sync::Arc<CachedThreadPage>,
    saved_at_epoch_ms: u64,
) {
    if cfg!(test) || env_id.is_empty() || scope.is_empty() || thread_id.is_empty() {
        return;
    }
    let w = thread_pages_writer();
    w.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .queued
        .push(ThreadPageUpsert {
            env_id: env_id.to_owned(),
            scope: scope.to_owned(),
            thread_id: thread_id.to_owned(),
            page,
            saved_at_epoch_ms,
        });
    w.wake.notify_one();
}

#[cfg(test)]
pub fn upsert_cached_thread_page_at(
    path: &Path,
    (env_id, scope): (&str, &str),
    thread_id: &str,
    page: std::sync::Arc<CachedThreadPage>,
    saved_at_epoch_ms: u64,
    force_replace: bool,
) -> bool {
    let mut store = load_json_from::<CachedThreadPages>(path).unwrap_or_default();
    if !apply_thread_page_upsert(
        &mut store,
        env_id,
        scope,
        thread_id,
        page,
        saved_at_epoch_ms,
        force_replace,
    ) {
        return false;
    }
    if let Ok(json) = serde_json::to_vec(&store) {
        let _ = write_private_atomic(path, &json);
    }
    true
}

pub fn clear_warm_cache() {
    forget_queued_thread_pages(None);
    {
        let mut guard = warm_cache_writer()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.snapshot = None;
        guard.server_config = None;
    }
    *cached_server_config_mem()
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    for name in [
        "recap-activity.json",
        "master-stream.json",
        "hub-events.json",
        "warm-cache.json",
        "thread-pages.json",
    ] {
        if let Some(path) = app_file_path(name) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Removes cached workspace metadata, thread pages, and recap activity belonging to `env_id`
/// when a saved server is forgotten.
pub fn clear_warm_cache_for_env(env_id: &str) {
    if env_id.is_empty() {
        return;
    }
    forget_queued_thread_pages(Some(env_id));
    {
        let mut guard = warm_cache_writer()
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard
            .snapshot
            .as_ref()
            .is_some_and(|s| s.environment_id == env_id)
        {
            guard.snapshot = None;
        }
        if guard
            .server_config
            .as_ref()
            .is_some_and(|(id, _)| id == env_id)
        {
            guard.server_config = None;
        }
    }
    {
        let mut mem = cached_server_config_mem()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if mem.as_ref().is_some_and(|(id, _)| id == env_id) {
            *mem = None;
        }
    }
    if let Some(path) = app_file_path("warm-cache.json")
        && let Some(cache) = load_json_from::<WarmWorkspaceCache>(&path)
        && cache.environment_id == env_id
    {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = app_file_path("thread-pages.json")
        && let Ok(raw) = fs::read_to_string(&path)
        && let Ok(pages) = serde_json::from_str::<CachedThreadPages>(&raw)
        && pages.environment_id == env_id
    {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = app_file_path("recap-activity.json")
        && let Some(mut log) = load_json_from::<RecentActivity>(&path)
        && log.environments.remove(env_id).is_some()
        && let Ok(bytes) = serde_json::to_vec(&log)
    {
        let _ = write_private_atomic(&path, &bytes);
    }
    crate::app::master_feed::forget_master_stream_env_on_disk(env_id);
}

#[cfg(unix)]
fn tighten_dir_permissions(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn tighten_dir_permissions(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("state path has no parent"))?;
    fs::create_dir_all(parent)?;
    tighten_dir_permissions(parent)?;

    let tmp_path = parent.join(format!(".state-{}.tmp", Uuid::new_v4()));

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp_path)?
    };

    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&tmp_path)?;

    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

const VAULT_SERVICE: &str = "dev.siong.r3.credentials";
const VAULT_ACCOUNT: &str = "vault-v1";

/// Encrypted-at-rest credential bundle stored in the OS credential store (macOS Keychain,
/// Windows Credential Manager, Linux Secret Service via Rune's `Credentials`) so `state.json`
/// stays free of bearer tokens, Clerk session tokens, and the DPoP private key.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct SecretVault {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dpop_key_pkcs8: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cloud_client_token: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env_tokens: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ssh_tokens: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    connect_access_tokens: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    catalog_route_tokens: BTreeMap<String, String>,
}

impl SecretVault {
    fn is_empty(&self) -> bool {
        self.dpop_key_pkcs8.as_deref().is_none_or(str::is_empty)
            && self.cloud_client_token.as_deref().is_none_or(str::is_empty)
            && self.env_tokens.is_empty()
            && self.ssh_tokens.is_empty()
            && self.connect_access_tokens.is_empty()
            && self.catalog_route_tokens.is_empty()
    }
}

fn catalog_route_vault_key(env_id: &str, route_id: &str) -> String {
    format!("{env_id}::{route_id}")
}

fn catalog_route_ssh_vault_key(env_id: &str, route_id: &str) -> String {
    format!("{env_id}::{route_id}::ssh")
}

fn extract_secrets(state: &PersistedState) -> (PersistedState, SecretVault) {
    let mut public = state.clone();
    let mut vault = SecretVault {
        dpop_key_pkcs8: public.dpop_key_pkcs8.take().filter(|s| !s.is_empty()),
        ..SecretVault::default()
    };
    if let Some(acct) = public.cloud_account.as_mut()
        && !acct.client_token.is_empty()
    {
        vault.cloud_client_token = Some(std::mem::take(&mut acct.client_token));
    }
    for env in &mut public.saved_environments {
        if !env.bearer_token.is_empty() {
            vault.env_tokens.insert(env.base_url.clone(), std::mem::take(&mut env.bearer_token));
        }
    }
    for ssh in &mut public.saved_ssh_targets {
        if !ssh.bearer_token.is_empty() {
            vault.ssh_tokens.insert(ssh.vault_key(), std::mem::take(&mut ssh.bearer_token));
        }
    }
    for (env_id, sess) in &mut public.cached_connect_sessions {
        if !sess.access_token.is_empty() {
            vault
                .connect_access_tokens
                .insert(env_id.clone(), std::mem::take(&mut sess.access_token));
        }
    }
    for env in &mut public.environment_catalog {
        for route in &mut env.routes {
            if let RouteAuth::Bearer { token, .. } = &mut route.auth
                && !token.is_empty()
            {
                vault.catalog_route_tokens.insert(
                    catalog_route_vault_key(&env.environment_id, &route.id),
                    std::mem::take(token),
                );
            }
            if let Some(ssh) = route.ssh_target.as_mut()
                && !ssh.bearer_token.is_empty()
            {
                vault.catalog_route_tokens.insert(
                    catalog_route_ssh_vault_key(&env.environment_id, &route.id),
                    std::mem::take(&mut ssh.bearer_token),
                );
            }
        }
    }
    (public, vault)
}

fn merge_secrets(state: &mut PersistedState, vault: &SecretVault) {
    if let Some(key) = vault.dpop_key_pkcs8.as_ref().filter(|s| !s.is_empty()) {
        state.dpop_key_pkcs8 = Some(key.clone());
    }
    if let (Some(acct), Some(tok)) = (
        state.cloud_account.as_mut(),
        vault.cloud_client_token.as_ref().filter(|s| !s.is_empty()),
    ) {
        acct.client_token = tok.clone();
    }
    for env in &mut state.saved_environments {
        if let Some(tok) = vault.env_tokens.get(&env.base_url) {
            env.bearer_token = tok.clone();
        }
    }
    for ssh in &mut state.saved_ssh_targets {
        if let Some(tok) = vault.ssh_tokens.get(&ssh.vault_key()) {
            ssh.bearer_token = tok.clone();
        }
    }
    for (env_id, sess) in &mut state.cached_connect_sessions {
        if let Some(tok) = vault.connect_access_tokens.get(env_id) {
            sess.access_token = tok.clone();
        }
    }
    for env in &mut state.environment_catalog {
        for route in &mut env.routes {
            if let RouteAuth::Bearer { token, .. } = &mut route.auth
                && let Some(tok) = vault
                    .catalog_route_tokens
                    .get(&catalog_route_vault_key(&env.environment_id, &route.id))
            {
                *token = tok.clone();
            }
            if let Some(ssh) = route.ssh_target.as_mut()
                && let Some(tok) = vault
                    .catalog_route_tokens
                    .get(&catalog_route_ssh_vault_key(&env.environment_id, &route.id))
            {
                ssh.bearer_token = tok.clone();
            }
        }
    }
}

fn use_os_credential_store() -> bool {
    !cfg!(test)
        && !std::env::var("R3_CREDENTIAL_STORE")
            .is_ok_and(|v| v.eq_ignore_ascii_case("file"))
}

enum VaultJob {
    SavePublic {
        path: PathBuf,
        state: Box<PersistedState>,
    },
    Save {
        bytes: Option<Vec<u8>>,
        public_path: PathBuf,
        public_state: Box<PersistedState>,
        fallback_state: Box<PersistedState>,
    },
    Flush(mpsc::Sender<()>),
}

struct VaultWriter {
    tx: mpsc::Sender<VaultJob>,
    _handle: JoinHandle<()>,
}

static VAULT_UNSUPPORTED: AtomicBool = AtomicBool::new(false);
static VAULT_UNREADABLE: AtomicBool = AtomicBool::new(false);
static LAST_VAULT_HASH: OnceLock<Mutex<Option<Option<[u8; 32]>>>> = OnceLock::new();
static VAULT_WRITER: OnceLock<Mutex<Option<VaultWriter>>> = OnceLock::new();

fn vault_bytes_hash(bytes: Option<&[u8]>) -> Option<[u8; 32]> {
    bytes.map(|b| {
        let d = ring::digest::digest(&ring::digest::SHA256, b);
        let mut out = [0u8; 32];
        out.copy_from_slice(d.as_ref());
        out
    })
}

/// True when the OS credential store could not be read or parsed on startup, so existing saved
/// credentials must not be overwritten or silently replaced.
pub fn is_credential_vault_unreadable() -> bool {
    VAULT_UNREADABLE.load(Ordering::Acquire)
}

fn last_vault_hash() -> &'static Mutex<Option<Option<[u8; 32]>>> {
    LAST_VAULT_HASH.get_or_init(|| Mutex::new(None))
}

fn write_vault_sync(creds: &Credentials, bytes: Option<&[u8]>) -> Result<(), CredentialError> {
    match bytes {
        Some(secret) => creds.write_account(VAULT_SERVICE, VAULT_ACCOUNT, secret),
        None => creds.delete_account(VAULT_SERVICE, VAULT_ACCOUNT).map(|_| ()),
    }
}

fn ensure_vault_writer() -> mpsc::Sender<VaultJob> {
    let slot = VAULT_WRITER.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(writer) = guard.as_ref() {
        return writer.tx.clone();
    }
    let (tx, rx) = mpsc::channel::<VaultJob>();
    let handle = std::thread::Builder::new()
        .name("r3-cred-vault".to_owned())
        .spawn(move || {
            let mut creds: Option<Credentials> = None;
            let mut pending_next: Option<VaultJob> = None;
            loop {
                let job = match pending_next.take() {
                    Some(job) => job,
                    None => match rx.recv() {
                        Ok(job) => job,
                        Err(_) => break,
                    },
                };
                match job {
                    VaultJob::SavePublic { path, mut state } => {
                        // Coalesce consecutive public-only state writes so bursts of UI actions
                        // only serialize and fsync the latest snapshot once.
                        while let Ok(more) = rx.try_recv() {
                            match more {
                                VaultJob::SavePublic { path: next_path, state: next_state }
                                    if next_path == path =>
                                {
                                    state = next_state;
                                }
                                other => {
                                    pending_next = Some(other);
                                    break;
                                }
                            }
                        }
                        let _ = save_state_to(&path, &state);
                    }
                    VaultJob::Save {
                        mut bytes,
                        mut public_path,
                        mut public_state,
                        mut fallback_state,
                    } => {
                        // Coalesce queued vault saves so rapid add-then-forget sequences always
                        // persist the newest secret state without skipping vault deletion.
                        while let Ok(more) = rx.try_recv() {
                            match more {
                                VaultJob::Save {
                                    bytes: next_bytes,
                                    public_path: next_path,
                                    public_state: next_public,
                                    fallback_state: next_fallback,
                                } if next_path == public_path => {
                                    bytes = next_bytes;
                                    public_path = next_path;
                                    public_state = next_public;
                                    fallback_state = next_fallback;
                                }
                                other => {
                                    pending_next = Some(other);
                                    break;
                                }
                            }
                        }
                        let next_hash = vault_bytes_hash(bytes.as_deref());
                        let unchanged = last_vault_hash()
                            .lock()
                            .map(|last| last.as_ref() == Some(&next_hash))
                            .unwrap_or(false);
                        if unchanged {
                            let _ = save_state_to(&public_path, &public_state);
                        } else {
                            let creds = creds.get_or_insert_with(Credentials::system);
                            match write_vault_sync(creds, bytes.as_deref()) {
                                Ok(()) => {
                                    if let Ok(mut last) = last_vault_hash().lock() {
                                        *last = Some(next_hash);
                                    }
                                    let _ = save_state_to(&public_path, &public_state);
                                }
                                Err(CredentialError::Unsupported) => {
                                    VAULT_UNSUPPORTED.store(true, Ordering::Release);
                                    let _ = save_state_to(&public_path, &fallback_state);
                                }
                                Err(err) => {
                                    eprintln!(
                                        "[r3] Failed to update OS credential store ({err}); keeping prior vault snapshot and leaving state.json free of plaintext secrets."
                                    );
                                }
                            }
                        }
                    }
                    VaultJob::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })
        .expect("spawn credential vault writer");
    let tx_clone = tx.clone();
    *guard = Some(VaultWriter {
        tx,
        _handle: handle,
    });
    tx_clone
}

/// Waits for any queued OS credential-store writes to complete before exiting.
pub fn flush_credential_vault() {
    let Some(slot) = VAULT_WRITER.get() else {
        return;
    };
    let tx = {
        let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|w| w.tx.clone())
    };
    if let Some(tx) = tx {
        let (done_tx, done_rx) = mpsc::channel();
        if tx.send(VaultJob::Flush(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(3));
        }
    }
}

fn scrub_legacy_files() {
    for name in ["state.json", "warm-cache.json", "thread-pages.json", "recap-activity.json"] {
        if let Some(path) = legacy_app_file_path(name)
            && path.exists()
        {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn load_state() -> PersistedState {
    let Some(path) = app_file_path("state.json") else {
        return PersistedState::default();
    };
    let legacy = legacy_app_file_path("state.json");
    let from_legacy = !path.exists() && legacy.as_ref().is_some_and(|p| p.exists());
    let source_path = if from_legacy {
        legacy.as_deref().unwrap_or(&path)
    } else {
        &path
    };
    let store = use_os_credential_store().then(Credentials::system);
    let state = load_state_with_store(source_path, &path, store.as_ref());
    if path.exists()
        && !is_credential_vault_unreadable()
        && (from_legacy || legacy.as_ref().is_some_and(|p| p.exists()))
    {
        scrub_legacy_files();
    }
    state
}

fn load_state_with_store(
    read_path: &Path,
    write_path: &Path,
    store: Option<&Credentials>,
) -> PersistedState {
    let mut state: PersistedState = load_json_from(read_path).unwrap_or_default();
    let (public_only, legacy_vault) = extract_secrets(&state);
    let had_plaintext = !legacy_vault.is_empty();

    if let Some(creds) = store {
        match creds.read_account(VAULT_SERVICE, VAULT_ACCOUNT) {
            Ok(Some(cred)) => {
                if let Ok(vault) = serde_json::from_slice::<SecretVault>(cred.secret()) {
                    VAULT_UNREADABLE.store(false, Ordering::Release);
                    merge_secrets(&mut state, &vault);
                    if let Ok(mut last) = last_vault_hash().lock() {
                        *last = Some(vault_bytes_hash(Some(cred.secret())));
                    }
                    // If state.json still contained legacy plaintext secrets (or came from legacy
                    // path), rewrite it immediately with secrets scrubbed.
                    if had_plaintext || read_path != write_path {
                        let (scrubbed, merged_vault) = extract_secrets(&state);
                        if merged_vault != vault {
                            if let Ok(bytes) = serde_json::to_vec(&merged_vault)
                                && write_vault_sync(creds, Some(&bytes)).is_ok()
                            {
                                if let Ok(mut last) = last_vault_hash().lock() {
                                    *last = Some(vault_bytes_hash(Some(&bytes)));
                                }
                                let _ = save_state_to(write_path, &scrubbed);
                            }
                        } else {
                            let _ = save_state_to(write_path, &scrubbed);
                        }
                    }
                    return state;
                }
                VAULT_UNREADABLE.store(true, Ordering::Release);
                eprintln!(
                    "[r3] OS credential store entry is malformed; leaving existing vault untouched."
                );
                return state;
            }
            Ok(None) => {
                if had_plaintext {
                    if let Ok(bytes) = serde_json::to_vec(&legacy_vault) {
                        match write_vault_sync(creds, Some(&bytes)) {
                            Ok(()) => {
                                VAULT_UNREADABLE.store(false, Ordering::Release);
                                if let Ok(mut last) = last_vault_hash().lock() {
                                    *last = Some(vault_bytes_hash(Some(&bytes)));
                                }
                                let _ = save_state_to(write_path, &public_only);
                            }
                            Err(CredentialError::Unsupported) => {
                                VAULT_UNSUPPORTED.store(true, Ordering::Release);
                                VAULT_UNREADABLE.store(false, Ordering::Release);
                                if read_path != write_path {
                                    let _ = save_state_to(write_path, &state);
                                }
                            }
                            Err(err) => {
                                VAULT_UNREADABLE.store(true, Ordering::Release);
                                eprintln!(
                                    "[r3] Could not migrate credentials to OS store ({err}); keeping local file copy."
                                );
                            }
                        }
                    }
                } else {
                    VAULT_UNREADABLE.store(false, Ordering::Release);
                    if let Ok(mut last) = last_vault_hash().lock() {
                        *last = Some(None);
                    }
                    if read_path != write_path {
                        let _ = save_state_to(write_path, &public_only);
                    }
                }
                return state;
            }
            Err(CredentialError::Unsupported) => {
                VAULT_UNSUPPORTED.store(true, Ordering::Release);
                VAULT_UNREADABLE.store(false, Ordering::Release);
            }
            Err(err) => {
                VAULT_UNREADABLE.store(true, Ordering::Release);
                eprintln!(
                    "[r3] Could not read OS credential store ({err}); leaving existing vault untouched."
                );
            }
        }
    }

    if read_path != write_path {
        let _ = save_state_to(write_path, &state);
    }
    state
}

#[cfg(test)]
pub fn load_state_from(path: &Path) -> PersistedState {
    load_json_from(path).unwrap_or_default()
}

pub fn save_state(state: &PersistedState) {
    let Some(path) = app_file_path("state.json") else {
        return;
    };
    let tx = ensure_vault_writer();
    if !use_os_credential_store() || VAULT_UNSUPPORTED.load(Ordering::Acquire) {
        let _ = tx.send(VaultJob::SavePublic {
            path,
            state: Box::new(state.clone()),
        });
        return;
    }
    let (public_state, vault) = extract_secrets(state);
    // Never overwrite or delete an OS credential vault that could not be read on startup.
    if VAULT_UNREADABLE.load(Ordering::Acquire) {
        let _ = tx.send(VaultJob::SavePublic {
            path,
            state: Box::new(public_state),
        });
        return;
    }
    let vault_bytes = if vault.is_empty() {
        None
    } else {
        serde_json::to_vec(&vault).ok()
    };
    let _ = tx.send(VaultJob::Save {
        bytes: vault_bytes,
        public_path: path,
        public_state: Box::new(public_state),
        fallback_state: Box::new(state.clone()),
    });
}

/// Everything secret in an explicit `Credentials` store, for tests to look through.
#[cfg(test)]
pub(crate) fn vault_contents(creds: &Credentials) -> String {
    creds
        .read_account(VAULT_SERVICE, VAULT_ACCOUNT)
        .expect("the store can be read")
        .map(|found| String::from_utf8_lossy(found.secret()).into_owned())
        .unwrap_or_default()
}

/// Synchronously persists `state` using an explicit `Credentials` store (used by unit tests to
/// verify Keychain vault scrubbing, migration, and round-tripping without touching the host store).
#[cfg(test)]
pub(crate) fn save_state_with_store(
    path: &Path,
    state: &PersistedState,
    creds: &Credentials,
) -> std::io::Result<()> {
    let (public_state, vault) = extract_secrets(state);
    let bytes = if vault.is_empty() {
        None
    } else {
        Some(serde_json::to_vec(&vault).map_err(std::io::Error::other)?)
    };
    match write_vault_sync(creds, bytes.as_deref()) {
        Ok(()) => save_state_to(path, &public_state),
        Err(CredentialError::Unsupported) => save_state_to(path, state),
        Err(err) => Err(std::io::Error::other(err.to_string())),
    }
}

pub fn save_state_to(path: &Path, state: &PersistedState) -> std::io::Result<()> {
    let json = serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?;
    write_private_atomic(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recap_activity_expires_old_records_and_keeps_environments_separate() {
        use crate::protocol::{Prompt, RunInterval, ThreadActivity};

        let now = jiff::Timestamp::now().as_millisecond();
        let mut log = RecentActivity::default();
        let mut activity = ThreadActivity::default();
        activity.prompts.insert("p".into(), Prompt {
            at_ms: now,
            words: 5,
            mobile: Some(false),
        });
        log.record("first", "thread", activity.clone());
        activity.runs.insert("r".into(), RunInterval {
            start_ms: now,
            end_ms: now + 500,
        });
        log.record("second", "thread", activity);
        log.dirty = false;
        log.prune(now + 1);
        assert!(log.dirty);
        assert!(!log.environments.contains_key("first"));
        let remaining = &log.environments["second"]["thread"];
        assert!(remaining.prompts.is_empty());
        assert_eq!(remaining.runs.len(), 1);
        log.prune(now + 501);
        assert!(log.environments.is_empty());
    }

    #[test]
    fn saves_and_loads_state_with_private_permissions() {
        let dir = std::env::temp_dir().join(format!("t3-rune-storage-{}", Uuid::new_v4()));
        let path = dir.join("state.json");

        let state = PersistedState {
            github_onboarding_done: true,
            github_setup_banner_hidden: false,
            hub_source_routes: vec![HubSourceRoute {
                source: "github".to_owned(),
                route: crate::hub_events::HubRoute::Off,
            }],
            host_pressure_dismissals: vec![HostPressureDismissal {
                environment_id: "env-1".to_owned(),
                kind: crate::protocol::HostPressureKind::Cpu,
                since: Some(1_000),
                until: None,
            }],
            saved_environments: vec![SavedEnvironment {
                id: "env-1".to_owned(),
                label: "Workstation".to_owned(),
                base_url: "https://t3.example.ts.net".to_owned(),
                bearer_token: "secret-tok-123".to_owned(),
                managed_local: false,
                paired_over_https: true,
            }],
            active_environment_id: Some("env-1".to_owned()),
            theme_override: Some(true),
            left_theme: Some(LeftTheme { name: "Warm paper".to_owned(), theme_override: None }),
            auto_connect_on_startup: true,
            show_wake_recaps: false,
            show_usage_status_bar: false,
            usage_quota_cleared_days: vec!["2026-12-21".to_owned(), "2026-12-22".to_owned()],
            usage_limit_history: HashMap::new(),
            recap_wake_days: HashMap::from([("env-1".to_owned(), "2026-12-22".to_owned())]),
            last_scripts: HashMap::from([("p-1".to_owned(), "dev".to_owned())]),
            last_active_epoch_secs: Some(1_797_897_600),
            cloud_account: Some(PersistedCloudAccount {
                client_token: "clerk-client-secret".to_owned(),
                session_id: "sess_123".to_owned(),
                email: "dev@example.com".to_owned(),
                account_id: "user_123".to_owned(),
            }),
            dpop_key_pkcs8: Some(DpopKeyPair::generate().unwrap().to_pkcs8_b64()),
            last_connect_environment_id: Some("env-relay-1".to_owned()),
            last_connect_environment_label: Some("Mac Studio".to_owned()),
            cached_connect_sessions: HashMap::new(),
            cached_cloud_environments: Vec::new(),
            boring_sidebar_enabled: false,
            working_shelf_enabled: true,
            favorite_models: Vec::new(),
            recent_searches: vec!["backpressure".to_owned()],
            thread_last_visited_at: crate::tracked::TrackedMap::new(),
            last_model_selection: None,
            last_project_by_env: HashMap::from([("env-1".to_owned(), "proj-r3".to_owned())]),
            sticky_model_options: HashMap::new(),
            quit_confirmation_mode: QuitConfirmationMode::Hold,
            keep_running_in_tray: false,
            saved_ssh_targets: Vec::new(),
            compact_chat: true,
            fold_background_updates: true,
            pr_thread_memory: HashMap::from([("acme/t3code#42".to_owned(), "thr-42".to_owned())]),
            pr_thread_memory_version: 2,
            new_thread_worktree: true,
            new_thread_supervised: true,
            scheduled_tasks_allow_full_access: true,
            panel_permissions: serde_json::from_str(
                r#"{"always":{"weather":["https://api.weather.gov"]},"code":{"weather":"c0de"}}"#,
            )
            .expect("a part of it is enough"),
            pr_sort_order: PrSortOrder::Project,
            alert_when: AlertWhen::NeedsYou,
            alert_sound: true,
            queued_thread_changes: Vec::new(),
            t3_connect_publish_activity: false,
            dictation_on_device_only: true,
            hidden_servers: vec!["env-2".to_owned()],
            opened_connect_servers: HashMap::from([("env-3".to_owned(), "Studio".to_owned())]),
            local_environment_enabled: true,
            environment_catalog: Vec::new(),
            environments_view_mode: EnvironmentsViewMode::Map,
            excluded_sidebar_environments: Vec::new(),
            catalog_migration_version: 0,
            master_threads: HashMap::from([("env-1".to_owned(), "thr-master-1".to_owned())]),
            primary_master_env_id: Some("env-1".to_owned()),
            master_home_mode: true,
            master_chatbox_size: Some((460.0, 580.0)),
            hub_dock_width: Some(520.0),
            hub_compact_read_rows: false,
            hub_needs_you_collapsed: true,
        };

        save_state_to(&path, &state).expect("write private state");
        let loaded = load_state_from(&path);
        assert_eq!(
            loaded.pr_thread_memory.get("acme/t3code#42").map(String::as_str),
            Some("thr-42")
        );
        assert_eq!(
            loaded.master_threads.get("env-1").map(String::as_str),
            Some("thr-master-1")
        );
        assert_eq!(loaded.master_chatbox_size, Some((460.0, 580.0)));
        assert_eq!(loaded.hub_dock_width, Some(520.0));
        assert!(!loaded.hub_compact_read_rows);
        assert!(loaded.hub_needs_you_collapsed);
        assert_eq!(loaded.pr_thread_memory_version, 2);
        assert!(loaded.scheduled_tasks_allow_full_access);
        assert!(loaded.github_onboarding_done);
        assert_eq!(loaded.hub_source_routes, state.hub_source_routes);
        assert_eq!(loaded.saved_environments.len(), 1);
        assert!(loaded.saved_environments[0].paired_over_https);
        assert_eq!(loaded.saved_environments[0].bearer_token, "secret-tok-123");
        assert_eq!(
            loaded.cloud_account.as_ref().map(|a| a.email.as_str()),
            Some("dev@example.com")
        );
        assert_eq!(
            loaded.last_connect_environment_id.as_deref(),
            Some("env-relay-1")
        );
        let restored_key =
            DpopKeyPair::from_pkcs8_b64(loaded.dpop_key_pkcs8.as_deref().unwrap()).unwrap();
        assert_eq!(restored_key.verification_code().len(), 9);
        assert!(loaded.compact_chat);
        assert!(loaded.fold_background_updates);
        assert_eq!((loaded.alert_when, loaded.alert_sound), (AlertWhen::NeedsYou, true));
        assert!(loaded.panel_permissions.allow("weather", "c0de", "https://api.weather.gov"));
        assert!(!loaded.panel_permissions.full_access);
        assert!(!loaded.show_wake_recaps);
        assert_eq!(loaded.recap_wake_days["env-1"], "2026-12-22");
        assert_eq!(loaded.last_scripts["p-1"], "dev");
        assert_eq!(
            loaded.last_project_by_env.get("env-1").map(String::as_str),
            Some("proj-r3")
        );
        assert_eq!(loaded.hidden_servers, ["env-2"]);
        assert_eq!(loaded.opened_connect_servers["env-3"], "Studio");
        assert_eq!(loaded.last_active_epoch_secs, Some(1_797_897_600));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            let dir_mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "state.json must be owner-read/write only");
            assert_eq!(dir_mode, 0o700, "config directory must be owner-only");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vault_keeps_secrets_out_of_state_json_migrates_legacy_and_redacts_debug() {
        let dir = std::env::temp_dir().join(format!("t3-rune-vault-{}", Uuid::new_v4()));
        let path = dir.join("state.json");
        let creds = Credentials::memory();

        let dpop = DpopKeyPair::generate().unwrap().to_pkcs8_b64();
        let state = PersistedState {
            saved_environments: vec![SavedEnvironment {
                id: "env-vault".to_owned(),
                label: "Prod".to_owned(),
                base_url: "https://prod.example".to_owned(),
                bearer_token: "env-secret-tok-abc".to_owned(),
                managed_local: false,
                paired_over_https: true,
            }],
            saved_ssh_targets: vec![SavedSshTarget {
                host: "gpu.example".to_owned(),
                user: Some("ops".to_owned()),
                ssh_port: Some(22),
                remote_port: 3773,
                label: Some("GPU".to_owned()),
                environment_id: Some("env-ssh".to_owned()),
                bearer_token: "ssh-secret-tok-xyz".to_owned(),
            }],
            cloud_account: Some(PersistedCloudAccount {
                client_token: "clerk-client-secret-999".to_owned(),
                session_id: "sess_999".to_owned(),
                email: "dev@example.com".to_owned(),
                account_id: "user_999".to_owned(),
            }),
            dpop_key_pkcs8: Some(dpop.clone()),
            cached_connect_sessions: HashMap::from([(
                "env-c1".to_owned(),
                PersistedConnectHostSession {
                    environment_id: "env-c1".to_owned(),
                    account_id: "user_999".to_owned(),
                    label: "Cloud".to_owned(),
                    http_base_url: "https://c1.t3.codes".to_owned(),
                    ws_base_url: "wss://c1.t3.codes".to_owned(),
                    access_token: "dpop-access-secret-777".to_owned(),
                    expires_at_epoch_ms: 9_999_999_999_999,
                    dpop_thumbprint: "thumb".to_owned(),
                },
            )]),
            ..PersistedState::default()
        };

        // 1. Debug output must redact every secret field.
        let dbg = format!("{state:?}");
        for secret in [
            "env-secret-tok-abc",
            "ssh-secret-tok-xyz",
            "clerk-client-secret-999",
            "dpop-access-secret-777",
            dpop.as_str(),
        ] {
            assert!(!dbg.contains(secret), "Debug leaked secret: {secret}");
        }
        assert!(dbg.contains("[REDACTED]"));

        // 2. Saving with OS vault scrubs secrets out of state.json and round-trips cleanly.
        save_state_with_store(&path, &state, &creds).expect("save with vault");
        let on_disk = fs::read_to_string(&path).expect("read state.json");
        for secret in [
            "env-secret-tok-abc",
            "ssh-secret-tok-xyz",
            "clerk-client-secret-999",
            "dpop-access-secret-777",
            dpop.as_str(),
        ] {
            assert!(
                !on_disk.contains(secret),
                "state.json must not contain secret when OS vault is active: {secret}"
            );
        }

        let loaded = load_state_with_store(&path, &path, Some(&creds));
        assert_eq!(loaded.saved_environments[0].bearer_token, "env-secret-tok-abc");
        assert_eq!(loaded.saved_ssh_targets[0].bearer_token, "ssh-secret-tok-xyz");
        assert_eq!(
            loaded.cloud_account.as_ref().map(|a| a.client_token.as_str()),
            Some("clerk-client-secret-999")
        );
        assert_eq!(loaded.dpop_key_pkcs8.as_deref(), Some(dpop.as_str()));
        assert_eq!(
            loaded.cached_connect_sessions["env-c1"].access_token,
            "dpop-access-secret-777"
        );

        // 3. Legacy plaintext state.json auto-migrates into the vault and scrubs the file.
        let creds2 = Credentials::memory();
        save_state_to(&path, &state).expect("write legacy plaintext state.json");
        assert!(fs::read_to_string(&path).unwrap().contains("env-secret-tok-abc"));
        let migrated = load_state_with_store(&path, &path, Some(&creds2));
        assert_eq!(migrated.saved_environments[0].bearer_token, "env-secret-tok-abc");
        let scrubbed_disk = fs::read_to_string(&path).unwrap();
        assert!(
            !scrubbed_disk.contains("env-secret-tok-abc")
                && !scrubbed_disk.contains("clerk-client-secret-999")
                && !scrubbed_disk.contains(&dpop),
            "legacy plaintext state.json must be scrubbed after vault migration"
        );
        let reloaded = load_state_with_store(&path, &path, Some(&creds2));
        assert_eq!(reloaded.saved_environments[0].bearer_token, "env-secret-tok-abc");
        assert_eq!(reloaded.dpop_key_pkcs8.as_deref(), Some(dpop.as_str()));
        assert!(!is_credential_vault_unreadable());

        // 4. A corrupt vault marks VAULT_UNREADABLE and leaves existing vault bytes untouched.
        let corrupt = Credentials::memory();
        corrupt
            .write_account(VAULT_SERVICE, VAULT_ACCOUNT, b"{not valid json")
            .unwrap();
        let _ = load_state_with_store(&path, &path, Some(&corrupt));
        assert!(is_credential_vault_unreadable());
        assert_eq!(
            corrupt
                .read_account(VAULT_SERVICE, VAULT_ACCOUNT)
                .unwrap()
                .unwrap()
                .secret(),
            b"{not valid json"
        );
        // Reset global test flag via a clean vault load.
        let _ = load_state_with_store(&path, &path, Some(&creds2));
        assert!(!is_credential_vault_unreadable());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_thread_pages_round_trip_enforce_sequence_and_evict_lru() {
        use std::collections::HashMap;
        use crate::protocol::{CachedThreadPage, TimelineItem};

        let dir = std::env::temp_dir().join(format!("r3-thread-pages-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("thread-pages.json");

        let mk_page = |seq: u64, body: &str| {
            std::sync::Arc::new(CachedThreadPage {
                snapshot_sequence: seq,
                items: vec![TimelineItem::UserMessage {
                    id: format!("m-{seq}"),
                    message_id: format!("msg-{seq}"),
                    text: body.to_owned(),
                    timestamp: "2026-01-01T00:00:00Z".to_owned(),
                    attachments: Vec::new(),
                    automation: None,
                }],
                run_ids: HashMap::from([("r1".to_owned(), "m-1".to_owned())]),
                ..CachedThreadPage::default()
            })
        };

        let scopes = |key: &str| vec![key.to_owned()];
        assert!(upsert_cached_thread_page_at(&path, ("env-1", "env-1"), "t-1", mk_page(10, "v10"), 100, false));
        // Stale sequence is ignored unless force_replace is true.
        assert!(!upsert_cached_thread_page_at(&path, ("env-1", "env-1"), "t-1", mk_page(5, "v5"), 101, false));
        assert!(upsert_cached_thread_page_at(&path, ("env-1", "env-1"), "t-1", mk_page(5, "v5"), 102, true));

        let loaded = load_cached_thread_pages_from(&path, "env-1", &scopes("env-1"));
        assert_eq!(loaded.pages["t-1"].page.snapshot_sequence, 5);
        assert_eq!(loaded.pages["t-1"].page.items.len(), 1);
        assert_eq!(loaded.pages["t-1"].page.run_ids.get("r1").map(String::as_str), Some("m-1"));

        // Evicts oldest threads beyond MAX_CACHED_THREAD_PAGES (24).
        for i in 0..30u64 {
            assert!(upsert_cached_thread_page_at(
                &path,
                ("env-1", "env-1"),
                &format!("thr-{i}"),
                mk_page(i + 1, "msg"),
                1_000 + i,
                false,
            ));
        }
        let bounded = load_cached_thread_pages_from(&path, "env-1", &scopes("env-1"));
        assert_eq!(bounded.pages.len(), MAX_CACHED_THREAD_PAGES);
        assert!(!bounded.pages.contains_key("t-1"));
        assert!(!bounded.pages.contains_key("thr-0"));
        assert!(bounded.pages.contains_key("thr-29"));

        // Mismatched environment starts empty.
        let other = load_cached_thread_pages_from(&path, "env-other", &scopes("env-other"));
        assert!(other.pages.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_thread_pages_stay_with_the_origin_they_came_from() {
        use crate::protocol::CachedThreadPage;

        let dir = std::env::temp_dir().join(format!("r3-thread-pages-scope-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("thread-pages.json");
        let page = |seq| {
            std::sync::Arc::new(CachedThreadPage {
                snapshot_sequence: seq,
                ..CachedThreadPage::default()
            })
        };
        let studio = "env-1@direct:https://studio.example";
        let other = "env-1@direct:https://other.example";
        let load = |scope: &str| load_cached_thread_pages_from(&path, "env-1", &[scope.to_owned()]);

        assert!(upsert_cached_thread_page_at(&path, ("env-1", studio), "t-1", page(9), 1, false));
        assert!(load(studio).pages.contains_key("t-1"));
        assert!(load(other).pages.is_empty(), "the same ID from another origin is another server");
        assert!(load("env-1").pages.is_empty(), "a loopback server with that ID is another one too");

        // The other origin's first page replaces the file instead of joining it, at any sequence.
        assert!(upsert_cached_thread_page_at(&path, ("env-1", other), "t-2", page(1), 2, false));
        assert!(load(studio).pages.is_empty());
        assert_eq!(load(other).pages.keys().collect::<Vec<_>>(), ["t-2"]);

        // A file from before scopes were kept says nothing about its origin and is rejected.
        fs::write(&path, r#"{"environment_id":"env-1","pages":{}}"#).unwrap();
        let old = load_json_from::<CachedThreadPages>(&path).unwrap();
        assert!(!old.is_from("env-1", "env-1"));
        assert!(!old.is_from("env-1", studio));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_route_bearer_tokens_are_scrubbed_into_credential_vault() {
        let dir = std::env::temp_dir().join(format!("r3-catalog-vault-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        let creds = Credentials::memory();

        let mut state = PersistedState::default();
        state.environment_catalog.push(CatalogEnvironment {
            environment_id: "env-studio".to_owned(),
            label: "Build Mac Studio".to_owned(),
            machine_kind: Some("mac-studio".to_owned()),
            is_local: false,
            enabled: true,
            pinned: true,
            routes: vec![
                CatalogRoute {
                    id: "direct:https://studio.tailnet.ts.net".to_owned(),
                    kind: RouteKind::Tailnet,
                    base_url: Some("https://studio.tailnet.ts.net".to_owned()),
                    ssh_target: None,
                    auth: RouteAuth::Bearer {
                        token: "catalog-super-secret-bearer".to_owned(),
                        paired_over_https: true,
                        shared_from_route_id: None,
                    },
                    learned: false,
                    tailscale_network: true,
                    managed_local: false,
                },
                CatalogRoute {
                    id: "ssh:dev@studio.lan:22:3773".to_owned(),
                    kind: RouteKind::Ssh,
                    base_url: None,
                    ssh_target: Some(SavedSshTarget {
                        host: "studio.lan".to_owned(),
                        user: Some("dev".to_owned()),
                        ssh_port: Some(22),
                        remote_port: 3773,
                        label: Some("Build Mac Studio".to_owned()),
                        environment_id: Some("env-studio".to_owned()),
                        bearer_token: "catalog-ssh-secret-bearer".to_owned(),
                    }),
                    auth: RouteAuth::Bearer {
                        token: "catalog-ssh-secret-bearer".to_owned(),
                        paired_over_https: false,
                        shared_from_route_id: None,
                    },
                    learned: false,
                    tailscale_network: false,
                    managed_local: false,
                },
            ],
        });

        save_state_with_store(&path, &state, &creds).expect("save catalog state");
        let disk = fs::read_to_string(&path).expect("read state.json");
        assert!(
            !disk.contains("catalog-super-secret-bearer")
                && !disk.contains("catalog-ssh-secret-bearer"),
            "catalog route bearer tokens must never be written in plaintext to state.json"
        );

        let loaded = load_state_with_store(&path, &path, Some(&creds));
        assert_eq!(loaded.environment_catalog.len(), 1);
        let env = &loaded.environment_catalog[0];
        assert!(matches!(
            &env.routes[0].auth,
            RouteAuth::Bearer { token, paired_over_https: true, .. }
                if token == "catalog-super-secret-bearer"
        ));
        assert!(matches!(
            &env.routes[1].auth,
            RouteAuth::Bearer { token, .. }
                if token == "catalog-ssh-secret-bearer"
        ));
        assert_eq!(
            env.routes[1].ssh_target.as_ref().map(|s| s.bearer_token.as_str()),
            Some("catalog-ssh-secret-bearer")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}

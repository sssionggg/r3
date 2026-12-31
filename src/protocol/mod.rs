#![forbid(unsafe_code)]
#![allow(dead_code)]

mod activity;
mod browser;
mod citations;
mod diff_scope;
mod format;
mod git_action;
mod item_detail;
mod line_notes;
mod provider_health;
mod repo_feed;
mod review;
mod run_stop;
mod terminal;
mod thread_change;
mod timeline;
mod wire;
mod workspace;
#[cfg(test)]
mod tests;

pub use activity::*;
pub use browser::*;
pub use citations::*;
pub use diff_scope::*;
pub use format::*;
pub use git_action::*;
pub use item_detail::*;
pub use line_notes::*;
pub use provider_health::*;
pub use repo_feed::*;
pub use review::*;
pub use run_stop::*;
pub use terminal::*;
pub use thread_change::*;
pub use timeline::*;
pub use wire::*;
pub use workspace::*;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ORCHESTRATION_PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";
pub const ORCHESTRATION_PROTOCOL_VERSION: &str = "2";
/// On a failed run or a rejected command: background work blocks it until the user presses Stop.
pub const ORCHESTRATION_V2_BACKGROUND_WORK_RUNNING_CODE: &str = "background_work_running";
pub const TOKEN_EXCHANGE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
pub const ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";
pub const BOOTSTRAP_TOKEN_TYPE: &str = "urn:t3:params:oauth:token-type:environment-bootstrap";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentPlatform {
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub arch: String,
    #[serde(default)]
    pub machine: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentCapabilities {
    #[serde(default)]
    pub ws_ack_window: Option<u32>,
    #[serde(default)]
    pub host_pressure: Option<bool>,
    #[serde(default)]
    pub thread_handoff_blocked: Option<bool>,
    #[serde(default)]
    pub thread_force_stop: Option<bool>,
    #[serde(default)]
    pub thread_stop: Option<bool>,
    #[serde(default)]
    pub thread_visited_tracking: Option<bool>,
    #[serde(default)]
    pub command_output_streaming: Option<bool>,
    #[serde(default)]
    pub pull_request_checks: Option<bool>,
    #[serde(default)]
    pub peer_links: Option<bool>,
    #[serde(default)]
    pub peer_link_pairing_codes: Option<bool>,
    #[serde(default)]
    pub link_client_pairing: Option<bool>,
    #[serde(default)]
    pub link_pairing_for_link: Option<bool>,
    #[serde(default)]
    pub environment_name: Option<bool>,
    #[serde(default)]
    pub environment_icon: Option<bool>,
    #[serde(default)]
    pub usage_limit_sources: Option<bool>,
    #[serde(default)]
    pub provider_workspace_snapshots_on_demand: Option<bool>,
    #[serde(default)]
    pub server_browser: Option<bool>,
    #[serde(default)]
    pub fast_worktree_checkout: Option<bool>,
    #[serde(default)]
    pub create_worktree_ahead: Option<bool>,
    #[serde(default)]
    pub thread_workspace_moves: Option<bool>,
    #[serde(default)]
    pub guest_share_list: Option<bool>,
    #[serde(default)]
    pub base64_file_transfer: Option<bool>,
    #[serde(default)]
    pub shell_thread_families: Option<bool>,
    #[serde(default)]
    pub shell_older_settled: Option<bool>,
    #[serde(default)]
    pub thread_import: Option<bool>,
    #[serde(default)]
    pub issue_linked_threads: Option<bool>,
    #[serde(default)]
    pub server_self_update: Option<String>,
    #[serde(default)]
    pub server_self_update_progress: Option<bool>,
    #[serde(default)]
    pub database_storage: Option<bool>,
    #[serde(default)]
    pub storage_cleanup: Option<bool>,
    #[serde(default)]
    pub storage_cleanup_run: Option<bool>,
    #[serde(default)]
    pub agent_mcp_server_updates: Option<bool>,
    #[serde(default)]
    pub one_time_schedules: Option<bool>,
    #[serde(default)]
    pub scheduled_task_thread_modes: Option<bool>,
    #[serde(default)]
    pub scheduled_task_send_mode: Option<bool>,
    #[serde(default)]
    pub scheduled_task_gate_scripts: Option<bool>,
    #[serde(default)]
    pub wrapped_history: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentDescriptor {
    pub environment_id: String,
    pub label: String,
    #[serde(default)]
    pub platform: EnvironmentPlatform,
    #[serde(default)]
    pub server_version: String,
    #[serde(default)]
    pub orchestration_protocol_version: Option<u32>,
    #[serde(default)]
    pub capabilities: EnvironmentCapabilities,
    #[serde(default)]
    pub always_on: Option<bool>,
}

impl EnvironmentDescriptor {
    pub fn disconnected() -> Self {
        Self {
            label: "Not connected".to_owned(),
            orchestration_protocol_version: Some(2),
            ..Self::default()
        }
    }

    pub fn machine_kind(&self) -> &str {
        if let Some(m) = self.platform.machine.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            return m;
        }
        match self.platform.os.as_str() {
            "darwin" => "laptop",
            "linux" => "linux",
            "windows" => "desktop",
            _ => "server",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerDirectEndpoint {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub http_base_url: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostPressureAgent {
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub memory_bytes: u64,
    #[serde(default)]
    pub cpu_cores: Option<f64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostPressureSevereSince {
    #[serde(default)]
    pub memory: Option<u64>,
    #[serde(default)]
    pub disk: Option<u64>,
    #[serde(default)]
    pub cpu: Option<u64>,
    #[serde(default)]
    pub io: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostPressure {
    #[serde(default)]
    pub memory: String,
    #[serde(default)]
    pub cpu: String,
    #[serde(default)]
    pub io: String,
    #[serde(default)]
    pub disk: String,
    #[serde(default)]
    pub disk_free_bytes: Option<u64>,
    #[serde(default)]
    pub heaviest_agents: Vec<HostPressureAgent>,
    #[serde(default)]
    pub severe_since: Option<HostPressureSevereSince>,
}

impl HostPressure {
    pub fn worst_level(&self) -> &str {
        let levels = [
            self.memory.as_str(),
            self.cpu.as_str(),
            self.io.as_str(),
            self.disk.as_str(),
        ];
        if levels.contains(&"severe") {
            "severe"
        } else if levels.contains(&"elevated") {
            "elevated"
        } else {
            "none"
        }
    }

    pub fn is_elevated_or_severe(&self) -> bool {
        self.worst_level() != "none"
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOptionChoice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOptionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub options: Vec<ProviderOptionChoice>,
    #[serde(default)]
    pub current_value: Option<Value>,
    #[serde(default)]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    #[serde(default)]
    pub option_descriptors: Vec<ProviderOptionDescriptor>,
    #[serde(default)]
    pub option_profile_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderModel {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub sub_provider: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
    #[serde(default)]
    pub is_legacy: Option<bool>,
    /// What the provider wants users to know before they pick this model, in plain text.
    #[serde(default)]
    pub notice: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub capabilities: Option<ModelCapabilities>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderUsageWindow {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub used_percent: f64,
    #[serde(default)]
    pub resets_at: Option<String>,
    /// The account keeps working past this limit, at extra cost.
    #[serde(default)]
    pub overage_allowed: Option<bool>,
    #[serde(default)]
    pub window_duration_mins: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderUsageUnavailable {
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderUsageLimits {
    #[serde(default)]
    pub checked_at: String,
    #[serde(default)]
    pub windows: Vec<ServerProviderUsageWindow>,
    #[serde(default)]
    pub zero_spend_cap: Option<bool>,
    #[serde(default)]
    pub unavailable: Option<ServerProviderUsageUnavailable>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderSlashCommandInput {
    #[serde(default)]
    pub hint: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderSlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input: Option<ServerProviderSlashCommandInput>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderSkill {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default = "default_true_proto")]
    pub enabled: bool,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub short_description: Option<String>,
    #[serde(default)]
    pub user_invocation_only: Option<bool>,
    #[serde(default)]
    pub user_invocable: Option<bool>,
}

fn default_true_proto() -> bool {
    true
}

/// Mirrors `PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS` in `packages/contracts/src/server.ts`.
pub const PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS: i64 = 5 * 60_000;

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderWorkspaceSnapshot {
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub fallback_cwd: Option<String>,
    #[serde(default)]
    pub checked_at: String,
    #[serde(default)]
    pub slash_commands: Vec<ServerProviderSlashCommand>,
    #[serde(default)]
    pub slash_commands_pending: Option<bool>,
    #[serde(default)]
    pub skills: Vec<ServerProviderSkill>,
    #[serde(default)]
    pub models: Option<Vec<ServerProviderModel>>,
    #[serde(default)]
    pub models_pending: Option<bool>,
}

impl ServerProviderWorkspaceSnapshot {
    pub fn is_pending(&self) -> bool {
        self.slash_commands_pending == Some(true) || self.models_pending == Some(true)
    }

    pub fn is_current(&self, now_epoch_ms: i64) -> bool {
        parse_iso8601_utc_ms(&self.checked_at)
            .is_some_and(|checked_ms| now_epoch_ms - checked_ms < PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderSetup {
    #[serde(default)]
    pub can_authenticate: bool,
    #[serde(default)]
    pub can_install: bool,
    #[serde(default)]
    pub documentation_url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderVersionAdvisory {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub current_version: Option<String>,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub update_command: Option<String>,
    #[serde(default)]
    pub can_update: bool,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerProviderUpdateState {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthCredentialField {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub secret: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProviderAuthInteraction {
    #[serde(rename_all = "camelCase")]
    Browser {
        #[serde(default)]
        id: String,
        #[serde(default)]
        url: String,
        #[serde(default)]
        requires_consent: bool,
    },
    #[serde(rename_all = "camelCase")]
    DeviceCode {
        #[serde(default)]
        id: String,
        #[serde(default)]
        url: String,
        #[serde(default)]
        user_code: String,
    },
    #[serde(rename_all = "camelCase")]
    Terminal {
        #[serde(default)]
        id: String,
        #[serde(default)]
        output: String,
    },
    #[serde(rename_all = "camelCase")]
    Credentials {
        #[serde(default)]
        id: String,
        #[serde(default)]
        fields: Vec<ProviderAuthCredentialField>,
    },
    #[serde(rename_all = "camelCase")]
    PlaintextStorage {
        #[serde(default)]
        id: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthState {
    #[serde(default)]
    pub instance_id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub flow_id: Option<String>,
    #[serde(default)]
    pub authorization_url: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub interaction: Option<ProviderAuthInteraction>,
}

impl ProviderAuthState {
    pub fn is_active(&self) -> bool {
        matches!(self.phase.as_str(), "starting" | "waiting" | "verifying")
    }

    pub fn effective_url(&self) -> Option<&str> {
        self.authorization_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .or_else(|| match self.interaction.as_ref() {
                Some(ProviderAuthInteraction::Browser { url, .. })
                | Some(ProviderAuthInteraction::DeviceCode { url, .. }) => {
                    let u = url.trim();
                    (!u.is_empty()).then_some(u)
                }
                _ => None,
            })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseStorageStatus {
    #[serde(default)]
    pub database_bytes: u64,
    #[serde(default)]
    pub reclaimable_bytes: u64,
    #[serde(default)]
    pub incremental_vacuum_enabled: bool,
    #[serde(default)]
    pub compact_command: String,
    #[serde(default)]
    pub can_reclaim: Option<bool>,
    #[serde(default)]
    pub can_reclaim_incremental: Option<bool>,
    #[serde(default)]
    pub reclaim_failure: Option<String>,
}

impl DatabaseStorageStatus {
    /// Matches `canReclaimDatabase` in `packages/contracts/src/settings.ts`.
    pub fn can_reclaim(&self) -> bool {
        if self.incremental_vacuum_enabled {
            self.can_reclaim_incremental == Some(true)
        } else {
            self.can_reclaim == Some(true)
        }
    }

    /// Matches `databaseReclaimMinutes` in `packages/contracts/src/settings.ts`.
    pub fn reclaim_minutes(&self) -> u64 {
        let live_bytes = self.database_bytes.saturating_sub(self.reclaimable_bytes);
        let live_gib = live_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        (live_gib / 2.0).ceil().max(1.0) as u64
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolOverrides {
    #[serde(default)]
    pub mcp_servers: std::collections::BTreeMap<String, bool>,
    #[serde(default)]
    pub skills: std::collections::BTreeMap<String, bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerNpmRelease {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub database_migration: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ServerSelfUpdateResult {
    #[serde(default)]
    pub target_version: String,
    #[serde(default)]
    pub method: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupCounts {
    #[serde(default)]
    pub removed: u64,
    #[serde(default)]
    pub kept: u64,
    #[serde(default)]
    pub failed: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanupReport {
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
    #[serde(default)]
    pub counts: StorageCleanupCounts,
    #[serde(default)]
    pub bytes_freed: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolsMcpServer {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub defined_by: String,
    #[serde(default)]
    pub settings_enabled: bool,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolsSkill {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub providers: Vec<String>,
    #[serde(default)]
    pub settings_enabled: bool,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolsList {
    #[serde(default)]
    pub mcp_servers: Vec<AgentToolsMcpServer>,
    #[serde(default)]
    pub skills: Vec<AgentToolsSkill>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConfiguredMcpServer {
    pub name: String,
    pub enabled: bool,
    pub summary: String,
    /// Full server config JSON kept verbatim so toggling `enabled` preserves redacted secrets and transport.
    pub raw_config: Value,
}

/// Unpersisted predicted next prompt emitted by `orchestration.subscribePromptSuggestion`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptSuggestion {
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedModel {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub family: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedPrompt {
    #[serde(default)]
    pub t: usize,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub f: String,
    #[serde(default)]
    pub m: Option<usize>,
    #[serde(default)]
    pub phone: Option<u8>,
    #[serde(default)]
    pub untyped: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedTask {
    #[serde(default)]
    pub t: usize,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub from: Option<usize>,
    #[serde(default)]
    pub to: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedSpendItem {
    #[serde(default)]
    pub t: usize,
    #[serde(default)]
    pub m: Option<usize>,
    #[serde(default)]
    pub d: Option<String>,
    #[serde(default)]
    pub usd: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedSpend {
    #[serde(default)]
    pub since: u64,
    #[serde(default)]
    pub items: Vec<WrappedSpendItem>,
    #[serde(default)]
    pub by_day: Option<Vec<(usize, u64, f64)>>,
}

/// Annual activity history returned by `server.getWrappedHistory` (`packages/contracts/src/wrapped.ts`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedHistory {
    #[serde(default)]
    pub threads: Vec<String>,
    #[serde(default)]
    pub models: Vec<WrappedModel>,
    #[serde(default)]
    pub prompts: Vec<WrappedPrompt>,
    #[serde(default)]
    pub settled: Vec<(usize, u64)>,
    #[serde(default)]
    pub turns: Vec<(usize, u64, u64)>,
    #[serde(default)]
    pub tasks: Vec<WrappedTask>,
    #[serde(default)]
    pub spend: Option<WrappedSpend>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrappedModelStat {
    pub name: String,
    pub family: String,
    pub prompts: usize,
    pub spend_usd: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrappedFamilyStat {
    pub family: String,
    pub prompts: usize,
    pub share: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrappedSummary {
    pub typed_prompts: usize,
    pub total_prompts: usize,
    pub phone_prompts: usize,
    pub unique_threads: usize,
    pub settled_threads: usize,
    pub delegated_tasks: usize,
    pub active_days: usize,
    pub total_agent_ms: u64,
    pub total_spend_usd: Option<f64>,
    pub peak_spend_day: Option<(String, f64)>,
    pub busiest_day: Option<(String, usize)>,
    pub top_models: Vec<WrappedModelStat>,
    pub top_families: Vec<WrappedFamilyStat>,
}

impl WrappedSummary {
    pub fn from_history(h: &WrappedHistory) -> Self {
        Self::from_history_with_tz(h, &jiff::tz::TimeZone::system())
    }

    pub fn from_history_with_tz(h: &WrappedHistory, tz: &jiff::tz::TimeZone) -> Self {
        use std::collections::{BTreeMap, HashMap, HashSet};

        const DAY_MS: u64 = 86_400_000;
        const DEDUPE_MS: u64 = 2_000;

        // Upstream `wrappedReport.ts` starts each local day at 06:00 so late-night prompts belong
        // to the evening before.
        let local_day_from_ms = |ms: u64| -> Option<String> {
            if ms == 0 {
                return None;
            }
            let ts = jiff::Timestamp::from_millisecond(ms as i64).ok()?;
            let zoned = ts.to_zoned(tz.clone());
            let mut date = zoned.date();
            if zoned.hour() < 6 {
                date = date.yesterday().unwrap_or(date);
            }
            Some(date.to_string())
        };

        // Construct ONE filtered & deduplicated typed-prompt series for all user-facing prompt
        // totals, matching `wrappedReport.ts:871-885`.
        let mut sorted_prompts: Vec<&WrappedPrompt> = h.prompts.iter().collect();
        sorted_prompts.sort_by_key(|p| p.at);

        let mut last_sent_by_thread: HashMap<usize, u64> = HashMap::new();
        let mut typed_prompts = 0usize;
        let mut phone_prompts = 0usize;
        let mut active_day_set: HashSet<String> = HashSet::new();
        let mut day_prompt_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut model_prompts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut family_prompts: BTreeMap<String, usize> = BTreeMap::new();
        let mut own_threads: HashSet<usize> = HashSet::new();
        let mut active_threads: HashSet<usize> = HashSet::new();

        for p in sorted_prompts {
            if p.at == 0 {
                continue;
            }
            active_threads.insert(p.t);
            if p.untyped == Some(1) {
                continue;
            }
            if let Some(&prev_at) = last_sent_by_thread.get(&p.t)
                && p.at.saturating_sub(prev_at) < DEDUPE_MS
            {
                last_sent_by_thread.insert(p.t, p.at);
                continue;
            }
            last_sent_by_thread.insert(p.t, p.at);

            typed_prompts += 1;
            own_threads.insert(p.t);
            if let Some(day) = local_day_from_ms(p.at) {
                active_day_set.insert(day.clone());
                *day_prompt_counts.entry(day).or_insert(0) += 1;
            }
            if p.phone == Some(1) {
                phone_prompts += 1;
            }
            if let Some(mi) = p.m {
                *model_prompts.entry(mi).or_insert(0) += 1;
            }
            let fam = if p.f.is_empty() { "other".to_owned() } else { p.f.clone() };
            *family_prompts.entry(fam).or_insert(0) += 1;
        }

        let mut total_agent_ms = 0u64;
        for &(t, start, end) in &h.turns {
            active_threads.insert(t);
            if let Some(day) = local_day_from_ms(start) {
                active_day_set.insert(day);
            }
            if end > start {
                total_agent_ms = total_agent_ms.saturating_add((end - start).min(DAY_MS));
            }
        }
        for &(t, at) in &h.settled {
            active_threads.insert(t);
            if let Some(day) = local_day_from_ms(at) {
                active_day_set.insert(day);
            }
        }

        let mut model_spend: BTreeMap<usize, f64> = BTreeMap::new();
        let (total_spend_usd, peak_spend_day) = match &h.spend {
            Some(spend) => {
                let mut total = 0.0f64;
                for item in &spend.items {
                    if item.usd.is_finite() && item.usd >= 0.0 {
                        total += item.usd;
                        if let Some(mi) = item.m {
                            *model_spend.entry(mi).or_insert(0.0) += item.usd;
                        }
                    }
                }
                let mut by_day_totals: BTreeMap<String, f64> = BTreeMap::new();
                if let Some(by_day) = &spend.by_day {
                    for &(_, day_ms, usd) in by_day {
                        if usd.is_finite()
                            && usd > 0.0
                            && let Some(day) = local_day_from_ms(day_ms)
                        {
                            *by_day_totals.entry(day).or_insert(0.0) += usd;
                        }
                    }
                }
                let peak = by_day_totals
                    .into_iter()
                    .max_by(|a, b| a.1.total_cmp(&b.1));
                (Some(total), peak)
            }
            None => (None, None),
        };

        let mut top_models: Vec<WrappedModelStat> = h
            .models
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let prompts = model_prompts.get(&i).copied().unwrap_or(0);
                let spend_usd = model_spend.get(&i).copied().unwrap_or(0.0);
                (prompts > 0 || spend_usd > 0.0).then(|| WrappedModelStat {
                    name: m.name.clone(),
                    family: m.family.clone(),
                    prompts,
                    spend_usd,
                })
            })
            .collect();
        top_models.sort_by(|a, b| {
            b.prompts
                .cmp(&a.prompts)
                .then_with(|| b.spend_usd.total_cmp(&a.spend_usd))
                .then_with(|| a.name.cmp(&b.name))
        });
        top_models.truncate(6);

        let total_prompts = typed_prompts;
        let denom = typed_prompts.max(1) as f64;
        let mut top_families: Vec<WrappedFamilyStat> = family_prompts
            .into_iter()
            .map(|(family, prompts)| WrappedFamilyStat {
                family,
                prompts,
                share: prompts as f64 / denom,
            })
            .collect();
        top_families.sort_by(|a, b| b.prompts.cmp(&a.prompts).then_with(|| a.family.cmp(&b.family)));

        let busiest_day = day_prompt_counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)));

        let unique_threads = h.threads.len().max(active_threads.len());
        let settled_set: HashSet<usize> = h
            .settled
            .iter()
            .map(|&(t, _)| t)
            .filter(|t| own_threads.is_empty() || own_threads.contains(t))
            .collect();

        Self {
            typed_prompts,
            total_prompts,
            phone_prompts,
            unique_threads,
            settled_threads: settled_set.len(),
            delegated_tasks: h.tasks.len(),
            active_days: active_day_set.len(),
            total_agent_ms,
            total_spend_usd,
            peak_spend_day,
            busiest_day,
            top_models,
            top_families,
        }
    }
}

/// Core host settings read out of `ServerConfigSnapshot.settings` and edited via `server.updateSettings`.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerRuntimeSettings {
    pub fast_worktree_checkout: bool,
    pub keep_awake_while_agents_work: bool,
    pub enable_agent_browser_access: bool,
    pub guest_sharing_enabled: bool,
    pub review_guides_enabled: bool,
    pub prompt_suggestions_enabled: bool,
    pub enable_provider_update_checks: bool,
    pub auto_update_providers: bool,
    pub mcp_servers: Vec<ConfiguredMcpServer>,
}

impl Default for ServerRuntimeSettings {
    fn default() -> Self {
        Self {
            fast_worktree_checkout: false,
            keep_awake_while_agents_work: true,
            enable_agent_browser_access: true,
            guest_sharing_enabled: false,
            review_guides_enabled: false,
            prompt_suggestions_enabled: false,
            enable_provider_update_checks: true,
            auto_update_providers: false,
            mcp_servers: Vec::new(),
        }
    }
}

impl ServerRuntimeSettings {
    pub fn from_settings(settings: &Value) -> Self {
        let bool_or = |key: &str, default: bool| {
            settings
                .get(key)
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };
        let mut mcp_servers: Vec<ConfiguredMcpServer> = settings
            .get("mcpServers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(name, cfg)| {
                let obj = cfg.as_object()?;
                let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let summary = obj
                    .get("transport")
                    .and_then(Value::as_object)
                    .map(|t| {
                        if t.get("type").and_then(Value::as_str) == Some("stdio") {
                            let cmd = t.get("command").and_then(Value::as_str).unwrap_or("");
                            let args: Vec<&str> = t
                                .get("args")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .collect();
                            if args.is_empty() {
                                cmd.to_owned()
                            } else {
                                format!("{cmd} {}", args.join(" "))
                            }
                        } else {
                            t.get("url")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned()
                        }
                    })
                    .unwrap_or_default();
                Some(ConfiguredMcpServer {
                    name: name.clone(),
                    enabled,
                    summary,
                    raw_config: cfg.clone(),
                })
            })
            .collect();
        mcp_servers.sort_by(|a, b| a.name.cmp(&b.name));
        Self {
            fast_worktree_checkout: bool_or("fastWorktreeCheckout", false),
            keep_awake_while_agents_work: bool_or("keepAwakeWhileAgentsWork", true),
            enable_agent_browser_access: bool_or("enableAgentBrowserAccess", true),
            guest_sharing_enabled: bool_or("guestSharingEnabled", false),
            review_guides_enabled: bool_or("reviewGuidesEnabled", false),
            prompt_suggestions_enabled: bool_or("promptSuggestionsEnabled", false),
            enable_provider_update_checks: bool_or("enableProviderUpdateChecks", true),
            auto_update_providers: bool_or("autoUpdateProviders", false),
            mcp_servers,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProvider {
    pub instance_id: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub installed: Option<bool>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub installed_version: Option<String>,
    #[serde(default)]
    pub setup: Option<ServerProviderSetup>,
    #[serde(default)]
    pub version_advisory: Option<ServerProviderVersionAdvisory>,
    #[serde(default)]
    pub update_state: Option<ServerProviderUpdateState>,
    #[serde(default)]
    pub auth: Option<ServerProviderAuth>,
    /// What the server's last check has to say, such as how to sign in.
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub availability: Option<String>,
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    /// Set for the one failed check that follows a good one.
    #[serde(default)]
    pub models_retained: Option<bool>,
    #[serde(default)]
    pub models: Vec<ServerProviderModel>,
    #[serde(default)]
    pub slash_commands: Vec<ServerProviderSlashCommand>,
    #[serde(default)]
    pub skills: Vec<ServerProviderSkill>,
    #[serde(default)]
    pub workspace_snapshots: Vec<ServerProviderWorkspaceSnapshot>,
    #[serde(default)]
    pub workspace_rescanned_at: Option<String>,
    #[serde(default)]
    pub catalog_digest: Option<String>,
    #[serde(default)]
    pub usage_limits: Option<ServerProviderUsageLimits>,
}

impl ServerProvider {
    pub fn label(&self) -> &str {
        self.display_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.instance_id)
    }

    pub fn is_usable(&self) -> bool {
        self.enabled.unwrap_or(true)
            && self.installed.unwrap_or(true)
            && self.status.as_deref() != Some("disabled")
    }

    pub fn is_signed_out(&self) -> bool {
        self.auth.as_ref().is_some_and(|a| a.status == "unauthenticated")
    }

    pub fn effective_version(&self) -> Option<&str> {
        self.installed_version
            .as_deref()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.version.as_deref().filter(|v| !v.trim().is_empty()))
    }

    pub fn can_update_cli(&self) -> bool {
        self.version_advisory
            .as_ref()
            .is_some_and(|adv| adv.can_update && adv.status == "behind_latest")
    }

    pub fn workspace_snapshot_for_cwd(&self, cwd: &str) -> Option<&ServerProviderWorkspaceSnapshot> {
        if cwd.is_empty() {
            return None;
        }
        self.workspace_snapshots.iter().find(|s| s.cwd == cwd)
    }

    pub fn skills_for_cwd(&self, cwd: &str) -> &[ServerProviderSkill] {
        self.workspace_snapshot_for_cwd(cwd)
            .map(|s| s.skills.as_slice())
            .unwrap_or(self.skills.as_slice())
    }

    pub fn slash_commands_for_cwd(&self, cwd: &str) -> &[ServerProviderSlashCommand] {
        self.workspace_snapshot_for_cwd(cwd)
            .map(|s| s.slash_commands.as_slice())
            .unwrap_or(self.slash_commands.as_slice())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ServerProviderAuth {
    #[serde(default)]
    pub status: String,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

/// The models that the server's settings name for new work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultModels {
    pub server: Option<ModelSelection>,
    pub by_project: std::collections::HashMap<String, ModelSelection>,
}

impl DefaultModels {
    /// Reads what it knows out of `ServerSettings`, whose other fields r3 leaves alone.
    pub fn from_settings(settings: &Value) -> Self {
        let model = |settings: &Value| {
            serde_json::from_value::<ModelSelection>(settings.get("defaultModelSelection")?.clone())
                .ok()
                .filter(|m| !m.model.is_empty())
        };
        Self {
            server: model(settings),
            by_project: settings
                .get("projectSettingsOverrides")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter_map(|(id, overrides)| Some((id.clone(), model(overrides)?)))
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfigSnapshot {
    #[serde(default)]
    pub environment: Option<EnvironmentDescriptor>,
    #[serde(default)]
    pub scratch_workspace_root: Option<String>,
    #[serde(default)]
    pub new_projects_root: Option<String>,
    #[serde(default)]
    pub providers: Vec<ServerProvider>,
    #[serde(default)]
    pub model_capability_profiles: std::collections::HashMap<String, Vec<ProviderOptionDescriptor>>,
    #[serde(default)]
    pub available_editors: Vec<String>,
    #[serde(default)]
    pub direct_endpoints: Option<Vec<ServerDirectEndpoint>>,
    #[serde(default)]
    pub shell_thread_families: Option<bool>,
    #[serde(default)]
    pub shell_older_settled: Option<bool>,
    #[serde(default)]
    pub settings: Value,
}

/// Decodes either a plain JSON string/`null` or an Effect `Option` (`{ _tag: "Some", value }` / `{ _tag: "None" }`).
fn deserialize_effect_option_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    Ok(match val {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s),
        Some(Value::Object(map)) => {
            if map.get("_tag").and_then(Value::as_str) == Some("Some") {
                map.get("value")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            } else {
                None
            }
        }
        _ => None,
    })
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FilesystemBrowseEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub full_path: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FilesystemBrowseResult {
    #[serde(default)]
    pub parent_path: String,
    #[serde(default)]
    pub entries: Vec<FilesystemBrowseEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesystemBrowseErrorInfo {
    pub failure: Option<String>,
    pub path_missing: bool,
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlProviderAuth {
    #[serde(default)]
    pub status: String,
    #[serde(default, deserialize_with = "deserialize_effect_option_string")]
    pub account: Option<String>,
    #[serde(default, deserialize_with = "deserialize_effect_option_string")]
    pub host: Option<String>,
    #[serde(default, deserialize_with = "deserialize_effect_option_string")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlProviderDiscoveryItem {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub install_hint: String,
    #[serde(default)]
    pub auth: SourceControlProviderAuth,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlDiscoveryResult {
    #[serde(default)]
    pub source_control_providers: Vec<SourceControlProviderDiscoveryItem>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceControlRepositoryInfo {
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub name_with_owner: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub ssh_url: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateNewResult {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub workspace_root: String,
    #[serde(default)]
    pub commit_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCloneStartResult {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub remote_url: String,
    #[serde(default)]
    pub repository: Option<SourceControlRepositoryInfo>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelSelection {
    #[serde(default)]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub options: Option<Value>,
}

impl ModelSelection {
    pub fn new(instance_id: impl Into<String>, model: impl Into<String>) -> Self {
        let inst = instance_id.into();
        Self {
            instance_id: Some(inst.clone()),
            provider: Some(inst),
            model: model.into(),
            options: None,
        }
    }

    pub fn provider_label(&self) -> &str {
        self.instance_id
            .as_deref()
            .or(self.provider.as_deref())
            .unwrap_or("default")
    }

    pub fn display_label(&self) -> String {
        if self.model.is_empty() {
            self.provider_label().to_owned()
        } else {
            self.model.clone()
        }
    }

    pub fn option_value(&self, id: &str) -> Option<&Value> {
        match self.options.as_ref()? {
            Value::Object(map) => map.get(id),
            Value::Array(arr) => arr.iter().find_map(|entry| {
                if entry.get("id").and_then(Value::as_str) == Some(id) {
                    entry.get("value")
                } else {
                    None
                }
            }),
            _ => None,
        }
    }

    pub fn option_str(&self, id: &str) -> Option<&str> {
        self.option_value(id).and_then(Value::as_str)
    }

    pub fn option_bool(&self, id: &str) -> Option<bool> {
        self.option_value(id).and_then(Value::as_bool)
    }

    pub fn set_option_value(&mut self, id: &str, value: Value) {
        let mut map = match self.options.take() {
            Some(Value::Object(m)) => m,
            Some(Value::Array(arr)) => {
                let mut m = serde_json::Map::new();
                for entry in arr {
                    if let (Some(k), Some(v)) = (
                        entry.get("id").and_then(Value::as_str),
                        entry.get("value").cloned(),
                    ) {
                        m.insert(k.to_owned(), v);
                    }
                }
                m
            }
            _ => serde_json::Map::new(),
        };
        if value.is_null() {
            map.remove(id);
        } else {
            map.insert(id.to_owned(), value);
        }
        self.options = if map.is_empty() {
            None
        } else {
            Some(Value::Object(map))
        };
    }

    pub fn to_wire_json(&self) -> Value {
        let inst = self.provider_label();
        let mut obj = serde_json::Map::new();
        obj.insert("instanceId".to_owned(), Value::String(inst.to_owned()));
        obj.insert("model".to_owned(), Value::String(self.model.clone()));
        // Always emit canonical `ProviderOptionSelection[]` (`[{ id, value }]`) so every
        // server & ACP provider decodes thinkingLevel / thought_level / reasoningEffort cleanly.
        if let Some(opts) = self.options.as_ref() {
            let mut entries: Vec<Value> = Vec::new();
            match opts {
                Value::Array(arr) => {
                    for entry in arr {
                        if let (Some(k), Some(v)) = (
                            entry.get("id").and_then(Value::as_str),
                            entry.get("value"),
                        ) && !k.trim().is_empty()
                            && (v.is_string() || v.is_boolean())
                        {
                            entries.push(serde_json::json!({ "id": k.trim(), "value": v }));
                        }
                    }
                }
                Value::Object(map) => {
                    for (k, v) in map {
                        if !k.trim().is_empty() && (v.is_string() || v.is_boolean()) {
                            entries.push(serde_json::json!({ "id": k.trim(), "value": v }));
                        }
                    }
                }
                _ => {}
            }
            if !entries.is_empty() {
                obj.insert("options".to_owned(), Value::Array(entries));
            }
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryIdentity {
    #[serde(default)]
    pub canonical_key: String,
    #[serde(default)]
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectShell {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub workspace_root: String,
    #[serde(default)]
    pub repository_identity: Option<Box<RepositoryIdentity>>,
    #[serde(default)]
    pub default_model_selection: Option<Box<ModelSelection>>,
    #[serde(default)]
    pub pinned_at: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    /// The scripts that came with it. The server's settings can name others:
    /// [`ScriptSettings::scripts_of`].
    #[serde(default, deserialize_with = "read_scripts")]
    pub scripts: Box<[ProjectScript]>,
}

const LATEST_VISIBLE_MESSAGE_MAX_CHARS: usize = 512;

fn deserialize_capped_preview_text<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<String, D::Error> {
    let mut text = String::deserialize(d)?;
    if text.chars().count() > LATEST_VISIBLE_MESSAGE_MAX_CHARS {
        let end = text
            .char_indices()
            .nth(LATEST_VISIBLE_MESSAGE_MAX_CHARS)
            .map_or(text.len(), |(idx, _)| idx);
        text.truncate(end);
        text.shrink_to_fit();
    }
    Ok(text)
}

fn deserialize_delegated_from_bool<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<bool, D::Error> {
    let v = Option::<Value>::deserialize(d)?;
    Ok(matches!(v, Some(Value::Object(_) | Value::Bool(true))))
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestVisibleMessage {
    #[serde(default)]
    pub role: String,
    #[serde(default, deserialize_with = "deserialize_capped_preview_text")]
    pub text: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRuntimeRequestSummary {
    #[serde(default, alias = "id")]
    pub request_id: String,
    #[serde(default, alias = "kind")]
    pub request_kind: Option<String>,
    #[serde(default)]
    pub created_at: Option<Box<str>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLineage {
    #[serde(default)]
    pub parent_thread_id: Option<String>,
    #[serde(default)]
    pub relationship_to_parent: Option<String>,
    #[serde(default)]
    pub root_thread_id: Option<String>,
    #[serde(default)]
    pub side_chat: Option<bool>,
    #[serde(default)]
    pub workflow_step: Option<bool>,
}

impl ThreadLineage {
    pub fn fork_of(parent: &ThreadShell) -> Self {
        Self {
            parent_thread_id: Some(parent.id.clone()),
            relationship_to_parent: Some("fork".to_owned()),
            root_thread_id: parent
                .lineage
                .as_ref()
                .and_then(|l| l.root_thread_id.clone())
                .or_else(|| Some(parent.id.clone())),
            side_chat: None,
            workflow_step: None,
        }
    }

    pub fn side_chat_of(parent: &ThreadShell) -> Self {
        Self {
            parent_thread_id: Some(parent.id.clone()),
            relationship_to_parent: Some("fork".to_owned()),
            root_thread_id: Some(parent.id.clone()),
            side_chat: Some(true),
            workflow_step: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLinkOrigin {
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub access: Option<String>,
    #[serde(default)]
    pub adopted: Option<bool>,
}

impl ThreadLinkOrigin {
    pub fn is_fenced(&self) -> bool {
        self.access.as_deref() != Some("full-access") && self.adopted != Some(true)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHandoff {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub handoff_id: Option<String>,
    #[serde(default)]
    pub environment_id: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHandoffProjectChoice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub workspace_root: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHandoffOption {
    #[serde(default)]
    pub environment_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub project_selection_required: Option<bool>,
    #[serde(default)]
    pub project_choices: Vec<ThreadHandoffProjectChoice>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHandoffOptionsResult {
    #[serde(default)]
    pub options: Vec<ThreadHandoffOption>,
    #[serde(default)]
    pub scratch: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGroup {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestSnapshot {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub head_branch: Option<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub is_draft: Option<bool>,
    #[serde(default)]
    pub additions: Option<usize>,
    #[serde(default)]
    pub deletions: Option<usize>,
    #[serde(default)]
    pub changed_files: Option<usize>,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub checks_state: Option<String>,
    #[serde(default)]
    pub mergeability: Option<String>,
    #[serde(default)]
    pub rebase_required: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestLink {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub linked_at: String,
    #[serde(default)]
    pub snapshot: Option<Box<ThreadPullRequestSnapshot>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadLinkedPullRequest {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ResolvedThreadPr {
    pub project_id: String,
    pub host: Option<String>,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub state: Option<String>,
    pub is_draft: bool,
    pub title: Option<String>,
    pub head_branch: Option<String>,
    pub base_branch: Option<String>,
    pub checks_state: Option<String>,
    pub review_decision: Option<String>,
    #[serde(default)]
    pub mergeability: Option<String>,
    #[serde(default)]
    pub rebase_required: Option<bool>,
    pub additions: Option<usize>,
    pub deletions: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadPrBadge {
    /// Display text: `"{number}"` for 1 PR, `"+{count}"` when multiple PRs are linked.
    pub text: String,
    /// Aggregate state for badge color (`"open"`, `"draft"`, `"merged"`, `"closed"`).
    pub state: String,
    pub total_count: usize,
    pub primary: ResolvedThreadPr,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingBackgroundTaskSummary {
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub native_item_id: Option<String>,
    #[serde(default)]
    pub child_thread_id: Option<String>,
    #[serde(default)]
    pub awaited: Option<bool>,
    #[serde(default)]
    pub needs_user_action: Option<bool>,
    #[serde(default)]
    pub needs_user_action_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTitleRegeneration {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub started_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct LastThreadTitleRegeneration {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub completed_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGuestShareSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub guest_name: Option<String>,
}

/// Heap-allocated string behind a thin pointer (`8 B` for `Option<ThinStr>` vs `16 B` for
/// `Option<Box<str>>`), keeping cold `ThreadShell` fields compact while dereferencing to `str`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
#[allow(clippy::box_collection)]
pub struct ThinStr(Box<String>);

impl std::ops::Deref for ThinStr {
    type Target = str;
    fn deref(&self) -> &str {
        self.0.as_str()
    }
}

impl From<&str> for ThinStr {
    fn from(s: &str) -> Self {
        Self(Box::new(s.to_owned()))
    }
}

impl From<String> for ThinStr {
    fn from(s: String) -> Self {
        Self(Box::new(s))
    }
}

impl AsRef<str> for ThinStr {
    fn as_ref(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadShell {
    pub id: String,
    pub project_id: String,
    pub title: String,
    #[serde(default)]
    pub model_selection: Box<ModelSelection>,
    #[serde(default = "default_runtime_mode")]
    pub runtime_mode: String,
    #[serde(default = "default_interaction_mode")]
    pub interaction_mode: String,
    #[serde(default)]
    pub branch: Option<Box<str>>,
    #[serde(default)]
    pub worktree_path: Option<Box<str>>,
    #[serde(default)]
    pub lineage: Option<Box<ThreadLineage>>,
    #[serde(default)]
    pub guest_share: Option<Box<ThreadGuestShareSummary>>,
    #[serde(default)]
    pub creation_source: Option<ThinStr>,
    #[serde(
        default,
        deserialize_with = "deserialize_delegated_from_bool",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub delegated_from: bool,
    #[serde(default)]
    pub handoff: Option<Box<ThreadHandoff>>,
    #[serde(default)]
    pub link_origin: Option<Box<ThreadLinkOrigin>>,
    #[serde(default)]
    pub group: Option<Box<ThreadGroup>>,
    #[serde(default)]
    pub pull_requests: Vec<ThreadPullRequestLink>,
    #[serde(default)]
    pub linked_pull_request: Option<Box<ThreadLinkedPullRequest>>,
    #[serde(default)]
    pub branch_pull_request: Option<Box<ThreadLinkedPullRequest>>,
    #[serde(default)]
    pub running_subagent_count: Option<u32>,
    #[serde(default)]
    pub pending_background_tasks: Vec<PendingBackgroundTaskSummary>,
    #[serde(default)]
    pub blocked_on_thread_wait: Option<bool>,
    #[serde(default)]
    pub handoff_blocked: Option<bool>,
    #[serde(default)]
    pub activity_run_status: Option<Box<str>>,
    #[serde(default)]
    pub activity_run_started_at: Option<Box<str>>,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub last_error: Option<Box<str>>,
    /// Machine-readable code for `last_error` (e.g. `background_work_running`).
    #[serde(default)]
    pub last_error_code: Option<ThinStr>,
    #[serde(default)]
    pub pending_runtime_request: Option<Box<PendingRuntimeRequestSummary>>,
    #[serde(default)]
    pub latest_visible_message: Option<Box<LatestVisibleMessage>>,
    #[serde(default)]
    pub latest_run_id: Option<Box<str>>,
    #[serde(default)]
    pub latest_run_requested_at: Option<ThinStr>,
    #[serde(default)]
    pub latest_run_started_at: Option<Box<str>>,
    #[serde(default)]
    pub latest_run_completed_at: Option<Box<str>>,
    #[serde(default)]
    pub latest_user_message_at: Option<Box<str>>,
    #[serde(default)]
    pub latest_user_authored_message_at: Option<ThinStr>,
    #[serde(default)]
    pub unsettled_at: Option<Box<str>>,
    #[serde(default)]
    pub active_order_key: Option<Box<str>>,
    #[serde(default)]
    pub active_order_at: Option<Box<str>>,
    #[serde(default)]
    pub pin_order_key: Option<Box<str>>,
    #[serde(default)]
    pub item_count: u32,
    #[serde(default)]
    pub visible_item_count: Option<u32>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub archived_at: Option<Box<str>>,
    #[serde(default)]
    pub settled_override: Option<Box<str>>,
    #[serde(default)]
    pub settled_at: Option<Box<str>>,
    #[serde(default)]
    pub pinned_at: Option<Box<str>>,
    #[serde(default)]
    pub snoozed_until: Option<ThinStr>,
    #[serde(default)]
    pub snoozed_at: Option<ThinStr>,
    #[serde(default)]
    pub pending_guest_message_count: u32,
    #[serde(default)]
    pub active_run_id: Option<Box<str>>,
    #[serde(default)]
    pub deleted_at: Option<ThinStr>,
    /// When the last result before the latest quiet scheduled runs came in. Read only while `latest_run_quiet`.
    #[serde(default)]
    pub last_result_at: Option<ThinStr>,
    /// Up to when the user has seen this thread, on any device. Absent from older servers.
    #[serde(default)]
    pub last_visited_at: Option<Box<str>>,
    /// The latest run was a scheduled check that had nothing to say.
    #[serde(default)]
    pub latest_run_quiet: Option<bool>,
    /// The latest run ended on tool calls the provider blocked itself. Absent from older servers.
    #[serde(default)]
    pub latest_run_permission_denied: Option<bool>,
    /// The user stopped the latest run.
    #[serde(default)]
    pub latest_run_stop_requested: Option<bool>,
    /// The latest run answers a line of background output, such as a monitor's.
    #[serde(default)]
    pub latest_run_background_wake: Option<bool>,
    /// Whether this thread currently has an unimplemented proposed plan waiting on the user.
    #[serde(default)]
    pub has_actionable_proposed_plan: Option<bool>,
    /// Active server-side title generation request, while the title is being generated.
    #[serde(default)]
    pub title_regeneration: Option<Box<ThreadTitleRegeneration>>,
    /// Per-thread MCP server / skill enable overrides (`toolOverrides` on `ThreadShell`).
    #[serde(default)]
    pub tool_overrides: Option<Box<ThreadToolOverrides>>,
}

fn default_runtime_mode() -> String {
    "full-access".to_owned()
}

fn default_interaction_mode() -> String {
    "default".to_owned()
}

fn default_status() -> String {
    "idle".to_owned()
}

impl ThreadShell {
    /// Mirrors `backgroundWorkHoldsCompletion` in `@t3tools/shared/orchestrationV2PendingBackgroundWork`:
    /// subagents, background tasks, and explicitly awaited commands/monitors hold the thread in `Waiting`.
    pub fn background_work_holds_completion(&self) -> bool {
        self.pending_background_tasks.iter().any(|task| {
            task.awaited == Some(true) || matches!(task.kind.as_str(), "subagent" | "background_task")
        })
    }

    pub fn waits_on_user_action(&self) -> bool {
        self.pending_background_tasks
            .iter()
            .any(|task| task.needs_user_action == Some(true))
    }

    pub fn has_actionable_plan(&self) -> bool {
        self.has_actionable_proposed_plan == Some(true)
    }

    pub fn effective_runtime_status(&self) -> &str {
        self.activity_run_status
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(self.status.as_str())
    }

    /// Optimistically marks this thread as starting/running on frame 0 while clearing any stale
    /// `activity_run_status` (such as `"completed"` from a previous turn) so it never shadows the
    /// new active status in `effective_runtime_status()`.
    pub fn set_optimistic_runtime_status(&mut self, status: &str) {
        self.status = status.to_owned();
        self.activity_run_status = None;
    }

    /// Reverts an optimistic runtime status back to idle after a failed send/launch.
    pub fn clear_optimistic_runtime_status(&mut self) {
        self.status = "idle".to_owned();
        self.activity_run_status = None;
    }

    /// Mirrors Electron's `Working` / `Connecting` precedence (`Sidebar.logic.ts:1326-1350`):
    /// actively running (unless blocked on thread wait), starting, preparing, or queued runs
    /// take priority over background tasks so a thread running a turn never shows `Waiting`.
    pub fn is_busy(&self) -> bool {
        match self.effective_runtime_status() {
            "running" => self.blocked_on_thread_wait != Some(true),
            "queued" | "preparing" | "starting" | "waiting" => true,
            _ => false,
        }
    }

    /// Mirrors Electron's `Waiting` thread status (`Sidebar.logic.ts:1358-1370`):
    /// a run blocked waiting on another thread, or a non-running thread waiting on background
    /// subagents / awaited tasks to finish.
    pub fn is_waiting(&self) -> bool {
        if self.needs_attention() || self.status == "failed" || self.status == "error" {
            return false;
        }
        if self.is_busy() {
            return false;
        }
        if self.effective_runtime_status() == "running" && self.blocked_on_thread_wait == Some(true) {
            return true;
        }
        self.background_work_holds_completion()
    }

    /// When the current work began, or `None` when the server hasn't said. Same rule as web's
    /// `resolveThreadWorkingStartedAt`: never last activity, which would restart the timer.
    /// Every "Working" label counts from here so the sidebar and chat agree.
    pub fn working_started_secs(&self) -> Option<i64> {
        [
            self.activity_run_started_at.as_deref(),
            self.latest_run_started_at.as_deref(),
            self.latest_run_requested_at.as_deref(),
        ]
        .into_iter()
        .find_map(|at| parse_iso8601_utc_secs(at?))
    }

    /// When the agent's own turn ended while background work continued.
    pub fn waiting_started_secs(&self) -> Option<i64> {
        self.latest_run_completed_at
            .as_deref()
            .and_then(parse_iso8601_utc_secs)
            .or_else(|| parse_iso8601_utc_secs(&self.updated_at))
    }

    pub fn is_working_or_waiting(&self) -> bool {
        self.is_busy() || self.is_waiting()
    }

    pub fn needs_attention(&self) -> bool {
        self.pending_runtime_request.is_some()
            || self.waits_on_user_action()
            || self.status == "error"
            || self.status == "failed"
            || self.last_error.is_some()
    }

    /// Asks something only the user can answer. A failure needs attention but asks nothing.
    pub fn is_waiting_on_user(&self) -> bool {
        self.pending_runtime_request.is_some() || self.waits_on_user_action()
    }

    /// When the thread last produced a result of its own: for a quiet scheduled check with no
    /// reply, falls back to `last_result_at` so an earlier unread report isn't hidden.
    pub fn latest_result_completed_at(&self) -> Option<&str> {
        if self.latest_run_quiet == Some(true) {
            self.last_result_at.as_deref()
        } else {
            self.latest_run_completed_at.as_deref()
        }
    }

    /// The latest run ended on tool calls the provider blocked, and the user has not opened it since.
    pub fn has_unseen_permission_denial(&self) -> bool {
        if self.latest_run_permission_denied != Some(true) {
            return false;
        }
        let Some(ended_ms) = self
            .latest_run_completed_at
            .as_deref()
            .and_then(parse_iso8601_utc_ms)
        else {
            return true;
        };
        match self.last_visited_at.as_deref().and_then(parse_iso8601_utc_ms) {
            Some(visited_ms) => visited_ms < ended_ms,
            None => true,
        }
    }

    /// Whether background work refused the latest failed run until the user stops it.
    pub fn is_blocked_by_background_work(&self) -> bool {
        matches!(self.status.as_str(), "failed" | "error")
            && self.last_error_code.as_deref() == Some(ORCHESTRATION_V2_BACKGROUND_WORK_RUNNING_CODE)
    }

    /// True when this thread arrived via a move over a limited link and awaits local adoption.
    pub fn awaits_handoff_adoption(&self) -> bool {
        self.id.starts_with("thread:import:")
            && self.handoff.is_none()
            && self.link_origin.as_deref().is_some_and(ThreadLinkOrigin::is_fenced)
    }

    /// True while a thread handoff is departing or already departed, so sends stay closed here.
    pub fn handoff_closes_composer(&self) -> bool {
        matches!(
            self.handoff.as_deref().and_then(|h| h.state.as_deref()),
            Some("departing" | "departed")
        )
    }

    pub fn parent_thread_id(&self) -> Option<&str> {
        self.lineage.as_ref()?.parent_thread_id.as_deref()
    }

    /// Runs as part of another thread, so it is not in the thread list.
    pub fn is_nested_child(&self) -> bool {
        self.is_subagent()
            || self.is_side_chat()
            || self.lineage.as_ref().is_some_and(|l| l.workflow_step == Some(true))
    }

    /// Listed and not archived, settled or snoozed.
    pub fn is_in_inbox(&self) -> bool {
        self.is_listed() && !self.is_archived() && !self.is_settled() && !self.is_snoozed()
    }

    pub fn is_side_chat(&self) -> bool {
        self.lineage
            .as_ref()
            .is_some_and(|l| l.side_chat == Some(true))
    }

    pub fn is_subagent(&self) -> bool {
        self.lineage
            .as_ref()
            .is_some_and(|l| l.relationship_to_parent.as_deref() == Some("subagent"))
            || self.delegated_from
    }

    pub fn is_provider_native_subagent(&self) -> bool {
        self.is_subagent() && self.creation_source.as_deref() == Some("provider")
    }

    /// Mirrors `isListedThreadLineage` + excludes deleted, delegated, and departed handoff threads.
    pub fn is_listed(&self) -> bool {
        self.deleted_at.is_none()
            && !self.is_nested_child()
            && self.handoff.as_ref().and_then(|h| h.state.as_deref()) != Some("departed")
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned_at.is_some()
    }

    pub fn is_settled(&self) -> bool {
        match self.settled_override.as_deref() {
            Some("settled") => true,
            Some("active") => false,
            _ => self.settled_at.is_some(),
        }
    }

    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }

    /// Whether this thread raised its hand while snoozed (blocking approval/request, fresh
    /// question, guest message, or fresh failure), matching `@t3tools/client-runtime`
    /// `threadRaisedHandWhileSnoozed`.
    pub fn raised_hand_while_snoozed(&self) -> bool {
        let is_question = |kind: &str| matches!(kind, "user_input" | "user-input");
        let snoozed_at_ms = self.snoozed_at.as_deref().and_then(parse_iso8601_utc_ms);
        if let Some(req) = &self.pending_runtime_request {
            if !req.request_kind.as_deref().is_some_and(is_question) {
                return true;
            }
            let req_at_ms = req.created_at.as_deref().and_then(parse_iso8601_utc_ms);
            if snoozed_at_ms.is_none() || req_at_ms.is_none() || req_at_ms > snoozed_at_ms {
                return true;
            }
        }
        if self.waits_on_user_action() || self.pending_guest_message_count > 0 {
            return true;
        }
        if matches!(self.effective_runtime_status(), "error" | "failed") {
            let failed_at_ms = self
                .latest_run_completed_at
                .as_deref()
                .and_then(parse_iso8601_utc_ms);
            if snoozed_at_ms.is_none() || failed_at_ms.is_some_and(|f| Some(f) > snoozed_at_ms) {
                return true;
            }
        }
        false
    }

    /// Whether the thread is actively snoozed at `now_ms`, matching `@t3tools/client-runtime`
    /// `effectiveSnoozed`: `snoozed_until` must be strictly in the future and the thread must not
    /// have raised its hand while snoozed.
    pub fn is_snoozed_at(&self, now_ms: i64) -> bool {
        let Some(until) = self.snoozed_until.as_deref() else {
            return false;
        };
        let Some(wake_ms) = parse_iso8601_utc_ms(until) else {
            return false;
        };
        if wake_ms <= now_ms {
            return false;
        }
        !self.raised_hand_while_snoozed()
    }

    pub fn is_snoozed(&self) -> bool {
        self.is_snoozed_at(epoch_ms_now())
    }

    /// Epoch ms when a snoozed thread woke up (either because `snoozed_until <= now_ms` or
    /// because it raised its hand early while snoozed), matching `@t3tools/client-runtime`
    /// `threadWokeAt`. Returns `None` if the thread has no `snoozed_until` or is still snoozed.
    pub fn snooze_woke_at_ms(&self, now_ms: i64) -> Option<i64> {
        let wake_ms = self
            .snoozed_until
            .as_deref()
            .and_then(parse_iso8601_utc_ms)?;
        if self.raised_hand_while_snoozed() {
            let snoozed_at_ms = self.snoozed_at.as_deref().and_then(parse_iso8601_utc_ms);
            let failed_at_ms = if matches!(self.effective_runtime_status(), "error" | "failed") {
                self.latest_run_completed_at
                    .as_deref()
                    .and_then(parse_iso8601_utc_ms)
                    .filter(|&f| snoozed_at_ms.is_none_or(|s| f > s))
            } else {
                None
            };
            let is_question = |kind: &str| matches!(kind, "user_input" | "user-input");
            let question_at_ms = self
                .pending_runtime_request
                .as_ref()
                .filter(|r| r.request_kind.as_deref().is_some_and(is_question))
                .and_then(|r| r.created_at.as_deref().and_then(parse_iso8601_utc_ms))
                .filter(|&q| snoozed_at_ms.is_some_and(|s| q > s));
            if let Some(f) = failed_at_ms
                && question_at_ms.is_none_or(|q| f >= q)
            {
                return Some(f);
            }
            if let Some(q) = question_at_ms {
                return Some(q);
            }
            return parse_iso8601_utc_ms(&self.updated_at).or(snoozed_at_ms);
        }
        (wake_ms <= now_ms).then_some(wake_ms)
    }

    /// Returns all active linked pull requests on this thread (excluding `stack-dismissed`),
    /// falling back to legacy `linkedPullRequest` / `branchPullRequest` when `pullRequests` is empty.
    pub fn active_pull_requests(&self) -> Vec<ResolvedThreadPr> {
        let mut out = Vec::new();
        for link in &self.pull_requests {
            if link.number == 0 || link.source == "stack-dismissed" {
                continue;
            }
            if out.iter().any(|existing: &ResolvedThreadPr| {
                existing.number == link.number
                    && (existing.repository.is_empty()
                        || link.repository.is_empty()
                        || existing.repository.eq_ignore_ascii_case(&link.repository))
            }) {
                continue;
            }
            let snap = link.snapshot.as_ref();
            out.push(ResolvedThreadPr {
                project_id: self.project_id.clone(),
                host: (!link.host.is_empty()).then(|| link.host.clone()),
                repository: link.repository.clone(),
                number: link.number,
                url: link.url.clone(),
                state: snap.and_then(|s| s.state.clone()),
                is_draft: snap.and_then(|s| s.is_draft).unwrap_or(false),
                title: snap.and_then(|s| s.title.clone()),
                head_branch: snap.and_then(|s| s.head_branch.clone()),
                base_branch: snap.and_then(|s| s.base_branch.clone()),
                checks_state: snap.and_then(|s| s.checks_state.clone()),
                review_decision: snap.and_then(|s| s.review_decision.clone()),
                mergeability: snap.and_then(|s| s.mergeability.clone()),
                rebase_required: snap.and_then(|s| s.rebase_required),
                additions: snap.and_then(|s| s.additions),
                deletions: snap.and_then(|s| s.deletions),
            });
        }
        if out.is_empty() {
            for fallback in [
                self.linked_pull_request.as_ref(),
                self.branch_pull_request.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                if fallback.number == 0 {
                    continue;
                }
                if out
                    .iter()
                    .any(|existing: &ResolvedThreadPr| existing.number == fallback.number)
                {
                    continue;
                }
                out.push(ResolvedThreadPr {
                    project_id: if fallback.project_id.is_empty() {
                        self.project_id.clone()
                    } else {
                        fallback.project_id.clone()
                    },
                    host: None,
                    repository: fallback.repository.clone(),
                    number: fallback.number,
                    url: fallback.url.clone(),
                    state: None,
                    is_draft: false,
                    title: None,
                    head_branch: None,
                    base_branch: None,
                    checks_state: None,
                    review_decision: None,
                    mergeability: None,
                    rebase_required: None,
                    additions: None,
                    deletions: None,
                });
            }
        }
        out
    }

    /// Computes Electron's sidebar PR badge: `"{number}"` when 1 PR is linked, `"+{count}"` when
    /// multiple PRs are linked, with aggregate state color (`open` > `draft` > `merged` > `closed`).
    pub fn pr_badge(&self) -> Option<ThreadPrBadge> {
        let state_rank = |state: Option<&str>, is_draft: bool| -> u8 {
            match state {
                Some("merged") => 2,
                Some("closed") => 1,
                _ if is_draft => 3,
                _ => 4,
            }
        };
        let rank_name = |rank: u8| -> &'static str {
            match rank {
                4 => "open",
                3 => "draft",
                2 => "merged",
                _ => "closed",
            }
        };

        let mut seen: Vec<(u64, &str)> = Vec::new();
        let mut primary_link: Option<&ThreadPullRequestLink> = None;
        let mut best_rank: u8 = 0;

        for link in &self.pull_requests {
            if link.number == 0 || link.source == "stack-dismissed" {
                continue;
            }
            if seen.iter().any(|&(num, repo)| {
                num == link.number
                    && (repo.is_empty()
                        || link.repository.is_empty()
                        || repo.eq_ignore_ascii_case(&link.repository))
            }) {
                continue;
            }
            seen.push((link.number, link.repository.as_str()));
            if primary_link.is_none() {
                primary_link = Some(link);
            }
            let snap = link.snapshot.as_deref();
            let rank = state_rank(
                snap.and_then(|s| s.state.as_deref()),
                snap.and_then(|s| s.is_draft).unwrap_or(false),
            );
            best_rank = best_rank.max(rank);
        }

        let (total_count, primary) = if let Some(link) = primary_link {
            let snap = link.snapshot.as_deref();
            let primary = ResolvedThreadPr {
                project_id: self.project_id.clone(),
                host: (!link.host.is_empty()).then(|| link.host.clone()),
                repository: link.repository.clone(),
                number: link.number,
                url: link.url.clone(),
                state: snap.and_then(|s| s.state.clone()),
                is_draft: snap.and_then(|s| s.is_draft).unwrap_or(false),
                title: snap.and_then(|s| s.title.clone()),
                head_branch: snap.and_then(|s| s.head_branch.clone()),
                base_branch: snap.and_then(|s| s.base_branch.clone()),
                checks_state: snap.and_then(|s| s.checks_state.clone()),
                review_decision: snap.and_then(|s| s.review_decision.clone()),
                mergeability: snap.and_then(|s| s.mergeability.clone()),
                rebase_required: snap.and_then(|s| s.rebase_required),
                additions: snap.and_then(|s| s.additions),
                deletions: snap.and_then(|s| s.deletions),
            };
            (seen.len(), primary)
        } else {
            let mut fallback_primary: Option<&ThreadLinkedPullRequest> = None;
            let mut fallback_nums: [u64; 2] = [0; 2];
            let mut count = 0usize;
            for fallback in [
                self.linked_pull_request.as_deref(),
                self.branch_pull_request.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if fallback.number == 0 || fallback_nums[..count].contains(&fallback.number) {
                    continue;
                }
                fallback_nums[count] = fallback.number;
                count += 1;
                if fallback_primary.is_none() {
                    fallback_primary = Some(fallback);
                }
            }
            let fallback = fallback_primary?;
            best_rank = 4; // "open"
            let primary = ResolvedThreadPr {
                project_id: if fallback.project_id.is_empty() {
                    self.project_id.clone()
                } else {
                    fallback.project_id.clone()
                },
                host: None,
                repository: fallback.repository.clone(),
                number: fallback.number,
                url: fallback.url.clone(),
                state: None,
                is_draft: false,
                title: None,
                head_branch: None,
                base_branch: None,
                checks_state: None,
                review_decision: None,
                mergeability: None,
                rebase_required: None,
                additions: None,
                deletions: None,
            };
            (count, primary)
        };

        let text = if total_count > 1 {
            format!("+{total_count}")
        } else {
            primary.number.to_string()
        };
        Some(ThreadPrBadge {
            text,
            state: rank_name(best_rank).to_owned(),
            total_count,
            primary,
        })
    }

    /// Stable timestamp used to sort the `Working` shelf (`sortWorkingThreadsBySend`):
    /// `max(createdAt, latestUserAuthoredMessageAt ?? latestRunRequestedAt)`.
    /// Deliberately excludes `updatedAt` so active streaming updates never reorder running threads.
    pub fn working_sort_timestamp(&self) -> &str {
        let send_ts = self
            .latest_user_authored_message_at
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.latest_run_requested_at
                    .as_deref()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.latest_user_message_at
                    .as_deref()
                    .filter(|s| !s.is_empty())
            });
        match (
            (!self.created_at.is_empty()).then_some(self.created_at.as_str()),
            send_ts,
        ) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => self.updated_at.as_str(),
        }
    }

    /// Stable timestamp used to sort active inbox threads (`inboxThreadSortKey`):
    /// `max(createdAt, unsettledAt, latestRunRequestedAt, latestRunCompletedAt)`.
    /// Falls back to `latestUserMessageAt` then `updatedAt` on older servers.
    pub fn inbox_sort_timestamp(&self) -> &str {
        let now_ms = epoch_ms_now();
        let woke_ts = self
            .snoozed_until
            .as_deref()
            .filter(|u| parse_iso8601_utc_ms(u).is_some_and(|ms| ms <= now_ms));
        [
            (!self.created_at.is_empty()).then_some(self.created_at.as_str()),
            self.unsettled_at.as_deref().filter(|s| !s.is_empty()),
            woke_ts,
            self.latest_run_requested_at
                .as_deref()
                .filter(|s| !s.is_empty()),
            self.latest_run_completed_at
                .as_deref()
                .filter(|s| !s.is_empty()),
        ]
        .into_iter()
        .flatten()
        .max()
        .or_else(|| {
            self.latest_user_message_at
                .as_deref()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(self.updated_at.as_str())
    }

    /// Display & settled activity timestamp matching `resolveThreadActivityTimestamp`.
    pub fn display_activity_timestamp(&self) -> &str {
        [
            self.latest_user_message_at
                .as_deref()
                .filter(|s| !s.is_empty()),
            self.latest_run_requested_at
                .as_deref()
                .filter(|s| !s.is_empty()),
            self.latest_run_started_at
                .as_deref()
                .filter(|s| !s.is_empty()),
            self.latest_run_completed_at
                .as_deref()
                .filter(|s| !s.is_empty()),
        ]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(self.updated_at.as_str())
    }

    pub fn settled_sort_timestamp(&self) -> &str {
        self.settled_at
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.display_activity_timestamp())
    }

    pub fn is_regenerating_title(&self) -> bool {
        self.title_regeneration.is_some()
    }

    pub fn apply_patch(&mut self, patch: &Value) {
        let Some(obj) = patch.as_object() else {
            return;
        };
        macro_rules! patch_fields {
            ($target:ident, $obj:ident; $($kind:ident $key:literal => $field:ident),* $(,)?) => {
                $(patch_fields!(@one $target, $obj, $kind $key => $field);)*
            };
            (@one $target:ident, $obj:ident, str $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key).and_then(Value::as_str) {
                    $target.$field = v.to_owned();
                }
            };
            (@one $target:ident, $obj:ident, usize $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key).and_then(Value::as_u64) {
                    $target.$field = v as u32;
                }
            };
            (@one $target:ident, $obj:ident, opt_str $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key) {
                    $target.$field = v.as_str().map(Into::into);
                }
            };
            (@one $target:ident, $obj:ident, opt_bool $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key) {
                    $target.$field = v.as_bool();
                }
            };
            (@one $target:ident, $obj:ident, opt_usize $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key) {
                    $target.$field = v.as_u64().map(|n| n as u32);
                }
            };
            (@one $target:ident, $obj:ident, json $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key)
                    && let Ok(parsed) = serde::Deserialize::deserialize(v)
                {
                    $target.$field = parsed;
                }
            };
            (@one $target:ident, $obj:ident, opt_json $key:literal => $field:ident) => {
                if let Some(v) = $obj.get($key) {
                    $target.$field = if v.is_null() {
                        None
                    } else {
                        serde::Deserialize::deserialize(v).ok()
                    };
                }
            };
        }
        patch_fields!(self, obj;
            str "projectId" => project_id,
            str "title" => title,
            str "status" => status,
            str "runtimeMode" => runtime_mode,
            str "interactionMode" => interaction_mode,
            str "updatedAt" => updated_at,
            usize "itemCount" => item_count,
            opt_str "branch" => branch,
            opt_str "worktreePath" => worktree_path,
            opt_str "lastError" => last_error,
            opt_str "lastErrorCode" => last_error_code,
            opt_str "activeRunId" => active_run_id,
            opt_str "latestRunId" => latest_run_id,
            opt_str "pinnedAt" => pinned_at,
            opt_str "settledOverride" => settled_override,
            opt_str "settledAt" => settled_at,
            opt_str "archivedAt" => archived_at,
            opt_str "deletedAt" => deleted_at,
            opt_str "snoozedUntil" => snoozed_until,
            opt_str "snoozedAt" => snoozed_at,
            usize "pendingGuestMessageCount" => pending_guest_message_count,
            opt_str "lastResultAt" => last_result_at,
            opt_str "lastVisitedAt" => last_visited_at,
            opt_bool "latestRunQuiet" => latest_run_quiet,
            opt_bool "latestRunPermissionDenied" => latest_run_permission_denied,
            opt_bool "latestRunStopRequested" => latest_run_stop_requested,
            opt_bool "latestRunBackgroundWake" => latest_run_background_wake,
            opt_bool "hasActionableProposedPlan" => has_actionable_proposed_plan,
            opt_str "latestRunRequestedAt" => latest_run_requested_at,
            opt_str "latestRunStartedAt" => latest_run_started_at,
            opt_str "latestRunCompletedAt" => latest_run_completed_at,
            opt_str "latestUserMessageAt" => latest_user_message_at,
            opt_str "latestUserAuthoredMessageAt" => latest_user_authored_message_at,
            opt_str "activityRunStatus" => activity_run_status,
            opt_str "activityRunStartedAt" => activity_run_started_at,
            opt_str "unsettledAt" => unsettled_at,
            opt_str "activeOrderKey" => active_order_key,
            opt_str "activeOrderAt" => active_order_at,
            opt_str "pinOrderKey" => pin_order_key,
            opt_bool "handoffBlocked" => handoff_blocked,
            opt_bool "blockedOnThreadWait" => blocked_on_thread_wait,
            opt_json "handoff" => handoff,
            opt_json "linkOrigin" => link_origin,
            opt_usize "runningSubagentCount" => running_subagent_count,
            json "pullRequests" => pull_requests,
            json "pendingBackgroundTasks" => pending_background_tasks,
            json "modelSelection" => model_selection,
            opt_json "lineage" => lineage,
            opt_json "group" => group,
            opt_json "linkedPullRequest" => linked_pull_request,
            opt_json "branchPullRequest" => branch_pull_request,
            opt_json "pendingRuntimeRequest" => pending_runtime_request,
            opt_json "latestVisibleMessage" => latest_visible_message,
            opt_json "titleRegeneration" => title_regeneration,
            opt_json "toolOverrides" => tool_overrides,
        );
    }
}

/// Picks the deterministic initial thread to select and preload on connect:
/// prefers listed, non-archived, non-settled threads ordered by pinned then updatedAt DESC,
/// falling back to the newest listed non-archived thread.
pub fn pick_initial_thread(threads: &[ThreadShell]) -> Option<&ThreadShell> {
    let best_active = threads
        .iter()
        .filter(|t| t.is_listed() && !t.is_archived() && !t.is_settled())
        .max_by(|a, b| {
            a.is_pinned()
                .cmp(&b.is_pinned())
                .then_with(|| a.updated_at.cmp(&b.updated_at))
        });
    best_active.or_else(|| {
        threads
            .iter()
            .filter(|t| t.is_listed() && !t.is_archived())
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedShellSnapshot {
    #[serde(default)]
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub projects: Vec<ProjectShell>,
    #[serde(default)]
    pub threads: Vec<ThreadShell>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OlderSettledCount {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OlderSettledSummary {
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub as_of_sequence: u64,
    #[serde(default)]
    pub counts: Vec<OlderSettledCount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OlderSettledThreadsPage {
    #[serde(default)]
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub threads: Vec<ThreadShell>,
    #[serde(default)]
    pub counts: Vec<OlderSettledCount>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadServerFindMatch {
    #[serde(default)]
    pub entry_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub occurrence: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSearchInThreadResult {
    #[serde(default)]
    pub complete: Option<bool>,
    #[serde(default)]
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub total_matches: usize,
    #[serde(default)]
    pub active_index: usize,
    #[serde(default)]
    pub r#match: Option<ThreadServerFindMatch>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellSnapshot {
    #[serde(default)]
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub event_log_id: Option<String>,
    #[serde(default)]
    pub project_identities: Option<String>,
    #[serde(default)]
    pub projects: Vec<ProjectShell>,
    #[serde(default)]
    pub threads: Vec<ThreadShell>,
    #[serde(default)]
    pub archived_threads: Vec<ThreadShell>,
    #[serde(default)]
    pub older_settled: Option<OlderSettledSummary>,
}

impl ShellSnapshot {
    /// Expands fields omitted by server `compactShell=1` wire compaction
    /// (`packages/contracts/src/orchestrationV2ShellWire.ts`).
    pub fn normalize_compact(&mut self) {
        for proj in &mut self.projects {
            if proj.updated_at.is_empty() {
                proj.updated_at = proj.created_at.clone();
            }
        }
        for thr in self.threads.iter_mut().chain(self.archived_threads.iter_mut()) {
            thr.normalize_compact();
        }
    }
}

impl ThreadShell {
    /// Restores derived fields omitted by `compactShell=1`.
    pub fn normalize_compact(&mut self) {
        if self.runtime_mode.is_empty() {
            self.runtime_mode = "full-access".to_owned();
        }
        if self.interaction_mode.is_empty() {
            self.interaction_mode = "default".to_owned();
        }
        if self.status.is_empty() {
            self.status = "idle".to_owned();
        }
        if self.updated_at.is_empty() {
            self.updated_at = self
                .settled_at
                .as_deref()
                .map_or_else(|| self.created_at.clone(), str::to_owned);
        }
        if self.visible_item_count.is_none() {
            self.visible_item_count = Some(self.item_count);
        }
        if let Some(lin) = self.lineage.as_mut()
            && lin.root_thread_id.is_none()
        {
            lin.root_thread_id = Some(self.id.clone());
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDetailSnapshot {
    #[serde(default)]
    pub snapshot_sequence: u64,
    pub projection: ThreadProjection,
    /// Present when this snapshot is a bounded recent window rather than a full timeline.
    #[serde(default)]
    pub history_cursor: Option<String>,
    #[serde(default)]
    pub has_more_history: bool,
    /// Set by `/bounded?compactTurnItems=1` when local visible items were omitted from `turnItems`.
    #[serde(default)]
    pub turn_items_omit_local_visible: bool,
}

/// Compact, pre-extracted thread page kept in memory and on disk instead of the raw
/// `ThreadDetailSnapshot` (`Vec<Value>` DOM), eliminating raw JSON retention and UI-thread
/// re-parsing on thread switch.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CachedThreadPage {
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub items: Vec<TimelineItem>,
    #[serde(default)]
    pub run_ids: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub history_cursor: Option<String>,
    #[serde(default)]
    pub has_more_history: bool,
    #[serde(default)]
    pub queued_runs: Vec<QueuedRunItem>,
    #[serde(default)]
    pub active_run_id: Option<String>,
    #[serde(default)]
    pub run_stops: RunStops,
    #[serde(default)]
    pub steered_message_ids: Vec<String>,
    #[serde(default)]
    pub shell_hint: Option<Box<ThreadShell>>,
    #[serde(default)]
    pub subagents: Vec<ProjectedSubagent>,
}

impl CachedThreadPage {
    pub fn from_detail(detail: &ThreadDetailSnapshot) -> Self {
        let (items, run_ids) = extract_timeline_with_runs(&detail.projection);
        let (queued_runs, active_run_id) = extract_queued_runs_and_active(&detail.projection);
        Self {
            snapshot_sequence: detail.snapshot_sequence,
            items,
            run_ids,
            history_cursor: detail.history_cursor.clone(),
            has_more_history: detail.has_more_history,
            queued_runs,
            active_run_id,
            run_stops: RunStops::from_projection(&detail.projection),
            steered_message_ids: extract_steered_message_ids(&detail.projection),
            shell_hint: detail.projection.to_thread_shell().map(Box::new),
            subagents: detail.projection.projected_subagents(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHistoryPage {
    #[serde(default)]
    pub snapshot_sequence: u64,
    #[serde(default)]
    pub items: Vec<Value>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub has_more_history: bool,
    #[serde(default)]
    pub messages: Vec<ConversationMessage>,
    #[serde(default)]
    pub has_earlier_user_message: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSearchMatch {
    pub thread_id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub message_created_at: Option<String>,
    #[serde(default)]
    pub quality: Option<f64>,
    #[serde(default)]
    pub hits: Option<usize>,
    #[serde(default)]
    pub message_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchThreadsResult {
    #[serde(default)]
    pub matches: Vec<ThreadSearchMatch>,
    #[serde(default)]
    pub threads: Vec<ThreadShell>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRunRecord {
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub user_message_id: Option<String>,
    /// The run ended on tool calls the provider blocked without asking the user.
    #[serde(default)]
    pub permission_denied: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct QueuedRunItem {
    pub run_id: String,
    pub message_id: String,
    pub text: String,
    pub attachments: Vec<ChatAttachmentSummary>,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSetupStage {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub percent: Option<u8>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub tail: Vec<String>,
}

impl WorktreeSetupStage {
    pub fn display_label(&self) -> &str {
        match self.id.as_str() {
            "check-project" => "Check project and base branch",
            "fetch" => "Fetch base branch",
            "checkout" => "Check out files",
            "submodules" => "Initialize submodules",
            "setup-script" => "Run setup script",
            "agent" => "Start agent",
            other => other,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSetupScript {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub terminal_id: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeSetupSnapshot {
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub setup_script: Option<WorktreeSetupScript>,
    #[serde(default)]
    pub stages: Vec<WorktreeSetupStage>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub sequence: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionNodeRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NativeTaskRef {
    #[serde(default)]
    pub strength: Option<String>,
    #[serde(default)]
    pub native_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedSubagent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub origin: Option<String>,
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    #[serde(default)]
    pub child_thread_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub progress: Option<String>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub parked: Option<bool>,
    #[serde(default)]
    pub native_task_ref: Option<NativeTaskRef>,
}

impl ProjectedSubagent {
    /// Matches upstream `canStopNativeSubagent` (`packages/contracts/src/orchestrationV2.ts`):
    /// a provider-native subagent can be stopped individually without stopping the parent turn when
    /// it belongs to a provider with native task stopping and has a strong `nativeTaskRef`.
    pub fn can_stop_native(&self) -> bool {
        self.origin.as_deref() == Some("provider_native")
            && matches!(
                self.driver.as_deref(),
                Some("claudeAgent" | "githubCopilot")
            )
            && self.run_id.as_deref().is_some_and(|r| !r.is_empty())
            && self.native_task_ref.as_ref().is_some_and(|r| {
                r.strength.as_deref() == Some("strong")
                    && r.native_id.as_deref().is_some_and(|id| !id.is_empty())
            })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRequestRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub response_capability: Option<Value>,
    #[serde(default)]
    pub answers: Option<Value>,
}

impl RuntimeRequestRecord {
    pub fn response_capability_type(&self) -> Option<&str> {
        self.response_capability
            .as_ref()
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
    }

    pub fn response_mode(&self) -> Option<String> {
        (self.response_capability_type() == Some("message")).then(|| "message".to_owned())
    }

    pub fn resolved_status(&self) -> Option<String> {
        match self.status.as_str() {
            "pending" => Some(
                if self.response_capability_type() == Some("not_resumable") {
                    "expired"
                } else {
                    "pending"
                }
                .to_owned(),
            ),
            "resolved" => Some("completed".to_owned()),
            "cancelled" | "expired" | "dismissed" => Some(self.status.clone()),
            _ => None,
        }
    }

    pub fn formatted_answers(&self) -> std::collections::BTreeMap<String, String> {
        extract_formatted_answers(self.answers.as_ref())
    }
}

pub fn extract_formatted_answers(val: Option<&Value>) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    let Some(obj) = val.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        let formatted = match v {
            Value::String(s) => s.trim().to_owned(),
            Value::Array(arr) => arr
                .iter()
                .filter_map(|e| e.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if !formatted.is_empty() {
            out.insert(k.clone(), formatted);
        }
    }
    out
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadProjection {
    #[serde(default)]
    pub thread: ThreadRecord,
    #[serde(default)]
    pub runs: Vec<ThreadRunRecord>,
    #[serde(default)]
    pub nodes: Vec<ExecutionNodeRecord>,
    #[serde(default)]
    pub runtime_requests: Vec<Value>,
    #[serde(default)]
    pub turn_items: Vec<Value>,
    #[serde(default)]
    pub visible_turn_items: Vec<ProjectedTurnItem>,
    #[serde(default)]
    pub messages: Vec<ConversationMessage>,
    #[serde(default)]
    pub checkpoints: Vec<Value>,
    #[serde(default)]
    pub subagents: Vec<Value>,
    #[serde(default)]
    pub updated_at: String,
}

impl ThreadProjection {
    pub fn projected_subagents(&self) -> Vec<ProjectedSubagent> {
        self.subagents
            .iter()
            .filter_map(|v| ProjectedSubagent::deserialize(v).ok())
            .filter(|s| !s.id.is_empty())
            .collect()
    }

    pub fn projected_runtime_requests(&self) -> Vec<RuntimeRequestRecord> {
        self.runtime_requests
            .iter()
            .filter_map(|v| RuntimeRequestRecord::deserialize(v).ok())
            .filter(|r| !r.id.is_empty())
            .collect()
    }

    /// Provider-native subagent threads never create app runs: their live work status lives on
    /// the runless `root_turn` execution node (matching Electron `deriveProviderSubagentStatus`).
    pub fn provider_native_root_node(&self) -> Option<&ExecutionNodeRecord> {
        if self.thread.creation_source.as_deref() != Some("provider")
            || self
                .thread
                .lineage
                .as_ref()
                .and_then(|l| l.relationship_to_parent.as_deref())
                != Some("subagent")
        {
            return None;
        }
        self.nodes
            .iter()
            .rev()
            .find(|n| n.kind == "root_turn" && n.run_id.is_none())
    }

    /// Synthesizes a `ThreadShell` from `projection.thread` + `projection.nodes` so unlisted
    /// subagent threads (omitted from the shell snapshot via `omitIdleSubagents=1`) still hydrate
    /// title, provider, parent breadcrumb, and live running status when opened.
    pub fn to_thread_shell(&self) -> Option<ThreadShell> {
        if self.thread.id.is_empty() {
            return None;
        }
        let root_node = self.provider_native_root_node();
        let active_run = self.runs.iter().rev().find(|r| {
            matches!(
                r.status.as_str(),
                "preparing" | "starting" | "running" | "waiting"
            )
        });
        let status = if let Some(node) = root_node {
            match node.status.as_str() {
                "pending" | "queued" => "queued".to_owned(),
                "starting" | "running" | "in_progress" => "running".to_owned(),
                "waiting" => "waiting".to_owned(),
                "failed" => "failed".to_owned(),
                _ => "idle".to_owned(),
            }
        } else if let Some(run) = active_run {
            run.status.clone()
        } else if !self.thread.status.is_empty() {
            self.thread.status.clone()
        } else {
            "idle".to_owned()
        };
        let activity_run_status = root_node
            .map(|n| n.status.clone())
            .or_else(|| active_run.map(|r| r.status.clone()))
            .or_else(|| self.thread.activity_run_status.clone());
        let activity_run_started_at = root_node
            .and_then(|n| n.started_at.clone())
            .or_else(|| active_run.and_then(|r| r.started_at.clone().or_else(|| r.created_at.clone())))
            .or_else(|| self.thread.activity_run_started_at.clone());
        let latest_run_completed_at = root_node
            .and_then(|n| n.completed_at.clone())
            .or_else(|| self.thread.latest_run_completed_at.clone());
        let updated_at = if !self.updated_at.is_empty() {
            self.updated_at.clone()
        } else if !self.thread.updated_at.is_empty() {
            self.thread.updated_at.clone()
        } else {
            self.thread.created_at.clone()
        };
        let item_count = self
            .visible_turn_items
            .len()
            .max(self.turn_items.len())
            .max(self.messages.len()) as u32;
        Some(ThreadShell {
            id: self.thread.id.clone(),
            project_id: self.thread.project_id.clone(),
            title: self.thread.title.clone(),
            model_selection: Box::new(self.thread.model_selection.clone().unwrap_or_default()),
            runtime_mode: self
                .thread
                .runtime_mode
                .clone()
                .unwrap_or_else(default_runtime_mode),
            interaction_mode: self
                .thread
                .interaction_mode
                .clone()
                .unwrap_or_else(default_interaction_mode),
            branch: self.thread.branch.as_deref().map(Box::<str>::from),
            worktree_path: self.thread.worktree_path.as_deref().map(Box::<str>::from),
            lineage: self.thread.lineage.clone().map(Box::new),
            guest_share: self.thread.guest_share.clone().map(Box::new),
            creation_source: self.thread.creation_source.as_deref().map(ThinStr::from),
            activity_run_status: activity_run_status.map(String::into_boxed_str),
            activity_run_started_at: activity_run_started_at.map(String::into_boxed_str),
            status,
            last_error: self.thread.last_error.as_deref().map(Box::<str>::from),
            last_error_code: self.thread.last_error_code.as_deref().map(ThinStr::from),
            last_result_at: self.thread.last_result_at.as_deref().map(ThinStr::from),
            latest_run_permission_denied: self
                .runs
                .last()
                .and_then(|r| r.permission_denied)
                .filter(|&denied| denied),
            latest_run_started_at: self
                .thread
                .latest_run_started_at
                .as_deref()
                .or_else(|| root_node.and_then(|n| n.started_at.as_deref()))
                .map(Box::<str>::from),
            latest_run_completed_at: latest_run_completed_at.map(String::into_boxed_str),
            item_count,
            visible_item_count: Some(item_count),
            created_at: self.thread.created_at.clone(),
            updated_at,
            archived_at: self.thread.archived_at.as_deref().map(Box::<str>::from),
            deleted_at: self.thread.deleted_at.as_deref().map(ThinStr::from),
            ..ThreadShell::default()
        })
    }

    /// Undoes server `dedupeBodies=1` body omission on `visible_turn_items` and `turn_items`
    /// (`checkpoint.filesOmitted` from `checkpoints` and `subagent.promptOmitted` / `resultOmitted`
    /// from `subagents`; `user_message` / `assistant_message` already restore text from `messages`).
    pub fn restore_deduped_bodies(&mut self) {
        if self.checkpoints.is_empty() && self.subagents.is_empty() {
            return;
        }
        let checkpoints = &self.checkpoints;
        let subagents = &self.subagents;
        let restore_item = |item: &mut Value| {
            let Some(obj) = item.as_object_mut() else {
                return;
            };
            match obj.get("type").and_then(Value::as_str) {
                Some("checkpoint") => {
                    let Some(cid) = obj.get("checkpointId").and_then(Value::as_str) else {
                        return;
                    };
                    if let Some(cp) = checkpoints
                        .iter()
                        .find(|cp| cp.get("id").and_then(Value::as_str) == Some(cid))
                    {
                        let stale = cp.get("status").and_then(Value::as_str) == Some("stale");
                        if stale {
                            obj.insert("status".to_owned(), Value::String("stale".to_owned()));
                            obj.insert("turnCount".to_owned(), Value::from(0u64));
                        } else if let Some(ord) = cp.get("appRunOrdinal") {
                            obj.insert("appRunOrdinal".to_owned(), ord.clone());
                            if let Some(n) = ord.as_u64() {
                                obj.insert("turnCount".to_owned(), Value::from(n));
                            } else if ord.is_null() {
                                obj.insert("turnCount".to_owned(), Value::from(0u64));
                            }
                        }
                        if obj.get("filesOmitted").and_then(Value::as_bool) == Some(true)
                            && let Some(files) = cp.get("files").cloned()
                        {
                            obj.insert("files".to_owned(), files);
                            obj.remove("filesOmitted");
                        }
                    }
                }
                Some("subagent") => {
                    let need_prompt =
                        obj.get("promptOmitted").and_then(Value::as_bool) == Some(true);
                    let need_result =
                        obj.get("resultOmitted").and_then(Value::as_bool) == Some(true);
                    if !need_prompt && !need_result {
                        return;
                    }
                    let Some(sid) = obj.get("subagentId").and_then(Value::as_str) else {
                        return;
                    };
                    if let Some(rec) = subagents
                        .iter()
                        .find(|s| s.get("id").and_then(Value::as_str) == Some(sid))
                    {
                        if need_prompt && let Some(prompt) = rec.get("prompt").cloned() {
                            obj.insert("prompt".to_owned(), prompt);
                            obj.remove("promptOmitted");
                        }
                        if need_result && let Some(result) = rec.get("result").cloned() {
                            obj.insert("result".to_owned(), result);
                            obj.remove("resultOmitted");
                        }
                    }
                }
                _ => {}
            }
        };
        for row in &mut self.visible_turn_items {
            restore_item(&mut row.item);
        }
        for raw in &mut self.turn_items {
            restore_item(raw);
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub runtime_mode: Option<String>,
    #[serde(default)]
    pub interaction_mode: Option<String>,
    #[serde(default)]
    pub model_selection: Option<ModelSelection>,
    #[serde(default)]
    pub lineage: Option<ThreadLineage>,
    #[serde(default)]
    pub guest_share: Option<ThreadGuestShareSummary>,
    #[serde(default)]
    pub creation_source: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub last_error_code: Option<String>,
    #[serde(default)]
    pub last_result_at: Option<String>,
    #[serde(default)]
    pub activity_run_status: Option<String>,
    #[serde(default)]
    pub activity_run_started_at: Option<String>,
    #[serde(default)]
    pub latest_run_started_at: Option<String>,
    #[serde(default)]
    pub latest_run_completed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub deleted_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTurnItem {
    #[serde(default)]
    pub source_item_id: String,
    pub item: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct RpcRequestEnvelope {
    #[serde(rename = "_tag")]
    pub tag_kind: &'static str,
    pub id: String,
    pub tag: String,
    pub payload: Value,
    pub headers: Vec<(String, String)>,
}

impl RpcRequestEnvelope {
    pub fn new(id: impl Into<String>, method: impl Into<String>, payload: Value) -> Self {
        Self {
            tag_kind: "Request",
            id: id.into(),
            tag: method.into(),
            payload,
            headers: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RpcControlEnvelope<const ACK: bool> {
    #[serde(rename = "_tag")]
    pub tag_kind: &'static str,
    #[serde(rename = "requestId")]
    pub request_id: String,
}

pub type RpcAckEnvelope = RpcControlEnvelope<true>;
pub type RpcInterruptEnvelope = RpcControlEnvelope<false>;

impl<const ACK: bool> RpcControlEnvelope<ACK> {
    pub fn new(request_id: impl Into<String>) -> Self {
        Self {
            tag_kind: if ACK { "Ack" } else { "Interrupt" },
            request_id: request_id.into(),
        }
    }
}

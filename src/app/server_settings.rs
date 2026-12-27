#![forbid(unsafe_code)]

//! Host settings (`server.updateSettings`), provider CLI updates and authentication
//! (`server.updateProvider`, `provider.auth.start` / `logout`), server self-update
//! (`server.getNpmRelease`, `server.updateServer`), storage maintenance
//! (`server.runStorageCleanup`, `server.reclaimDatabaseSpace`), and per-thread MCP/tool toggles
//! (`tools.list`, `thread.tool-overrides.set`).

use std::collections::BTreeMap;

use serde_json::json;

use super::AppState;
use super::types::open_external_url;
use crate::client::ClientCommand;
use crate::protocol::{
    AgentToolsList, ProviderAuthState, ServerNpmRelease, ServerProvider, ServerRuntimeSettings,
    ServerSelfUpdateResult, StorageCleanupReport,
};

fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

impl AppState {
    fn send_bridge(&self, cmd: ClientCommand) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(cmd);
        }
    }

    pub(super) fn apply_server_settings_json(&mut self, settings: &serde_json::Value) {
        let parsed = ServerRuntimeSettings::from_settings(settings);
        self.fast_worktree_checkout = parsed.fast_worktree_checkout;
        self.server_settings = parsed;
        self.sync_prompt_suggestion_subscription();
    }

    pub fn update_server_setting_bool(&mut self, key: &str, value: bool, notice: &str) {
        if !self.connection.is_live() {
            return;
        }
        let scope = if key == "autoUpdateProviders" {
            "providers:manage"
        } else {
            "settings:write"
        };
        if !self.can(scope) {
            self.set_error_banner("Your permissions on this server don’t allow changing this setting.");
            return;
        }
        match key {
            "fastWorktreeCheckout" => {
                self.server_settings.fast_worktree_checkout = value;
                self.fast_worktree_checkout = value;
            }
            "keepAwakeWhileAgentsWork" => {
                self.server_settings.keep_awake_while_agents_work = value;
            }
            "enableAgentBrowserAccess" => {
                self.server_settings.enable_agent_browser_access = value;
            }
            "guestSharingEnabled" => {
                self.server_settings.guest_sharing_enabled = value;
            }
            "reviewGuidesEnabled" => {
                self.server_settings.review_guides_enabled = value;
            }
            "promptSuggestionsEnabled" => {
                self.server_settings.prompt_suggestions_enabled = value;
                if !value {
                    self.prompt_suggestions.clear();
                }
                self.sync_prompt_suggestion_subscription();
            }
            "enableProviderUpdateChecks" => {
                self.server_settings.enable_provider_update_checks = value;
            }
            "autoUpdateProviders" => {
                self.server_settings.auto_update_providers = value;
            }
            _ => {}
        }
        self.send_bridge(ClientCommand::UpdateServerSettings {
            patch: Box::new(json!({ key: value })),
            notice: Some(notice.to_owned()),
        });
    }

    pub fn toggle_global_mcp_server(&mut self, name: &str) {
        if !self.connection.is_live() {
            return;
        }
        if !self.can("providers:manage") {
            self.set_error_banner("Your permissions on this server don’t allow changing MCP servers.");
            return;
        }
        let Some(entry) = self
            .server_settings
            .mcp_servers
            .iter_mut()
            .find(|s| s.name == name)
        else {
            return;
        };
        let next = !entry.enabled;
        entry.enabled = next;
        let mut updated = entry.raw_config.clone();
        if let Some(obj) = updated.as_object_mut() {
            obj.insert("enabled".to_owned(), json!(next));
        }
        entry.raw_config = updated.clone();
        let notice = if next {
            format!("Enabled MCP server “{name}”")
        } else {
            format!("Disabled MCP server “{name}”")
        };
        self.send_bridge(ClientCommand::UpdateServerSettings {
            patch: Box::new(json!({ "mcpServers": { name: updated } })),
            notice: Some(notice),
        });
    }

    pub fn update_provider_cli(&mut self, instance_id: &str) {
        if !self.connection.is_live() || self.updating_providers.contains(instance_id) {
            return;
        }
        if !self.can("providers:manage") {
            self.set_error_banner("Your permissions on this server don’t allow updating providers.");
            return;
        }
        let Some(p) = self.providers.iter().find(|p| p.instance_id == instance_id) else {
            return;
        };
        let provider = p.driver.clone();
        let target_version = p
            .version_advisory
            .as_ref()
            .and_then(|adv| adv.latest_version.clone());
        self.updating_providers.insert(instance_id.to_owned());
        self.send_bridge(ClientCommand::UpdateProvider {
            provider,
            instance_id: instance_id.to_owned(),
            target_version,
        });
    }

    pub fn start_provider_auth(&mut self, instance_id: &str) {
        if !self.connection.is_live() || self.provider_auth_busy.contains(instance_id) {
            return;
        }
        if !self.can("providers:manage") {
            self.set_error_banner("Your permissions on this server don’t allow managing provider sign-in.");
            return;
        }
        self.provider_auth_busy.insert(instance_id.to_owned());
        self.send_bridge(ClientCommand::ProviderAuthStart {
            instance_id: instance_id.to_owned(),
        });
    }

    pub fn logout_provider(&mut self, instance_id: &str) {
        if !self.connection.is_live() || self.provider_auth_busy.contains(instance_id) {
            return;
        }
        if !self.can("providers:manage") {
            self.set_error_banner("Your permissions on this server don’t allow signing out providers.");
            return;
        }
        self.provider_auth_busy.insert(instance_id.to_owned());
        self.send_bridge(ClientCommand::ProviderAuthLogout {
            instance_id: instance_id.to_owned(),
        });
    }

    pub fn check_server_release(&mut self) {
        if !self.connection.is_live() || self.server_release_checking {
            return;
        }
        let spec = if self
            .environment
            .server_version
            .to_ascii_lowercase()
            .contains("nightly")
        {
            "nightly"
        } else {
            "latest"
        };
        self.server_release_checking = true;
        self.send_bridge(ClientCommand::CheckServerRelease {
            spec: spec.to_owned(),
        });
    }

    pub fn update_server_now(&mut self) {
        if !self.connection.is_live() || self.server_updating {
            return;
        }
        if self.environment.capabilities.server_self_update.is_none() {
            self.set_error_banner("This server does not support remote self-update.");
            return;
        }
        let Some(release) = self.latest_server_release.clone() else {
            return;
        };
        self.server_updating = true;
        self.send_bridge(ClientCommand::UpdateServer {
            target_version: release.version,
            target_database_migration: release.database_migration,
        });
    }

    pub fn run_storage_cleanup(&mut self) {
        if !self.connection.is_live() || self.storage_cleanup_running {
            return;
        }
        if !self.can("settings:write") {
            self.set_error_banner("Your permissions on this server don’t allow running storage cleanup.");
            return;
        }
        self.storage_cleanup_running = true;
        self.send_bridge(ClientCommand::RunStorageCleanup);
    }

    pub fn reclaim_database_space(&mut self) {
        if !self.connection.is_live() || self.db_reclaiming {
            return;
        }
        if !self.can("settings:write") {
            self.set_error_banner("Your permissions on this server don’t allow reclaiming database space.");
            return;
        }
        self.db_reclaiming = true;
        self.send_bridge(ClientCommand::ReclaimDatabaseSpace);
    }

    pub fn load_thread_agent_tools(&mut self, thread_id: &str) {
        if !self.connection.is_live()
            || thread_id.is_empty()
            || self.draft_threads.contains(thread_id)
            || self.thread_agent_tools_loading.contains(thread_id)
        {
            return;
        }
        self.thread_agent_tools_loading.insert(thread_id.to_owned());
        self.send_bridge(ClientCommand::LoadAgentTools {
            thread_id: thread_id.to_owned(),
        });
    }

    pub fn ensure_active_thread_agent_tools_loaded(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if self.thread_agent_tools.contains_key(&tid) {
            return;
        }
        self.load_thread_agent_tools(&tid);
    }

    pub fn toggle_thread_mcp_server(&mut self, thread_id: &str, name: &str) {
        if !self.connection.is_live()
            || thread_id.is_empty()
            || self.draft_threads.contains(thread_id)
            || !self.can("orchestration:operate")
        {
            return;
        }
        let Some(list) = self.thread_agent_tools.get_mut(thread_id) else {
            return;
        };
        let mut toggled = false;
        for srv in &mut list.mcp_servers {
            if srv.name == name {
                srv.enabled = !srv.enabled;
                toggled = true;
                break;
            }
        }
        if !toggled {
            return;
        }
        let mut mcp_overrides = BTreeMap::new();
        for srv in &list.mcp_servers {
            if srv.enabled != srv.settings_enabled {
                mcp_overrides.insert(srv.name.clone(), srv.enabled);
            }
        }
        let mut skill_overrides = BTreeMap::new();
        for sk in &list.skills {
            if sk.enabled != sk.settings_enabled {
                skill_overrides.insert(sk.name.clone(), sk.enabled);
            }
        }
        self.thread_tool_overrides_saving.insert(thread_id.to_owned());
        self.send_bridge(ClientCommand::SetThreadToolOverrides {
            thread_id: thread_id.to_owned(),
            mcp_servers: mcp_overrides,
            skills: skill_overrides,
        });
    }

    pub(super) fn finish_server_settings_updated(&mut self, result: Result<Option<String>, String>) {
        match result {
            Ok(Some(notice)) => self.set_notice_banner(notice),
            Ok(None) => {}
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
                self.send_bridge(ClientCommand::RefreshProviders);
            }
        }
    }

    pub(super) fn finish_provider_update(
        &mut self,
        instance_id: &str,
        result: Result<Option<Vec<ServerProvider>>, String>,
    ) {
        self.updating_providers.remove(instance_id);
        match result {
            Ok(Some(providers)) => {
                if !providers.is_empty() {
                    self.providers = providers.into();
                    self.apply_fetched_workspace_snapshots();
                }
                self.set_notice_banner("Provider updated");
            }
            Ok(None) => {
                self.set_notice_banner("Provider update requested");
                self.refresh_providers();
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_provider_auth_state(
        &mut self,
        instance_id: &str,
        result: Result<Box<ProviderAuthState>, String>,
    ) {
        self.provider_auth_busy.remove(instance_id);
        match result {
            Ok(state) => {
                let state = *state;
                if let Some(url) = state
                    .authorization_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                {
                    open_external_url(url);
                    self.set_notice_banner("Opened provider sign-in in your browser");
                } else if state.phase == "succeeded" || state.phase == "idle" {
                    if let Some(msg) = state.message.as_deref().filter(|m| !m.trim().is_empty()) {
                        self.set_notice_banner(msg);
                    }
                    self.refresh_providers();
                } else if state.phase == "failed" {
                    let msg = state
                        .message
                        .clone()
                        .unwrap_or_else(|| "Provider authentication failed.".to_owned());
                    self.set_error_banner(msg);
                }
                self.provider_auth_states
                    .insert(instance_id.to_owned(), state);
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_server_release_checked(
        &mut self,
        _spec: &str,
        result: Result<Option<ServerNpmRelease>, String>,
    ) {
        self.server_release_checking = false;
        match result {
            Ok(Some(release)) => {
                let current = self.environment.server_version.trim();
                let is_newer = !release.version.trim().is_empty() && release.version.trim() != current;
                if is_newer {
                    self.set_notice_banner(format!(
                        "T3 Code server {} is available",
                        release.version
                    ));
                } else {
                    self.set_notice_banner("T3 Code server is up to date");
                }
                self.latest_server_release = Some(release);
            }
            Ok(None) => {
                self.latest_server_release = None;
                self.set_notice_banner("No newer server release found");
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_server_self_update(&mut self, result: Result<ServerSelfUpdateResult, String>) {
        self.server_updating = false;
        match result {
            Ok(res) => {
                self.set_notice_banner(format!(
                    "Updating server to {}…",
                    res.target_version
                ));
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_storage_cleanup(&mut self, result: Result<Box<StorageCleanupReport>, String>) {
        self.storage_cleanup_running = false;
        match result {
            Ok(report) => {
                let report = *report;
                let notice = if report.bytes_freed > 0 {
                    format!(
                        "Cleaned {} items (freed {})",
                        report.counts.removed,
                        format_bytes(report.bytes_freed)
                    )
                } else {
                    format!("Storage cleanup finished ({} removed)", report.counts.removed)
                };
                self.last_storage_cleanup = Some(report);
                self.set_notice_banner(notice);
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_database_reclaim(&mut self, result: Result<(), String>) {
        self.db_reclaiming = false;
        match result {
            Ok(()) => self.set_notice_banner("Reclaimed unused database space"),
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_agent_tools_loaded(
        &mut self,
        thread_id: &str,
        result: Result<Box<AgentToolsList>, String>,
    ) {
        self.thread_agent_tools_loading.remove(thread_id);
        if let Ok(list) = result {
            self.thread_agent_tools.insert(thread_id.to_owned(), *list);
        }
    }

    pub(super) fn finish_thread_tool_overrides_updated(
        &mut self,
        thread_id: &str,
        result: Result<(), String>,
    ) {
        self.thread_tool_overrides_saving.remove(thread_id);
        match result {
            Ok(()) => {
                self.load_thread_agent_tools(thread_id);
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
                self.load_thread_agent_tools(thread_id);
            }
        }
    }
}

#![forbid(unsafe_code)]

//! Host settings (`server.updateSettings`), provider CLI updates and authentication
//! (`server.updateProvider`, `provider.auth.start` / `logout`), server self-update
//! (`server.getNpmRelease`, `server.updateServer`), storage maintenance
//! (`server.runStorageCleanup`, `server.reclaimDatabaseSpace`), and per-thread MCP/tool toggles
//! (`tools.list`, `thread.tool-overrides.set`).

use std::collections::{BTreeMap, HashSet};

use serde_json::json;

use super::AppState;
use super::types::open_external_url;
use crate::client::ClientCommand;
use crate::protocol::{
    AgentToolsList, DatabaseStorageStatus, ProviderAuthState, ServerNpmRelease, ServerProvider,
    ServerRuntimeSettings, ServerSelfUpdateResult, StorageCleanupReport, ThreadToolOverrides,
    is_newer_semver,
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
        self.confirmed_server_settings = Some(parsed.clone());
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

    /// Track sign-in clicks by provider instance. Server-supplied flow IDs and URLs
    /// cannot create new opportunities to open the browser.
    fn provider_auth_auto_open_pending(&mut self) -> &mut HashSet<String> {
        &mut self.opened_provider_auth_flows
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
        self.provider_auth_auto_open_pending().insert(instance_id.to_owned());
        self.send_bridge(ClientCommand::ProviderAuthStart {
            instance_id: instance_id.to_owned(),
        });
    }

    pub fn cancel_provider_auth(&mut self, instance_id: &str) {
        self.provider_auth_auto_open_pending().remove(instance_id);
        if !self.connection.is_live() || !self.can("providers:manage") {
            return;
        }
        let flow_id = self
            .provider_auth_states
            .get(instance_id)
            .and_then(|st| st.flow_id.clone())
            .filter(|f| !f.trim().is_empty());
        self.provider_auth_busy.remove(instance_id);
        self.send_bridge(ClientCommand::ProviderAuthUnsubscribe {
            instance_id: instance_id.to_owned(),
        });
        if let Some(flow_id) = flow_id {
            self.send_bridge(ClientCommand::ProviderAuthCancel {
                instance_id: instance_id.to_owned(),
                flow_id,
            });
        }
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

    /// Whether this server can complete `server.updateServer` directly from r3 (excluding
    /// `desktop-managed` hosts that require a separate desktop commit flow) and the current
    /// session has `environment:maintain`.
    pub fn can_self_update_server(&self) -> bool {
        self.connection.is_live()
            && self.can("environment:maintain")
            && self
                .environment
                .capabilities
                .server_self_update
                .as_deref()
                .is_some_and(|m| !m.is_empty() && m != "desktop-managed")
    }

    /// Returns the checked release when it is strictly newer than the connected server version.
    pub fn newer_server_release(&self) -> Option<&ServerNpmRelease> {
        let current = self.environment.server_version.trim();
        self.latest_server_release
            .as_ref()
            .filter(|r| is_newer_semver(&r.version, current))
    }

    pub fn update_server_now(&mut self) {
        if !self.connection.is_live() || self.server_updating {
            return;
        }
        if !self.can("environment:maintain") {
            self.set_error_banner("Your permissions on this server don’t allow updating the server.");
            return;
        }
        if !self.can_self_update_server() {
            self.set_error_banner("This server does not support remote self-update.");
            return;
        }
        let Some(release) = self.newer_server_release().cloned() else {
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

    pub fn load_database_storage(&mut self) {
        if !self.connection.is_live()
            || self.db_storage_loading
            || self.environment.capabilities.database_storage != Some(true)
        {
            return;
        }
        self.db_storage_loading = true;
        self.send_bridge(ClientCommand::LoadDatabaseStorage);
    }

    pub fn can_reclaim_database_space(&self) -> bool {
        self.connection.is_live()
            && self.can("environment:maintain")
            && self
                .db_storage
                .as_ref()
                .is_none_or(DatabaseStorageStatus::can_reclaim)
    }

    pub fn request_reclaim_database_space(&mut self) {
        if !self.can_reclaim_database_space() || self.db_reclaiming {
            if self.connection.is_live() && !self.can("environment:maintain") {
                self.set_error_banner(
                    "Your permissions on this server don’t allow reclaiming database space.",
                );
            }
            return;
        }
        self.confirming_db_reclaim = true;
    }

    pub fn cancel_reclaim_database_space(&mut self) {
        self.confirming_db_reclaim = false;
    }

    pub fn reclaim_database_space(&mut self) {
        if !self.connection.is_live() || self.db_reclaiming {
            return;
        }
        if !self.can("environment:maintain") {
            self.confirming_db_reclaim = false;
            self.set_error_banner("Your permissions on this server don’t allow reclaiming database space.");
            return;
        }
        if self
            .db_storage
            .as_ref()
            .is_some_and(|st| !st.can_reclaim())
        {
            self.confirming_db_reclaim = false;
            self.set_error_banner(
                "This server cannot restart itself for database compaction. Run the compact command on the host instead.",
            );
            return;
        }
        self.confirming_db_reclaim = false;
        self.db_reclaiming = true;
        self.send_bridge(ClientCommand::ReclaimDatabaseSpace);
    }

    pub fn load_thread_agent_tools(&mut self, thread_id: &str) {
        if !self.connection.is_live()
            || thread_id.is_empty()
            || self.draft_threads.contains(thread_id)
        {
            return;
        }
        if self.thread_agent_tools_loading.contains(thread_id) {
            self.thread_agent_tools_reload_pending
                .insert(thread_id.to_owned());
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
        let mut toggled_state: Option<(bool, bool)> = None;
        for srv in &mut list.mcp_servers {
            if srv.name == name {
                srv.enabled = !srv.enabled;
                toggled_state = Some((srv.enabled, srv.settings_enabled));
                break;
            }
        }
        let Some((next_enabled, settings_enabled)) = toggled_state else {
            return;
        };
        // Preserve the thread's actual stored `toolOverrides` from `ThreadShell` (so explicit
        // overrides for unavailable servers, skills, or tools matching current settings are never
        // erased), falling back to effective diff only when the shell has no `toolOverrides`.
        let mut overrides = self
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .and_then(|t| t.tool_overrides.as_deref())
            .cloned()
            .unwrap_or_else(|| {
                let mut mcp = BTreeMap::new();
                for srv in &list.mcp_servers {
                    if srv.name != name && srv.enabled != srv.settings_enabled {
                        mcp.insert(srv.name.clone(), srv.enabled);
                    }
                }
                let mut skills = BTreeMap::new();
                for sk in &list.skills {
                    if sk.enabled != sk.settings_enabled {
                        skills.insert(sk.name.clone(), sk.enabled);
                    }
                }
                ThreadToolOverrides {
                    mcp_servers: mcp,
                    skills,
                }
            });
        if next_enabled == settings_enabled {
            overrides.mcp_servers.remove(name);
        } else {
            overrides.mcp_servers.insert(name.to_owned(), next_enabled);
        }
        if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            thr.tool_overrides = if overrides.mcp_servers.is_empty() && overrides.skills.is_empty()
            {
                None
            } else {
                Some(Box::new(overrides.clone()))
            };
        }
        self.thread_tool_overrides_saving.insert(thread_id.to_owned());
        self.send_bridge(ClientCommand::SetThreadToolOverrides {
            thread_id: thread_id.to_owned(),
            mcp_servers: overrides.mcp_servers,
            skills: overrides.skills,
        });
    }

    pub(super) fn finish_server_settings_updated(&mut self, result: Result<Option<String>, String>) {
        match result {
            Ok(Some(notice)) => self.set_notice_banner(notice),
            Ok(None) => {}
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
                if let Some(confirmed) = self.confirmed_server_settings.clone() {
                    self.fast_worktree_checkout = confirmed.fast_worktree_checkout;
                    self.server_settings = confirmed;
                    self.sync_prompt_suggestion_subscription();
                }
                self.send_bridge(ClientCommand::RefreshServerConfig);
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

    fn handle_provider_auth_link(&mut self, instance_id: &str, state: &mut ProviderAuthState) {
        let Some(url) = state.effective_url().and_then(crate::protocol::safe_external_url) else {
            return;
        };
        if !url.starts_with("https://") {
            // Settings shows the message beside the manual Open sign-in button.
            let message = state.message.get_or_insert_default();
            if !message.is_empty() {
                message.push(' ');
            }
            message.push_str(&format!("Review {url} before opening it over insecure HTTP."));
            return;
        }
        if (state.instance_id.is_empty() || state.instance_id == instance_id)
            && self.provider_auth_auto_open_pending().remove(instance_id)
        {
            open_external_url(&url);
            self.set_notice_banner("Opened provider sign-in in your browser");
        }
    }

    pub(super) fn finish_provider_auth_state(
        &mut self,
        instance_id: &str,
        result: Result<Box<ProviderAuthState>, String>,
    ) {
        match result {
            Ok(state) => {
                let mut state = *state;
                if state.is_active() {
                    self.provider_auth_busy.insert(instance_id.to_owned());
                    self.handle_provider_auth_link(instance_id, &mut state);
                } else {
                    self.provider_auth_busy.remove(instance_id);
                    self.provider_auth_auto_open_pending().remove(instance_id);
                    self.send_bridge(ClientCommand::ProviderAuthUnsubscribe {
                        instance_id: instance_id.to_owned(),
                    });
                }
                if state.phase == "succeeded" || state.phase == "idle" {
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
                self.provider_auth_busy.remove(instance_id);
                self.provider_auth_auto_open_pending().remove(instance_id);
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
                let is_newer = is_newer_semver(&release.version, current);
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

    pub(super) fn finish_database_storage_loaded(
        &mut self,
        result: Result<Option<Box<DatabaseStorageStatus>>, String>,
    ) {
        self.db_storage_loading = false;
        if let Ok(status) = result {
            self.db_storage = status.map(|b| *b);
        }
    }

    pub(super) fn finish_database_reclaim(&mut self, result: Result<(), String>) {
        self.db_reclaiming = false;
        match result {
            Ok(()) => self.set_notice_banner(
                "Database space reclaim requested — the server will restart to compact",
            ),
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
        if self.thread_agent_tools_reload_pending.remove(thread_id) {
            self.load_thread_agent_tools(thread_id);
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

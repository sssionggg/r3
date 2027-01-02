#![forbid(unsafe_code)]

use super::*;
use std::sync::Arc;

use rune::TextEdit;

use crate::client::{
    AuthMode, ClientCommand, ConnectConfig, parse_pairing_url,
};
use crate::protocol::{AuthSessionState, EnvironmentDescriptor, ScriptSettings};
use crate::storage::{SavedEnvironment, clear_warm_cache, ensure_dpop_key};
use super::env_catalog::normalize_origin;
use crate::t3_connect::{
    ClerkAuthStep, DpopKeyPair, PersistedCloudAccount,
};

/// The exact action held until the user decides. Never reconstruct it from edited fields.
pub(super) enum LeaveServer {
    Disconnect,
    Connect(String, ConnectRequest),
    Cloud { environment_id: String, label: String },
    StartLocal,
    DisableEnvironment(String),
    RemoveEnvironment(String),
    DisableLocalEnvironment,
}

pub(super) fn is_loopback_origin(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(crate::protocol::is_loopback_host))
        .unwrap_or(false)
}

/// What the connection says while `t3 serve` starts on this computer, before there is an address.
const STARTING_LOCAL_SERVER: &str = "Starting local t3 serve…";

impl AppState {
    /// The origin of the address or pairing link in the form, once it is one.
    fn typed_origin(&self) -> Option<String> {
        let typed = &self.server_url.text;
        let url = parse_pairing_url(typed).map_or_else(|| typed.clone(), |(origin, _)| origin);
        normalize_origin(&crate::client::normalize_base_url(&url).ok()?)
    }

    /// Puts a token or code nobody typed in the form, for the address that is in it.
    pub(super) fn fill_in_credential(&mut self, credential: String) {
        self.credential = TextEdit::new(credential);
        self.credential_origin = self.typed_origin();
        self.credential_filled_in = true;
    }

    pub(super) fn clear_credential(&mut self) {
        self.credential = TextEdit::new("");
        self.credential_origin = None;
        self.credential_filled_in = false;
    }

    /// Drops a token or code that r3 filled in, after connecting with it failed. What the user
    /// typed stays, to be corrected.
    pub(super) fn clear_filled_in_credential(&mut self) {
        if self.credential_filled_in {
            self.clear_credential();
        }
    }

    /// The user changed the token or code, which is then for the address above it.
    pub fn credential_edited(&mut self) {
        self.credential_origin = self.typed_origin();
        self.credential_filled_in = false;
    }

    /// The user changed the address. Extract a pasted pairing link immediately so its token is
    /// bound to the link's origin before any further edit, and drop credentials bound elsewhere.
    pub fn server_url_edited(&mut self) {
        if let Some((origin, code)) = parse_pairing_url(&self.server_url.text) {
            self.server_url = TextEdit::new(origin);
            self.fill_in_credential(code);
            self.auth_mode = AuthMode::PairingCode;
            return;
        }
        if let Some(origin) = self.typed_origin()
            && self.credential_origin.as_ref().is_some_and(|bound| *bound != origin)
        {
            self.clear_credential();
        }
    }

    /// The user changed the SSH host or port; drop any previously entered SSH token or pairing code.
    pub fn ssh_target_edited(&mut self) {
        self.ssh_credential = TextEdit::new("");
    }

    pub(super) fn is_starting_local_server(&self) -> bool {
        matches!(&self.connection, ConnectionState::Connecting(s) if s == STARTING_LOCAL_SERVER)
    }

    /// A token that server `env_id` on this computer gave r3, to use on whatever port it has now.
    /// Anything on this computer can say it has that ID, so a token for a remote server, or one
    /// that only ever went over HTTPS, is never one of these.
    pub(super) fn reusable_loopback_token(&self, env_id: &str) -> Option<String> {
        if env_id.is_empty() {
            return None;
        }
        let saved = self.persisted.saved_environments.iter().find(|e| {
            e.id == env_id
                && !e.bearer_token.is_empty()
                && !e.paired_over_https
                && is_loopback_origin(&e.base_url)
        });
        if let Some(saved) = saved {
            return Some(saved.bearer_token.clone());
        }
        let routes = self
            .persisted
            .environment_catalog
            .iter()
            .filter(|c| c.environment_id == env_id)
            .flat_map(|c| &c.routes);
        routes
            .filter(|r| r.ssh_target.is_none())
            .filter(|r| r.base_url.as_deref().is_some_and(is_loopback_origin))
            .find_map(|r| match &r.auth {
                // One borrowed from another route was given for that route.
                crate::storage::RouteAuth::Bearer {
                    token,
                    paired_over_https: false,
                    shared_from_route_id: None,
                } if !token.is_empty() => Some(token.clone()),
                _ => None,
            })
    }

    /// Unsaved work that will be lost on quit (`leaving_server == false`) or when disconnecting /
    /// switching servers (`leaving_server == true`). Brand-new unsaved scheduled task forms survive
    /// a server switch (only edits to an existing server's tasks are dropped), so they count only
    /// for quitting.
    pub fn unsaved_work_items(&self, leaving_server: bool) -> Vec<String> {
        let mut losses = Vec::new();
        match self.unsaved_file_count() {
            0 => {}
            1 => losses.push("1 unsaved file edit".to_owned()),
            n => losses.push(format!("{n} unsaved file edits")),
        }
        let has_drafts = !self.composer_is_empty()
            || self.composer_drafts.values().any(|draft| !draft.is_empty())
            || self.composer_aside.as_ref().is_some_and(|draft| !draft.is_empty())
            || self.returned_messages.values().any(|draft| !draft.is_empty())
            || !self.composer_stashes.is_empty()
            || self.composer_citation_drafts.values().any(|citations| !citations.is_empty())
            || self.side_chat_citations.values().any(|citations| !citations.is_empty())
            || self
                .side_chat_composers
                .values()
                .chain(self.popout_composers.values())
                .any(|edit| !edit.text.trim().is_empty());
        let has_master_draft = !self.master.input.text.trim().is_empty()
            || !self.master.attachments.is_empty()
            || !self.master.attached_threads.is_empty()
            || !self.master.attached_projects.is_empty()
            || self.master.pending_launch.is_some();
        if self.keeps_drafts() {
            if self.citation_editor.is_some() {
                losses.push("the comment you’re writing on a quote".to_owned());
            }
            if has_master_draft {
                losses.push("unsent Hub message".to_owned());
            }
        } else if has_drafts || has_master_draft || self.citation_editor.is_some() {
            losses.push("unsent drafts and any attached files or citations".to_owned());
        }
        if !self.pr_reply.text.trim().is_empty()
            || !self.pr_comment.text.trim().is_empty()
            || self.pr_reply_drafts.values().any(|edit| !edit.text.trim().is_empty())
        {
            losses.push("unsent pull request replies".to_owned());
        }
        if !self.issue_comment.text.trim().is_empty() {
            losses.push("an unsent issue comment".to_owned());
        }
        if self.pr_reviews.has_unsent() {
            losses.push("a pull request review you haven’t sent".to_owned());
        }
        if self.pending_commit.as_ref().is_some_and(|p| !p.message.text.trim().is_empty())
            || !self.commit_message.text.trim().is_empty()
            || !self.new_branch_name.text.trim().is_empty()
            || self
                .git_drafts
                .values()
                .any(|draft| {
                    !draft.commit_message.trim().is_empty()
                        || !draft.new_branch_name.trim().is_empty()
                })
        {
            losses.push("unsent Git commit or branch notes".to_owned());
        }
        let has_partial_answers = self.runtime_requests.drafts.values().any(|qs| {
            qs.values().any(|draft| match draft {
                crate::app::QuestionDraft::Selected(values) => !values.is_empty(),
                crate::app::QuestionDraft::Custom(edit) => !edit.text.trim().is_empty(),
            })
        }) || self
            .runtime_requests
            .panel_custom_edits
            .values()
            .any(|edit| !edit.text.trim().is_empty())
            || self
                .workflow_replies
                .values()
                .any(|reply| reply.sending.is_none() && !reply.reason.text.trim().is_empty());
        if has_partial_answers {
            losses.push("unsubmitted answers".to_owned());
        }
        let has_edited_tasks = self.new_task.is_changed()
            || self
                .task_drafts
                .iter()
                .any(|(id, form)| id.is_some() && form.is_changed());
        let has_new_task_draft = !leaving_server
            && (self.new_task.has_unsaved_new_draft()
                || self
                    .task_drafts
                    .get(&None)
                    .is_some_and(crate::app::TaskForm::has_unsaved_new_draft));
        if has_edited_tasks || has_new_task_draft || self.workflow_defs.is_dirty() {
            losses.push("unsaved automation changes".to_owned());
        }
        // When quitting the app, also protect unsaved work preserved in any pooled background
        // environments.
        if !leaving_server {
            let keeps_drafts = self.keeps_drafts();
            for other in self.other_servers.list() {
                for item in other.live.unsaved_work_items(keeps_drafts) {
                    losses.push(format!("{item} on {}", other.label));
                }
            }
        }
        losses
    }

    pub fn format_unsaved_work_summary(losses: &[String]) -> String {
        match losses {
            [] => "Your changes have been saved.".to_owned(),
            [one] => format!("You’ll lose {one}."),
            [first, second] => format!("You’ll lose {first} and {second}."),
            _ => format!(
                "You’ll lose {}, and {}.",
                losses[..losses.len() - 1].join(", "),
                losses.last().map(String::as_str).unwrap_or_default(),
            ),
        }
    }

    /// Unsaved work that will be lost by a specific destructive action (including pooled
    /// background environments when disconnecting all or disabling/removing a pooled machine).
    pub(super) fn unsaved_work_items_for_action(&self, action: &LeaveServer) -> Vec<String> {
        let keeps_drafts = self.keeps_drafts();
        match action {
            LeaveServer::Disconnect => {
                let mut losses = self.unsaved_work_items(true);
                for other in self.other_servers.list() {
                    for item in other.live.unsaved_work_items(keeps_drafts) {
                        losses.push(format!("{item} on {}", other.label));
                    }
                }
                losses
            }
            LeaveServer::DisableEnvironment(env_id) | LeaveServer::RemoveEnvironment(env_id) => {
                if self.environment.environment_id == *env_id {
                    self.unsaved_work_items(true)
                } else if let Some(other) = self.other_servers.get(env_id) {
                    other
                        .live
                        .unsaved_work_items(keeps_drafts)
                        .into_iter()
                        .map(|item| format!("{item} on {}", other.label))
                        .collect()
                } else {
                    Vec::new()
                }
            }
            LeaveServer::DisableLocalEnvironment => {
                let local_ids: HashSet<&str> = self
                    .persisted
                    .environment_catalog
                    .iter()
                    .filter(|c| c.is_local)
                    .map(|c| c.environment_id.as_str())
                    .collect();
                let focused_is_local = local_ids.contains(self.environment.environment_id.as_str())
                    || matches!(&self.connection, ConnectionState::Connected { base_url, .. }
                        if !self.connected_via_t3_connect
                            && self.active_ssh_tunnel.is_none()
                            && is_loopback_origin(base_url));
                let mut losses = if focused_is_local {
                    self.unsaved_work_items(true)
                } else {
                    Vec::new()
                };
                for other in self.other_servers.list() {
                    if local_ids.contains(other.id.as_str()) {
                        for item in other.live.unsaved_work_items(keeps_drafts) {
                            losses.push(format!("{item} on {}", other.label));
                        }
                    }
                }
                losses
            }
            LeaveServer::Connect(..) | LeaveServer::Cloud { .. } | LeaveServer::StartLocal => {
                self.unsaved_work_items(true)
            }
        }
    }

    pub fn disconnect_prompt(&self) -> Option<(bool, String)> {
        let action = self.pending_disconnect_confirm.as_ref()?;
        let switching = !matches!(
            action,
            LeaveServer::Disconnect
                | LeaveServer::DisableEnvironment(_)
                | LeaveServer::RemoveEnvironment(_)
                | LeaveServer::DisableLocalEnvironment
        );
        let losses = self.unsaved_work_items_for_action(action);
        let summary = Self::format_unsaved_work_summary(&losses);
        Some((switching, summary))
    }

    pub fn cancel_disconnect(&mut self) {
        self.pending_disconnect_confirm = None;
        self.pending_open_thread = None;
    }

    pub fn confirm_disconnect(&mut self) {
        if let Some(action) = self.pending_disconnect_confirm.take() {
            self.leave_server(action);
        }
    }

    pub(super) fn request_leave(&mut self, action: LeaveServer, same_server: bool) {
        if self.pending_disconnect_confirm.is_some() {
            return;
        }
        if !same_server && !self.unsaved_work_items_for_action(&action).is_empty() {
            self.clear_active_tooltip();
            self.pending_disconnect_confirm = Some(action);
            return;
        }
        self.leave_server(action);
    }

    fn leave_server(&mut self, action: LeaveServer) {
        match action {
            LeaveServer::Disconnect => self.disconnect_now(),
            LeaveServer::Connect(status, request) => {
                self.begin_connecting(status);
                self.connect_request = Some(request.clone());
                if let Some(bridge) = self.bridge.as_ref() {
                    bridge.send(request.into_command());
                }
            }
            LeaveServer::Cloud { environment_id, label } => {
                self.connect_cloud_now(environment_id, label)
            }
            LeaveServer::StartLocal => {
                self.begin_connecting(STARTING_LOCAL_SERVER.to_owned());
                if let Some(hb) = self.host_bridge() {
                    hb.send(ClientCommand::StartManagedLocalServer);
                }
            }
            LeaveServer::DisableEnvironment(env_id) => {
                self.disable_catalog_environment_now(&env_id);
            }
            LeaveServer::RemoveEnvironment(env_id) => {
                self.remove_catalog_environment_now(&env_id);
            }
            LeaveServer::DisableLocalEnvironment => {
                self.disable_local_environment_now();
            }
        }
    }

    pub fn discover_local_servers(&mut self) {
        let has_bridge = self.host_bridge().is_some();
        self.start_refresh_spin(RefreshTarget::LocalServers, has_bridge);
        if let Some(bridge) = self.host_bridge() {
            bridge.send(ClientCommand::DiscoverLocalServers);
        }
    }

    pub fn discover_ssh_hosts(&mut self) {
        let has_bridge = self.host_bridge().is_some();
        self.start_refresh_spin(RefreshTarget::SshHosts, has_bridge);
        if let Some(bridge) = self.host_bridge() {
            bridge.send(ClientCommand::DiscoverSshHosts);
        }
    }

    /// Opens the Connect modal in additive mode ("+ Add environment") so connecting a new
    /// machine adds it alongside already-connected environments without disconnecting them.
    pub fn open_add_environment_modal(&mut self) {
        self.connect_additive_mode = true;
        self.connect_error = None;
        self.open_modal(ActiveModal::Connect);
    }

    /// Attaches a discovered local server simultaneously alongside any already-connected remote
    /// environments (or focuses it immediately if already connected).
    pub fn add_discovered_local_server(&mut self, idx: usize) {
        let Some(srv) = self.discovered_local_servers.get(idx).cloned() else {
            return;
        };
        if self.focus_environment(&srv.environment_id, None) {
            self.close_connect();
            return;
        }
        let prev = self.connect_additive_mode;
        self.connect_additive_mode = true;
        self.attach_discovered_local_server(idx);
        if self.pending_additive_bridge.is_none() && !self.is_connecting() {
            self.connect_additive_mode = prev;
        }
    }

    /// Centralized Connect modal submit honoring `connect_additive_mode` for Enter, footer
    /// Connect/Add button, and SSH password prompt submission.
    pub fn submit_connect_modal(&mut self) {
        match self.connect_tab {
            ConnectModalTab::Direct => self.connect_to_server(),
            ConnectModalTab::Ssh => {
                if self.pending_ssh_password_prompt.is_some() {
                    self.submit_ssh_password_prompt();
                } else {
                    self.connect_ssh_environment();
                }
            }
            ConnectModalTab::T3Connect => match &self.cloud_auth_step {
                ClerkAuthStep::Idle => self.cloud_start_email_sign_in(),
                ClerkAuthStep::AwaitingEmailCode { .. }
                | ClerkAuthStep::AwaitingPassword { .. } => self.cloud_submit_first_factor(),
                ClerkAuthStep::AwaitingSecondFactor { .. } => self.cloud_submit_second_factor(),
            },
        }
    }

    pub fn is_connecting(&self) -> bool {
        matches!(self.connection, ConnectionState::Connecting(_))
            || self.pending_additive_bridge.is_some()
    }

    /// Clears what the last attempt left behind and shows `status` until the next answer.
    fn begin_connecting(&mut self, status: String) {
        self.auto_connect_paused = false;
        self.connect_error = None;
        self.connect_request = None;
        self.error_banner = None;
        self.notice_banner = None;
        self.pending_identity_mismatch = None;
        self.pending_ssh_password_prompt = None;
        self.ssh_password_input = TextEdit::new("");
        self.connection = ConnectionState::Connecting(status);
    }

    fn send_connect_request(&mut self, status: String, mut request: ConnectRequest) {
        let current = self.environment.environment_id.clone();
        let same_server = match &request {
            ConnectRequest::Direct(cfg) => cfg.expected_environment_id.as_ref().map_or_else(
                || {
                    matches!(&self.connection, ConnectionState::Connected { base_url, .. }
                    if base_url.trim_end_matches('/') == cfg.base_url.trim().trim_end_matches('/'))
                },
                |id| id == &current,
            ),
            ConnectRequest::Ssh { target, expected_environment_id, .. } => {
                expected_environment_id.as_ref().map_or_else(
                    || {
                        self.active_ssh_tunnel.as_ref().is_some_and(|tunnel| {
                            tunnel.destination == target.destination()
                                && tunnel.ssh_port == target.ssh_port
                                && tunnel.remote_port == target.remote_port
                        })
                    },
                    |id| id == &current,
                )
            }
            ConnectRequest::LocalServer(server) => server.environment_id == current,
        };
        // If the target environment is already live in the simultaneous pool, hot-swap instantly!
        let target_env_id = match &request {
            ConnectRequest::Direct(cfg) => cfg.expected_environment_id.clone(),
            ConnectRequest::Ssh { expected_environment_id, .. } => {
                expected_environment_id.clone()
            }
            ConnectRequest::LocalServer(srv) => Some(srv.environment_id.clone()),
        };
        if let Some(eid) = target_env_id.as_deref()
            && self.other_servers.get(eid).is_some_and(|o| {
                o.reach == super::other_servers::Reach::Live && o.bridge.is_some()
            })
            && self.focus_environment(eid, None)
        {
            self.close_connect();
            return;
        }

        // Additive connect: run on a separate pending bridge so failures, invalid credentials, or
        // cancellation NEVER disturb the focused environment or any pooled environments!
        if self.connect_additive_mode && self.connection.is_live() && !same_server {
            self.connect_error = None;
            self.pending_identity_mismatch = None;
            self.pending_ssh_password_prompt = None;
            self.ssh_password_input = TextEdit::new("");
            let bridge = self.spawn_foreground_bridge();
            bridge.send(request.clone().into_command());
            self.pending_additive_bridge = Some(bridge);
            self.pending_additive_ssh_tunnel = None;
            self.pending_additive_status = Some(status);
            self.pending_additive_request = Some(request);
            return;
        }

        // Even at the same address, a different identity must go through the switch guard.
        if same_server && !current.is_empty() {
            request = request.expecting(current.clone());
        }
        self.request_leave(LeaveServer::Connect(status, request), same_server);
    }

    /// Gives up on the connection being made. The worker may still be busy with it, so whatever it
    /// says until it catches up is ignored.
    pub fn cancel_connecting(&mut self) {
        if let Some(bridge) = self.pending_additive_bridge.take() {
            bridge.send(ClientCommand::CancelConnect);
            bridge.retire();
            self.pending_additive_status = None;
            self.pending_additive_request = None;
            self.connect_error = None;
            self.pending_identity_mismatch = None;
            self.pending_ssh_password_prompt = None;
            self.ssh_password_input = TextEdit::new("");
            return;
        }
        if !self.is_connecting() {
            return;
        }
        if self.bridge.as_ref().is_some_and(|b| b.try_send(ClientCommand::CancelConnect)) {
            self.cancelled_connects += 1;
        }
        self.auto_connect_paused = true;
        self.connect_request = None;
        self.connect_error = None;
        self.pending_open_thread = None;
        self.cloud_busy = false;
        self.reset_recaps();
        self.reset_scratch();
        self.reset_runtime_requests();
        self.connection = ConnectionState::Disconnected;
        self.connected_via_t3_connect = false;
    }

    /// Says what went wrong where it will be seen: in the Connect dialog while that is open.
    pub(super) fn report_connect_problem(&mut self, error: String) {
        if self.active_modal == ActiveModal::Connect {
            self.connect_error = Some(error);
        } else {
            self.set_error_banner(error);
        }
    }

    /// Closes the Connect dialog. A connection being made goes on without it.
    pub fn close_connect(&mut self) {
        self.credential_visible = false;
        self.clear_credential();
        self.ssh_credential = TextEdit::new("");
        self.ssh_password_input = TextEdit::new("");
        self.connect_error = None;
        self.pending_identity_mismatch = None;
        self.connect_additive_mode = false;
        if self.active_modal == ActiveModal::Connect {
            self.active_modal = ActiveModal::None;
        }
    }

    pub fn prefill_ssh_host(&mut self, host: &crate::ssh::DiscoveredSshHost) {
        self.ssh_host_input = TextEdit::new(host.alias.clone());
        self.ssh_port_input = TextEdit::new(
            host.port
                .filter(|&p| p != 22)
                .map(|p| p.to_string())
                .unwrap_or_default(),
        );
        self.ssh_remote_port_input =
            TextEdit::new(crate::ssh::DEFAULT_REMOTE_T3_PORT.to_string());
        self.ssh_credential = TextEdit::new("");
        self.pending_ssh_password_prompt = None;
        self.ssh_password_input = TextEdit::new("");
        self.connect_error = None;
    }

    pub fn connect_ssh_environment(&mut self) {
        if self.is_connecting() {
            return;
        }
        let target = match crate::ssh::SshTunnelTarget::parse(
            &self.ssh_host_input.text,
            &self.ssh_port_input.text,
            &self.ssh_remote_port_input.text,
        ) {
            Ok(t) => t,
            Err(err) => {
                self.connect_error = Some(err);
                return;
            }
        };
        self.suppress_auto_connect = false;

        // Reuse any saved bearer token & pinned environment ID for this SSH host/remote port
        // when the user did not manually enter a credential.
        let mut credential = self.ssh_credential.text.trim().to_owned();
        let mut auth_mode = self.ssh_auth_mode;
        let mut expected_environment_id = None;
        if credential.is_empty()
            && let Some(saved) =
                self.persisted.saved_ssh_targets.iter().find(|s| s.is_target(&target))
        {
            if !saved.bearer_token.is_empty() {
                credential = saved.bearer_token.clone();
                auth_mode = AuthMode::BearerToken;
            }
            expected_environment_id = saved.environment_id.clone();
        }
        if auth_mode == AuthMode::PairingCode {
            self.ssh_credential = TextEdit::new("");
        }
        self.send_ssh_request(target, auth_mode, credential, None, expected_environment_id);
    }

    fn send_ssh_request(
        &mut self,
        target: crate::ssh::SshTunnelTarget,
        auth_mode: AuthMode,
        credential: String,
        ssh_password: Option<String>,
        expected_environment_id: Option<String>,
    ) {
        let doing = if ssh_password.is_some() { "Authenticating" } else { "Opening" };
        self.send_connect_request(
            format!("{doing} SSH tunnel to {}…", target.destination()),
            ConnectRequest::Ssh {
                target,
                auth_mode,
                credential,
                ssh_password,
                expected_environment_id,
            },
        );
    }

    pub fn connect_saved_ssh_target(&mut self, saved: crate::storage::SavedSshTarget) {
        if self.is_connecting() {
            return;
        }
        let target = crate::ssh::SshTunnelTarget {
            host: saved.host,
            user: saved.user,
            ssh_port: saved.ssh_port,
            remote_port: saved.remote_port,
        };
        self.ssh_host_input = TextEdit::new(target.destination());
        self.ssh_port_input =
            TextEdit::new(target.ssh_port.map(|p| p.to_string()).unwrap_or_default());
        self.ssh_remote_port_input = TextEdit::new(target.remote_port.to_string());
        self.ssh_credential = TextEdit::new("");
        self.suppress_auto_connect = false;
        self.send_ssh_request(
            target,
            AuthMode::BearerToken,
            saved.bearer_token,
            None,
            saved.environment_id,
        );
    }

    /// Requests forgetting a saved SSH server, routing through the unsaved-work confirmation
    /// dialog when removing it would discard unsaved edits in a pooled session.
    pub fn request_remove_saved_ssh_target(&mut self, target: crate::ssh::SshTunnelTarget) {
        let mut candidate_envs: HashSet<String> = self
            .persisted
            .saved_ssh_targets
            .iter()
            .filter(|t| t.is_target(&target))
            .filter_map(|t| t.environment_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        for cat in &self.persisted.environment_catalog {
            if cat
                .routes
                .iter()
                .any(|r| r.ssh_target.as_ref().is_some_and(|s| s.is_target(&target)))
            {
                candidate_envs.insert(cat.environment_id.clone());
            }
        }
        for env_id in candidate_envs {
            let has_other_route = self
                .persisted
                .environment_catalog
                .iter()
                .find(|c| c.environment_id == env_id)
                .is_some_and(|c| {
                    c.is_local
                        || c.routes
                            .iter()
                            .any(|r| !r.ssh_target.as_ref().is_some_and(|s| s.is_target(&target)))
                })
                || self.persisted.saved_environments.iter().any(|e| e.id == env_id)
                || self.persisted.opened_connect_servers.contains_key(&env_id);
            if !has_other_route {
                let action = LeaveServer::RemoveEnvironment(env_id);
                if !self.unsaved_work_items_for_action(&action).is_empty() {
                    self.request_leave(action, false);
                    return;
                }
            }
        }
        self.remove_saved_ssh_target(&target);
    }

    /// Forgets one saved SSH server, and not another account or port on the same host. A server
    /// that was only reached through it is forgotten too.
    pub fn remove_saved_ssh_target(&mut self, target: &crate::ssh::SshTunnelTarget) {
        let same_ssh_target = |a: &crate::ssh::SshTunnelTarget, b: &crate::ssh::SshTunnelTarget| {
            a.host.eq_ignore_ascii_case(&b.host)
                && a.user == b.user
                && a.ssh_port.unwrap_or(22) == b.ssh_port.unwrap_or(22)
                && a.remote_port == b.remote_port
        };
        if matches!(
            &self.connect_request,
            Some(ConnectRequest::Ssh { target: in_flight, .. }) if same_ssh_target(in_flight, target)
        ) {
            self.cancel_connecting();
        }
        if matches!(
            &self.pending_additive_request,
            Some(ConnectRequest::Ssh { target: in_flight, .. }) if same_ssh_target(in_flight, target)
        ) {
            self.pending_additive_request = None;
            self.pending_additive_bridge = None;
            self.pending_additive_status = None;
        }
        let mut reached: HashSet<String> = self
            .persisted
            .saved_ssh_targets
            .iter()
            .filter(|t| t.is_target(target))
            .filter_map(|t| t.environment_id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        self.persisted.saved_ssh_targets.retain(|t| !t.is_target(target));
        // The catalog has its own copy of the target and its token. While that is there, r3 keeps
        // connecting to it in the background.
        for cat in &mut self.persisted.environment_catalog {
            let before = cat.routes.len();
            cat.routes.retain(|r| !r.ssh_target.as_ref().is_some_and(|s| s.is_target(target)));
            if cat.routes.len() != before {
                reached.insert(cat.environment_id.clone());
            }
        }
        self.persisted.environment_catalog.retain(|cat| {
            !cat.routes.is_empty() || cat.is_local || !reached.contains(&cat.environment_id)
        });
        for env_id in &reached {
            let is_still_saved = self
                .persisted
                .environment_catalog
                .iter()
                .any(|c| c.environment_id == *env_id)
                || self.persisted.saved_environments.iter().any(|e| e.id == *env_id)
                || self.persisted.opened_connect_servers.contains_key(env_id);
            if !is_still_saved {
                let scopes = self.scopes_of_server(env_id);
                self.forget_server_data(env_id, &scopes);
            }
        }
        let ssh_scope = super::ssh_scope_key(
            "",
            &target.destination(),
            target.ssh_port,
            target.remote_port,
        );
        self.draft_keeper.files.forget_matching(|key| key.ends_with(&ssh_scope));
        self.save_persisted();
    }

    /// Every key the drafts of `env_id` may be kept under. Ask before its saved routes are removed.
    pub(super) fn scopes_of_server(&self, env_id: &str) -> Vec<String> {
        let mut scopes = Self::saved_scope_keys(&self.persisted, env_id);
        if let Some(server) = self.other_servers.get(env_id) {
            scopes.extend(server.live.draft_server_key.clone());
        }
        if self.environment.environment_id == env_id {
            scopes.extend(self.draft_server_key());
        }
        scopes
    }

    /// Lets go of what r3 keeps about a server, now that no way to it is saved. The open one keeps
    /// what it still shows.
    pub(super) fn forget_server_data(&mut self, env_id: &str, scopes: &[String]) {
        self.persisted.opened_connect_servers.remove(env_id);
        self.persisted.cached_connect_sessions.remove(env_id);
        self.persisted.queued_thread_changes.retain(|q| q.environment_id != env_id);
        self.persisted.hidden_servers.retain(|hidden| hidden != env_id);
        self.persisted.excluded_sidebar_environments.retain(|hidden| hidden != env_id);
        self.other_servers.list_mut().retain(|o| o.id != env_id);
        self.master_feed.forget_env(env_id);
        self.fail_hub_attachments_without_server();
        self.work_news.forget_env(env_id);
        if self.persisted.primary_master_env_id.as_deref() == Some(env_id) {
            self.persisted.primary_master_env_id = None;
        }
        if self.environment.environment_id == env_id {
            return;
        }
        let connect = format!("{env_id}@connect:");
        let ssh = format!("{env_id}@ssh:");
        self.draft_keeper.files.forget_matching(|key| {
            key == env_id
                || key.starts_with(&connect)
                || key.starts_with(&ssh)
                || scopes.iter().any(|scope| scope == key)
        });
        if self.bridge.is_some() {
            crate::storage::clear_warm_cache_for_env(env_id);
        }
    }

    pub fn submit_ssh_password_prompt(&mut self) {
        if self.is_connecting() {
            return;
        }
        let Some(prompt) = self.pending_ssh_password_prompt.take() else {
            self.ssh_password_input = TextEdit::new("");
            return;
        };
        let password = self.ssh_password_input.text.clone();
        // Immediately scrub password from UI buffer on submit.
        self.ssh_password_input = TextEdit::new("");
        if password.is_empty() {
            self.connect_error = Some("Enter an SSH password or passphrase, or cancel.".to_owned());
            self.pending_ssh_password_prompt = Some(prompt);
            return;
        }
        self.send_ssh_request(
            prompt.target,
            prompt.auth_mode,
            prompt.credential,
            Some(password),
            prompt.expected_environment_id,
        );
    }

    pub fn cancel_ssh_password_prompt(&mut self) {
        self.pending_ssh_password_prompt = None;
        self.ssh_password_input = TextEdit::new("");
        self.connect_error = None;
    }

    pub fn ssh_add_port_forward(&mut self) {
        let raw = self.ssh_forward_port_input.text.trim().to_owned();
        let Ok(port) = raw.parse::<u16>() else {
            self.connect_error = Some(format!("Enter a valid remote port number (got '{raw}')."));
            return;
        };
        if port == 0 {
            self.connect_error = Some("Remote port must be between 1 and 65535.".to_owned());
            return;
        }
        self.ssh_forward_port_input = TextEdit::new("");
        self.connect_error = None;
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::SshForwardPort { remote_port: port });
        }
    }

    pub fn ssh_stop_port_forward(&mut self, remote_port: u16) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::SshStopPortForward { remote_port });
        }
    }

    pub fn attach_discovered_local_server(&mut self, idx: usize) {
        if self.is_connecting() {
            return;
        }
        let Some(srv) = self.discovered_local_servers.get(idx).cloned() else {
            return;
        };
        self.suppress_auto_connect = false;
        // Never downgrade an HTTPS-paired or remote-origin token onto a discovered local endpoint.
        if let Some(bearer_token) = self.reusable_loopback_token(&srv.environment_id) {
            self.connect_saved_environment(SavedEnvironment {
                id: srv.environment_id,
                label: srv.label,
                base_url: srv.origin,
                bearer_token,
                managed_local: false,
                paired_over_https: false,
            });
            return;
        }
        self.server_url = TextEdit::new(srv.origin.clone());
        self.clear_credential();
        self.send_connect_request(
            format!("Attaching to {}…", srv.origin),
            ConnectRequest::LocalServer(srv),
        );
    }

    pub fn prefill_discovered_local_server(&mut self, idx: usize) {
        let Some(srv) = self.discovered_local_servers.get(idx).cloned() else {
            return;
        };
        self.server_url = TextEdit::new(srv.origin);
        self.clear_credential();
        self.auth_mode = AuthMode::PairingCode;
        self.credential.focused = true;
    }

    pub fn cloud_account(&self) -> Option<&PersistedCloudAccount> {
        self.persisted
            .cloud_account
            .as_ref()
            .filter(|a| a.is_signed_in())
    }

    pub fn dpop_verification_code(&self) -> Option<String> {
        self.dpop_key.as_ref().map(|k| k.verification_code())
    }

    pub(super) fn ensure_dpop_keypair(&mut self) -> Option<Arc<DpopKeyPair>> {
        if let Some(key) = self.dpop_key.as_ref() {
            return Some(Arc::clone(key));
        }
        match ensure_dpop_key(&mut self.persisted, self.bridge.is_some()) {
            Ok(key) => {
                self.dpop_key = Some(Arc::clone(&key));
                Some(key)
            }
            Err(err) => {
                self.report_connect_problem(err);
                None
            }
        }
    }

    pub fn cloud_start_email_sign_in(&mut self) {
        if self.cloud_busy {
            return;
        }
        let email = self.cloud_email.text.trim().to_owned();
        if email.is_empty() {
            self.connect_error = Some("Enter your T3 Connect email address.".to_owned());
            return;
        }
        self.connect_error = None;
        self.notice_banner = None;
        self.cloud_busy = true;
        if let Some(bridge) = self.host_bridge() {
            bridge.send(ClientCommand::CloudStartEmailSignIn {
                email,
                use_password: self.cloud_use_password,
            });
        }
    }

    pub fn cloud_submit_first_factor(&mut self) {
        if self.cloud_busy {
            return;
        }
        let step = self.cloud_auth_step.clone();
        match step {
            ClerkAuthStep::AwaitingEmailCode {
                sign_in_id,
                client_token,
                email,
                ..
            } => {
                let code = self.cloud_code_input.text.trim().to_owned();
                self.cloud_code_input = TextEdit::new("");
                if code.is_empty() {
                    self.connect_error = Some("Enter the 6-digit code from your email.".to_owned());
                    return;
                }
                self.connect_error = None;
                self.cloud_busy = true;
                if let Some(bridge) = self.host_bridge() {
                    bridge.send(ClientCommand::CloudAttemptFirstFactor {
                        sign_in_id,
                        client_token,
                        email,
                        strategy: "email_code".to_owned(),
                        secret: code,
                    });
                }
            }
            ClerkAuthStep::AwaitingPassword {
                sign_in_id,
                client_token,
                email,
            } => {
                let password = self.cloud_password_input.text.clone();
                // Immediately scrub password from UI buffer on submit.
                self.cloud_password_input = TextEdit::new("");
                if password.is_empty() {
                    self.connect_error = Some("Enter your T3 Connect password.".to_owned());
                    return;
                }
                self.connect_error = None;
                self.cloud_busy = true;
                if let Some(bridge) = self.host_bridge() {
                    bridge.send(ClientCommand::CloudAttemptFirstFactor {
                        sign_in_id,
                        client_token,
                        email,
                        strategy: "password".to_owned(),
                        secret: password,
                    });
                }
            }
            _ => {}
        }
    }

    pub fn cloud_submit_second_factor(&mut self) {
        if self.cloud_busy {
            return;
        }
        if let ClerkAuthStep::AwaitingSecondFactor {
            sign_in_id,
            client_token,
            email,
            strategy,
        } = self.cloud_auth_step.clone()
        {
            let code = self.cloud_code_input.text.trim().to_owned();
            self.cloud_code_input = TextEdit::new("");
            if code.is_empty() {
                self.connect_error = Some("Enter your 2FA verification code.".to_owned());
                return;
            }
            self.connect_error = None;
            self.cloud_busy = true;
            if let Some(bridge) = self.host_bridge() {
                bridge.send(ClientCommand::CloudAttemptSecondFactor {
                    sign_in_id,
                    client_token,
                    email,
                    strategy,
                    code,
                });
            }
        }
    }

    pub fn cloud_resend_email_code(&mut self) {
        if self.cloud_busy {
            return;
        }
        if let ClerkAuthStep::AwaitingEmailCode {
            sign_in_id,
            client_token,
            email,
            email_address_id,
        } = self.cloud_auth_step.clone()
        {
            self.connect_error = None;
            self.cloud_busy = true;
            if let Some(bridge) = self.host_bridge() {
                bridge.send(ClientCommand::CloudResendEmailCode {
                    sign_in_id,
                    client_token,
                    email,
                    email_address_id,
                });
            }
        }
    }

    pub fn cloud_cancel_auth(&mut self) {
        self.cloud_auth_step = ClerkAuthStep::Idle;
        self.cloud_busy = false;
        self.cloud_code_input = TextEdit::new("");
        self.cloud_password_input = TextEdit::new("");
        if let Some(bridge) = self.host_bridge() {
            bridge.send(ClientCommand::CloudCancelAuth);
        }
    }

    pub fn cloud_sign_out(&mut self) {
        let Some(acct) = self.cloud_account().cloned() else {
            return;
        };
        self.clear_cloud_auth_state();
        if let Some(bridge) = self.host_bridge() {
            bridge.send(ClientCommand::CloudSignOut { account: acct });
        }
        // Broadcast cloud session teardown to focused, additive, and all pooled workers so no
        // active DPoP session or retry/probe survives sign-out.
        if self.system_bridge.is_some()
            && let Some(bridge) = self.bridge.as_ref()
        {
            bridge.send(ClientCommand::DropCloudSessions);
        }
        if let Some(bridge) = self.pending_additive_bridge.as_ref() {
            bridge.send(ClientCommand::DropCloudSessions);
        }
        for other in self.other_servers.list() {
            if let Some(bridge) = other.bridge.as_ref() {
                bridge.send(ClientCommand::DropCloudSessions);
            }
        }
    }

    pub fn cloud_refresh_environments(&mut self) {
        let Some(account) = self.cloud_account().cloned() else {
            return;
        };
        let Some(dpop_key) = self.ensure_dpop_keypair() else {
            return;
        };
        let has_bridge = self.host_bridge().is_some();
        self.start_refresh_spin(RefreshTarget::CloudEnvironments, has_bridge);
        if has_bridge {
            self.cloud_busy = true;
            if let Some(bridge) = self.host_bridge() {
                bridge.send(ClientCommand::CloudRefreshEnvironments { account, dpop_key });
            }
        }
    }

    pub fn fetch_host_cloud_link_state(&mut self) {
        self.send_live(ClientCommand::FetchHostCloudLinkState);
    }

    pub fn link_current_host_to_t3_connect(&mut self) {
        let Some(account) = self.cloud_account().cloned() else {
            self.error_banner = Some("Sign in to T3 Connect first.".to_owned());
            return;
        };
        if !self.connection.is_live() {
            self.error_banner =
                Some("Connect to a host first to enable T3 Connect on it.".to_owned());
            return;
        }
        let Some(dpop_key) = self.ensure_dpop_keypair() else {
            return;
        };
        self.error_banner = None;
        self.notice_banner = None;
        self.host_cloud_link_busy = true;
        let publish_activity = self.persisted.t3_connect_publish_activity;
        self.send_live(ClientCommand::LinkCurrentHostToT3Connect {
            account,
            dpop_key,
            publish_activity,
        });
    }

    /// Immediately retries an offline or reconnecting host connection (cancelling backoff).
    pub fn reconnect_now(&mut self) {
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::WakeProbe);
        }
        self.wake_other_servers();
        if self.cloud_account().is_some()
            && (self.cloud_environments_error.is_some() || self.cloud_environments.is_empty())
        {
            self.cloud_refresh_environments();
        }
    }

    /// True when the active server connection is offline or reconnecting, including immediately
    /// when the host OS reports the device went offline while connected to a remote server.
    pub fn is_connection_offline_or_reconnecting(&self) -> bool {
        if self.connection.is_offline_or_reconnecting() {
            return true;
        }
        if self.last_network_online == Some(false) {
            return match &self.connection {
                ConnectionState::Connected { base_url, .. } => {
                    self.connected_via_t3_connect
                        || self.active_ssh_tunnel.is_some()
                        || !is_loopback_origin(base_url)
                }
                _ => false,
            };
        }
        false
    }

    /// True when the active connection is offline (cold-start `Offline` or the OS reports the
    /// device is offline on a remote server), as opposed to a brief WebSocket reconnect while
    /// online where the worker can still deliver or recover messages.
    pub fn is_connection_offline(&self) -> bool {
        matches!(self.connection, ConnectionState::Offline { .. })
            || (self.last_network_online == Some(false)
                && self.is_connection_offline_or_reconnecting())
    }

    /// Electron-matching title, diagnosis description, and retry wording for the offline banner.
    pub fn offline_banner_copy(&self) -> Option<OfflineBannerCopy> {
        if !self.is_connection_offline_or_reconnecting() {
            return None;
        }
        let host_name = match &self.connection {
            ConnectionState::Offline { label, .. } if !label.trim().is_empty() => {
                label.trim().to_owned()
            }
            _ if !self.environment.label.trim().is_empty() => {
                self.environment.label.trim().to_owned()
            }
            ConnectionState::Connected { base_url, .. } => {
                crate::ui::theme::compact_host(base_url).to_owned()
            }
            _ => "Server".to_owned(),
        };
        if self.last_network_online == Some(false) {
            return Some(OfflineBannerCopy {
                title: format!("{host_name} is offline"),
                description: Some("This device is offline".to_owned()),
                reconnecting: false,
            });
        }
        match &self.connection {
            ConnectionState::Offline { detail, .. } => {
                let clean = crate::protocol::collapse_single_line(detail.trim());
                let description =
                    (!clean.is_empty() && !clean.eq_ignore_ascii_case("offline")).then_some(clean);
                Some(OfflineBannerCopy {
                    title: format!("{host_name} is offline"),
                    description,
                    reconnecting: false,
                })
            }
            ConnectionState::Connected { ws_live: false, .. } => Some(OfflineBannerCopy {
                title: format!("{host_name} is reconnecting"),
                description: None,
                reconnecting: true,
            }),
            _ => None,
        }
    }

    /// Disconnects the currently offline/reconnecting server. When it is a remote catalog
    /// environment, disables just that server (falling back to another live server if any),
    /// matching Electron's `Disconnect server` action; otherwise disconnects the focused session.
    pub fn disconnect_active_offline_server(&mut self) {
        let env_id = self.environment.environment_id.trim().to_owned();
        let is_remote_catalog = !env_id.is_empty()
            && self
                .persisted
                .environment_catalog
                .iter()
                .any(|e| e.environment_id == env_id && !e.is_local);
        if is_remote_catalog {
            self.set_catalog_environment_enabled(&env_id, false);
        } else {
            self.disconnect_from_server();
        }
    }

    /// Whether the composer card stays mounted and editable for drafting (normal operate access,
    /// or while offline before a read-only denial so users can keep drafting while disconnected).
    pub fn can_draft_composer(&self) -> bool {
        if self.can("orchestration:operate") {
            return true;
        }
        matches!(self.connection, ConnectionState::Offline { .. })
            && !(self.auth_session.authenticated
                && !self.auth_session.grants_scope("orchestration:operate"))
    }

    /// Whether the main chat composer is mounted and displays the docked offline banner itself
    /// (suppressing the duplicate floating toast on Chat).
    pub fn shows_composer_offline_banner(&self) -> bool {
        self.is_connection_offline_or_reconnecting()
            && !self.is_right_panel_maximized()
            && matches!(
                self.active_tab,
                WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files
            )
            && !self.needs_connection()
            && !(self.threads.is_empty()
                && self.active_thread().is_none()
                && !self.has_active_project())
            && !self
                .active_thread()
                .is_some_and(crate::protocol::ThreadShell::handoff_closes_composer)
            && self.can_draft_composer()
    }

    pub fn connect_t3_connect_environment(&mut self, environment_id: String, label: String) {
        if self.is_connecting() || self.cloud_busy {
            return;
        }
        let same_server = self.environment.environment_id == environment_id;
        self.request_leave(LeaveServer::Cloud { environment_id, label }, same_server);
    }

    fn connect_cloud_now(&mut self, environment_id: String, label: String) {
        let Some(account) = self.cloud_account().cloned() else {
            self.connect_error = Some("Sign in to T3 Connect first.".to_owned());
            return;
        };
        let Some(dpop_key) = self.ensure_dpop_keypair() else {
            return;
        };
        let cached_session = self
            .persisted
            .cached_connect_sessions
            .get(&environment_id)
            .cloned();
        self.begin_connecting(format!("T3 Connect · {label}"));
        self.pending_connect_approval = None;
        self.cloud_busy = true;
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::ConnectT3ConnectEnvironment {
                account: Box::new(account),
                dpop_key,
                environment_id,
                label,
                cached_session: cached_session.map(Box::new),
            });
        }
    }

    pub fn retry_pending_connect_approval(&mut self) {
        if let Some(prompt) = self.pending_connect_approval.clone() {
            self.connect_t3_connect_environment(prompt.environment_id, prompt.label);
        }
    }

    pub fn connect_to_server(&mut self) {
        if self.is_connecting() {
            return;
        }
        // Support pasting a full `t3 pair` URL (`https://env.t3.codes/pair#token=...`) or `t3code://pair?...` link.
        if let Some((origin, code)) = parse_pairing_url(&self.server_url.text) {
            self.server_url = TextEdit::new(origin);
            self.fill_in_credential(code);
            self.auth_mode = AuthMode::PairingCode;
        }
        let raw_url = match crate::client::normalize_base_url(&self.server_url.text) {
            Ok(url) => url,
            Err(err) => {
                self.connect_error = Some(err);
                return;
            }
        };
        self.server_url_edited();
        if self.credential_origin.is_none() && !self.credential.text.is_empty() {
            self.credential_origin = self.typed_origin();
        }
        let saved = self
            .persisted
            .saved_environments
            .iter()
            .find(|e| e.base_url.trim_end_matches('/') == raw_url);
        // With nothing typed, a server that is already known gets its own saved token. It goes
        // straight into the request: a saved token never shows in the field, where it would be
        // sent to whichever URL is typed next.
        let (credential, auth_mode) = match saved {
            Some(env)
                if self.credential.text.trim().is_empty() && !env.bearer_token.is_empty() =>
            {
                (env.bearer_token.clone(), AuthMode::BearerToken)
            }
            _ => (self.credential.text.clone(), self.auth_mode),
        };
        let cfg = ConnectConfig {
            base_url: self.server_url.text.clone(),
            credential,
            auth_mode,
            expected_environment_id: saved.map(|e| e.id.clone()),
            require_https: saved.is_some_and(|e| e.paired_over_https),
        };
        self.send_connect_request(cfg.base_url.trim().to_owned(), ConnectRequest::Direct(cfg));
    }

    /// Connects to the local server r3 just started. Its token goes straight into the request and
    /// never in the form, where it would be sent to whichever URL is typed next.
    pub(super) fn connect_managed_local_server(
        &mut self,
        environment_id: String,
        base_url: String,
        bearer_token: String,
    ) {
        self.server_url = TextEdit::new(base_url.clone());
        self.clear_credential();
        self.auth_mode = AuthMode::BearerToken;
        let request = ConnectRequest::Direct(ConnectConfig {
            base_url: base_url.clone(),
            credential: bearer_token,
            auth_mode: AuthMode::BearerToken,
            expected_environment_id: Some(environment_id),
            require_https: false,
        });
        if self.is_starting_local_server() {
            // Leaving the last server for this one was settled before it was started.
            self.leave_server(LeaveServer::Connect(base_url, request));
        } else {
            self.send_connect_request(base_url, request);
        }
    }

    /// Repeats the connection that was refused, now accepting the server that answered it and
    /// no other.
    pub fn trust_mismatched_environment(&mut self) {
        if self.is_connecting() {
            return;
        }
        let Some(IdentityMismatchPrompt { actual_id, request: Some(request), .. }) =
            self.pending_identity_mismatch.take()
        else {
            return;
        };
        let request = request.expecting(actual_id);
        self.send_connect_request(request.destination(), request);
    }

    pub fn connect_saved_environment(&mut self, env: SavedEnvironment) {
        if self.is_connecting() {
            return;
        }
        self.server_url = TextEdit::new(env.base_url.clone());
        self.clear_credential();
        self.auth_mode = AuthMode::BearerToken;
        let cfg = ConnectConfig {
            base_url: env.base_url,
            credential: env.bearer_token,
            auth_mode: AuthMode::BearerToken,
            expected_environment_id: Some(env.id),
            require_https: env.paired_over_https,
        };
        self.send_connect_request(cfg.base_url.trim().to_owned(), ConnectRequest::Direct(cfg));
    }

    pub fn remove_saved_environment(&mut self, id: &str) {
        let scopes = self.scopes_of_server(id);
        self.persisted.saved_environments.retain(|e| e.id != id);
        self.persisted
            .saved_ssh_targets
            .retain(|s| s.environment_id.as_deref() != Some(id));
        self.persisted.environment_catalog.retain(|e| e.environment_id != id);
        self.forget_server_data(id, &scopes);
        self.save_persisted();
    }

    pub fn start_local_server(&mut self) {
        if self.is_connecting() {
            return;
        }
        if self.connect_additive_mode && self.connection.is_live() {
            self.persisted.local_environment_enabled = true;
            self.save_persisted();
            if let Some(hb) = self.host_bridge() {
                hb.send(ClientCommand::StartManagedLocalServer);
            }
            self.set_notice_banner("Starting local environment…");
            return;
        }
        let same_server = matches!(&self.connection, ConnectionState::Connected { base_url, .. }
            if self.local_server_url.as_ref() == Some(base_url));
        self.request_leave(LeaveServer::StartLocal, same_server);
    }

    pub fn stop_local_server(&mut self) {
        if let Some(hb) = self.host_bridge() {
            hb.send(ClientCommand::StopManagedLocalServer);
        }
        if self.system_bridge.is_some()
            && let Some(bridge) = self.bridge.as_ref()
        {
            bridge.send(ClientCommand::StopLocalServer);
        }
        self.local_server_running = false;
        self.local_server_url = None;
    }

    pub fn disconnect_from_server(&mut self) {
        self.request_leave(LeaveServer::Disconnect, false);
    }

    pub(super) fn forget_server_drafts(&mut self) {
        self.put_drafts_away();
        // Shell refreshes preserve local draft threads, but only on their own server.
        self.draft_threads.clear();
        self.draft_thread_worktree.clear();
        self.draft_thread_base_ref.clear();
        self.draft_thread_pr_links.clear();
        self.in_flight_launches.clear();
        self.pending_worktree_base.clear();
        self.pending_title_regenerations.clear();
        self.project_default_branches.clear();
        self.forked_worktree_pending.clear();
        self.popout_composers.clear();
        self.composer_stashes.clear();
        self.composer_stash_menu_open = false;
        self.prompt_history_cursor = None;
        self.prompt_history_saved_draft.clear();
        self.citation_comment_input = TextEdit::default();
        self.annotating_image = None;
        self.queued_runs.clear();
        self.side_chat_composers.clear();
        self.side_chat_citations.clear();
        self.stop_dictation();
        self.diff_note = None;
        // Uploads, threads and models named in it are the server's.
        self.set_composer(ComposerContent::default());
        self.composer_drafts.clear();
        self.composer_citations.clear();
        self.composer_citation_drafts.clear();
        self.citation_editor = None;
        self.selected_assistant_quote = None;
        self.editing_queued_run = None;
        self.composer_aside = None;
        self.returned_messages.clear();
    }

    fn disconnect_now(&mut self) {
        self.put_drafts_away();
        self.save_pooled_drafts();
        if let Some(bridge) = self.pending_additive_bridge.take() {
            bridge.send(ClientCommand::CancelConnect);
            bridge.retire();
        }
        self.pending_additive_status = None;
        self.pending_additive_request = None;
        self.recent_activity = Default::default();
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::Disconnect);
        }
        self.connection = ConnectionState::Disconnected;
        self.connected_via_t3_connect = false;
        self.last_connected_server_key = None;
        self.last_connected_env_id = None;
        self.environment = EnvironmentDescriptor::disconnected();
        self.other_servers.list_mut().clear();
        self.auth_session = AuthSessionState::default();
        self.host_cloud_link_state = None;
        self.host_cloud_link_busy = false;
        self.providers.clear();
        self.reset_scratch();
        self.projects.clear();
        self.threads.clear();
        self.selected_thread = None;
        self.selected_draft_was_listed = false;
        self.clear_nav_history();
        self.reset_server_session_state(false);
        self.loading_threads.clear();
        self.right_panel_by_thread.clear();
        self.closed_right_panel_tabs.clear();
        self.sync_right_panel_pane();
        self.forget_server_drafts();
        self.terminal_open = false;
        self.terminal_focused = false;
        self.pending_terminal_command = None;
        self.terminal_attached_thread = None;
        self.terminal_cwd = None;
        self.terminal_vt.reset();
        self.terminal_status = "disconnected".to_owned();
        self.terminals = Terminals::default();
        self.script_settings = ScriptSettings::default();
        self.master_feed.clear_all();
        if self.bridge.is_some() {
            clear_warm_cache();
        }
        self.connect_request = None;
        self.connect_error = None;
        self.active_modal = ActiveModal::Connect;
    }

    pub fn refresh_shell(&mut self) {
        if self.send_live(ClientCommand::RefreshShell) {
            self.refresh_vcs();
        }
    }

    pub fn refresh_providers(&mut self) {
        let live = self.connection.is_live() && self.bridge.is_some();
        self.start_refresh_spin(RefreshTarget::Providers, live);
        self.send_live(ClientCommand::RefreshProviders);
        self.ensure_active_workspace_snapshot(true);
    }
}

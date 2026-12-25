#![forbid(unsafe_code)]

use std::time::{Duration, Instant};

use super::{AppState, ConnectionState};
use crate::client::ClientCommand;
use crate::protocol::{
    PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS, ServerProvider, ServerProviderModel, ServerProviderSkill,
    ServerProviderSlashCommand, ServerProviderWorkspaceSnapshot,
};

/// Mirrors `WORKSPACE_SNAPSHOT_RETRY_COOLDOWN_MS` in `packages/client-runtime/src/providerSkills.ts`.
pub(super) const WORKSPACE_SNAPSHOT_RETRY_COOLDOWN: Duration = Duration::from_secs(10);
/// Mirrors `WORKSPACE_SNAPSHOT_MAX_ATTEMPTS` in `packages/client-runtime/src/providerSkills.ts`.
pub(super) const WORKSPACE_SNAPSHOT_MAX_ATTEMPTS: u32 = 3;
/// Mirrors `MAX_FETCHED_WORKSPACE_SNAPSHOTS` in `packages/client-runtime/src/state/environmentServers.ts`.
pub(super) const MAX_FETCHED_WORKSPACE_SNAPSHOTS: usize = 32;

/// Provider-wide fields a workspace snapshot builds on.
/// Matches `snapshotBasis` in `packages/client-runtime/src/state/environmentServers.ts`:
/// when any of these change (e.g. `workspaceRescannedAt` after SessionStart, sign-out/disable,
/// or a model/catalog change), previously fetched snapshots no longer apply and are re-scanned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderSnapshotBasis {
    pub enabled: Option<bool>,
    pub models: Vec<ServerProviderModel>,
    pub catalog_digest: Option<String>,
    pub slash_commands: Vec<ServerProviderSlashCommand>,
    pub skills: Vec<ServerProviderSkill>,
    pub workspace_rescanned_at: Option<String>,
}

impl ProviderSnapshotBasis {
    pub fn from_provider(provider: &ServerProvider) -> Self {
        let has_digest = provider.catalog_digest.is_some();
        Self {
            enabled: provider.enabled,
            models: provider.models.clone(),
            catalog_digest: provider.catalog_digest.clone(),
            slash_commands: if has_digest {
                Vec::new()
            } else {
                provider.slash_commands.clone()
            },
            skills: if has_digest {
                Vec::new()
            } else {
                provider.skills.clone()
            },
            workspace_rescanned_at: provider.workspace_rescanned_at.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FetchedWorkspaceSnapshot {
    pub instance_id: String,
    pub snapshot: ServerProviderWorkspaceSnapshot,
    pub basis: Option<ProviderSnapshotBasis>,
}

pub(super) struct WorkspaceSnapshotReply {
    pub environment_id: String,
    pub instance_id: String,
    pub cwd: String,
    pub fresh: bool,
    pub token: u64,
    pub snapshot: Option<ServerProviderWorkspaceSnapshot>,
    pub failed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceSnapshotRefreshState {
    pub requested_at: Option<Instant>,
    pub retry_not_before: Option<Instant>,
    pub failed_attempts: u32,
    pub had_snapshot: bool,
    pub snapshot_pending: bool,
    pub in_flight: bool,
    pub in_flight_token: u64,
    pub in_flight_basis: Option<ProviderSnapshotBasis>,
}

/// Mirrors `isSkillReloadCommand` in `packages/client-runtime/src/providerSkills.ts`.
pub(super) fn is_skill_reload_command(prompt: &str) -> bool {
    matches!(
        prompt.trim().to_ascii_lowercase().as_str(),
        "/reload-skills" | "/reload-plugins"
    )
}

impl AppState {
    pub(super) fn uses_on_demand_workspace_snapshots(&self) -> bool {
        self.environment
            .capabilities
            .provider_workspace_snapshots_on_demand
            == Some(true)
    }

    pub(super) fn active_composer_provider(&self) -> Option<&ServerProvider> {
        let thr = self.active_thread()?;
        let label = thr.model_selection.provider_label();
        self.providers
            .iter()
            .find(|p| p.instance_id == label)
            .or_else(|| self.providers.iter().find(|p| p.driver == label))
    }

    pub(super) fn active_composer_cwd(&self) -> Option<&str> {
        let thr = self.active_thread()?;
        thr.worktree_path
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                self.project_for(&thr.project_id)
                    .map(|p| p.workspace_root.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
    }

    pub(super) fn reset_workspace_snapshots(&mut self) {
        self.fetched_workspace_snapshots.clear();
        self.workspace_snapshot_refreshes.clear();
    }

    pub(super) fn cancel_in_flight_workspace_snapshots(&mut self) {
        for state in self.workspace_snapshot_refreshes.values_mut() {
            if state.in_flight {
                state.in_flight = false;
                state.in_flight_basis = None;
                state.requested_at = None;
                state.in_flight_token = state.in_flight_token.wrapping_add(1);
            }
        }
    }

    /// Merges client-fetched workspace snapshots back into `self.providers` for servers that
    /// advertise `providerWorkspaceSnapshotsOnDemand`, dropping any snapshot whose provider basis
    /// has changed.
    pub(super) fn apply_fetched_workspace_snapshots(&mut self) {
        if !self.uses_on_demand_workspace_snapshots() {
            return;
        }
        let bases: Vec<(String, ProviderSnapshotBasis)> = self
            .providers
            .iter()
            .map(|p| (p.instance_id.clone(), ProviderSnapshotBasis::from_provider(p)))
            .collect();

        // Prune snapshots invalidated by a newer provider basis so stale entries cannot linger.
        self.fetched_workspace_snapshots.retain(|entry| {
            match bases.iter().find(|(id, _)| id == &entry.instance_id) {
                Some((_, current_basis)) => entry.basis.as_ref() == Some(current_basis),
                None => true,
            }
        });

        for (prov, (_, current_basis)) in self.providers.iter_mut().zip(bases.iter()) {
            let own: Vec<ServerProviderWorkspaceSnapshot> = self
                .fetched_workspace_snapshots
                .iter()
                .filter(|entry| {
                    entry.instance_id == prov.instance_id
                        && entry.basis.as_ref() == Some(current_basis)
                })
                .map(|entry| entry.snapshot.clone())
                .collect();
            prov.workspace_snapshots = own;
        }
    }

    pub fn ensure_active_workspace_snapshot(&mut self, fresh: bool) {
        if !matches!(self.connection, ConnectionState::Connected { ws_live: true, .. })
            || self.bridge.is_none()
        {
            return;
        }
        let Some(prov) = self.active_composer_provider() else {
            return;
        };
        if !prov.is_usable() {
            return;
        }
        let Some(cwd) = self.active_composer_cwd() else {
            return;
        };
        let instance_id = prov.instance_id.clone();
        let cwd = cwd.to_owned();
        self.ensure_workspace_snapshot(&instance_id, &cwd, fresh);
    }

    pub(super) fn ensure_workspace_snapshot(&mut self, instance_id: &str, cwd: &str, fresh: bool) {
        if instance_id.is_empty() || cwd.is_empty() || self.bridge.is_none() {
            return;
        }
        let Some(prov) = self.providers.iter().find(|p| p.instance_id == instance_id) else {
            return;
        };
        if !prov.is_usable() {
            return;
        }
        let now = Instant::now();
        let now_ms = self.adjusted_epoch_ms();
        let basis = ProviderSnapshotBasis::from_provider(prov);
        let snapshot = prov.workspace_snapshot_for_cwd(cwd);
        let has_complete = snapshot.is_some_and(|s| !s.is_pending());
        let pending = snapshot.is_some_and(ServerProviderWorkspaceSnapshot::is_pending);
        let is_current = snapshot.is_some_and(|s| !s.is_pending() && s.is_current(now_ms));
        let has_fallback = snapshot.is_some_and(|s| s.fallback_cwd.is_some());

        let key = (instance_id.to_owned(), cwd.to_owned());
        let entry = self.workspace_snapshot_refreshes.entry(key).or_default();

        if fresh {
            entry.in_flight_token = entry.in_flight_token.wrapping_add(1);
            let token = entry.in_flight_token;
            entry.requested_at = Some(now);
            entry.retry_not_before = None;
            entry.failed_attempts = 0;
            entry.had_snapshot = has_complete;
            entry.snapshot_pending = pending;
            entry.in_flight = true;
            entry.in_flight_basis = Some(basis);
            if let Some(bridge) = self.bridge.as_ref() {
                bridge.send(ClientCommand::RefreshProviderWorkspaceSnapshot {
                    instance_id: instance_id.to_owned(),
                    cwd: cwd.to_owned(),
                    fresh: true,
                    token,
                });
            }
            return;
        }

        if entry.in_flight {
            entry.had_snapshot = has_complete;
            entry.snapshot_pending = pending;
            return;
        }

        let ttl = Duration::from_millis(PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS as u64);
        let lost = entry.had_snapshot && !has_complete;
        let requested_at = if lost { None } else { entry.requested_at };
        let retry_not_before = if lost
            || entry
                .retry_not_before
                .is_some_and(|deadline| now >= deadline)
        {
            None
        } else {
            entry.retry_not_before
        };
        let failed_attempts = if lost
            || requested_at.is_some_and(|req| now.saturating_duration_since(req) >= ttl)
        {
            0
        } else {
            entry.failed_attempts
        };
        entry.requested_at = requested_at;
        entry.retry_not_before = retry_not_before;
        entry.failed_attempts = failed_attempts;
        entry.had_snapshot = has_complete;
        entry.snapshot_pending = pending;

        let fallback = has_fallback && failed_attempts < WORKSPACE_SNAPSHOT_MAX_ATTEMPTS;
        let interval = if fallback {
            WORKSPACE_SNAPSHOT_RETRY_COOLDOWN
        } else {
            ttl
        };
        let interval_elapsed =
            requested_at.is_none_or(|req| now.saturating_duration_since(req) >= interval);
        let needs_refresh =
            interval_elapsed && (fallback || !is_current) && retry_not_before.is_none();

        if !needs_refresh {
            return;
        }

        entry.in_flight_token = entry.in_flight_token.wrapping_add(1);
        let token = entry.in_flight_token;
        entry.requested_at = Some(now);
        entry.in_flight = true;
        entry.in_flight_basis = Some(basis);
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::RefreshProviderWorkspaceSnapshot {
                instance_id: instance_id.to_owned(),
                cwd: cwd.to_owned(),
                fresh: false,
                token,
            });
        }
    }

    pub(super) fn handle_workspace_snapshot_refreshed(&mut self, reply: WorkspaceSnapshotReply) {
        let WorkspaceSnapshotReply {
            environment_id,
            instance_id,
            cwd,
            fresh,
            token,
            snapshot,
            failed,
        } = reply;
        if !environment_id.is_empty() && environment_id != self.environment.environment_id {
            return;
        }
        let key = (instance_id.clone(), cwd.clone());
        let started_basis = match self.workspace_snapshot_refreshes.get_mut(&key) {
            Some(entry) if entry.in_flight_token == token => {
                entry.in_flight = false;
                entry.in_flight_basis.take()
            }
            _ => return,
        };

        if !failed {
            if fresh {
                self.fetched_workspace_snapshots
                    .retain(|entry| entry.snapshot.cwd != cwd);
            } else {
                self.fetched_workspace_snapshots
                    .retain(|entry| !(entry.instance_id == instance_id && entry.snapshot.cwd == cwd));
            }
            if let Some(snap) = snapshot.clone() {
                self.fetched_workspace_snapshots.push(FetchedWorkspaceSnapshot {
                    instance_id: instance_id.clone(),
                    snapshot: snap,
                    basis: started_basis.clone(),
                });
                if self.fetched_workspace_snapshots.len() > MAX_FETCHED_WORKSPACE_SNAPSHOTS {
                    let excess =
                        self.fetched_workspace_snapshots.len() - MAX_FETCHED_WORKSPACE_SNAPSHOTS;
                    self.fetched_workspace_snapshots.drain(..excess);
                }
            }
            if self.uses_on_demand_workspace_snapshots() {
                self.apply_fetched_workspace_snapshots();
            } else {
                if fresh {
                    for prov in &mut self.providers {
                        if prov.instance_id != instance_id {
                            prov.workspace_snapshots.retain(|s| s.cwd != cwd);
                        }
                    }
                }
                if let Some(prov) = self
                    .providers
                    .iter_mut()
                    .find(|p| p.instance_id == instance_id)
                {
                    let basis_matches = started_basis
                        .as_ref()
                        .is_none_or(|b| *b == ProviderSnapshotBasis::from_provider(prov));
                    if basis_matches {
                        prov.workspace_snapshots.retain(|s| s.cwd != cwd);
                        if let Some(snap) = snapshot.clone() {
                            prov.workspace_snapshots.push(snap);
                            if prov.workspace_snapshots.len() > MAX_FETCHED_WORKSPACE_SNAPSHOTS {
                                let excess = prov.workspace_snapshots.len()
                                    - MAX_FETCHED_WORKSPACE_SNAPSHOTS;
                                prov.workspace_snapshots.drain(..excess);
                            }
                        }
                    }
                }
            }
        }

        let now = Instant::now();
        let reply_complete = !failed && snapshot.as_ref().is_some_and(|s| !s.is_pending());
        let reply_pending = !failed
            && snapshot
                .as_ref()
                .is_some_and(ServerProviderWorkspaceSnapshot::is_pending);
        let held_snap = self
            .providers
            .iter()
            .find(|p| p.instance_id == instance_id)
            .and_then(|p| p.workspace_snapshot_for_cwd(&cwd));
        let held_complete = held_snap.is_some_and(|s| !s.is_pending());
        let held_pending = held_snap.is_some_and(ServerProviderWorkspaceSnapshot::is_pending);

        let mut schedule_retry_wake = false;
        let mut retry_immediately = false;

        if let Some(entry) = self.workspace_snapshot_refreshes.get_mut(&key) {
            if !reply_complete {
                entry.had_snapshot = held_complete;
                entry.snapshot_pending = held_pending || reply_pending;
                entry.failed_attempts = entry.failed_attempts.saturating_add(1);
                if entry.failed_attempts < WORKSPACE_SNAPSHOT_MAX_ATTEMPTS {
                    entry.requested_at = None;
                    entry.retry_not_before = Some(now + WORKSPACE_SNAPSHOT_RETRY_COOLDOWN);
                    if entry.snapshot_pending {
                        schedule_retry_wake = true;
                    }
                } else {
                    entry.retry_not_before = None;
                    entry.snapshot_pending = false;
                }
            } else if !held_complete {
                // Provider basis changed while the scan was in flight (e.g. SessionStart rescan).
                entry.had_snapshot = false;
                entry.snapshot_pending = false;
                entry.failed_attempts = entry.failed_attempts.saturating_add(1);
                if entry.failed_attempts < WORKSPACE_SNAPSHOT_MAX_ATTEMPTS {
                    entry.requested_at = None;
                    entry.retry_not_before = None;
                    retry_immediately = true;
                }
            } else {
                entry.had_snapshot = true;
                entry.snapshot_pending = false;
                entry.retry_not_before = None;
                entry.failed_attempts = 0;
            }
        }

        if self.workspace_snapshot_refreshes.len() > 64 {
            let live_keys: std::collections::HashSet<(String, String)> = self
                .fetched_workspace_snapshots
                .iter()
                .map(|e| (e.instance_id.clone(), e.snapshot.cwd.clone()))
                .chain(self.providers.iter().flat_map(|p| {
                    p.workspace_snapshots
                        .iter()
                        .map(|s| (p.instance_id.clone(), s.cwd.clone()))
                }))
                .collect();
            self.workspace_snapshot_refreshes.retain(|k, v| {
                k == &key || v.in_flight || live_keys.contains(k)
            });
        }

        if schedule_retry_wake {
            self.schedule_banner_wake(WORKSPACE_SNAPSHOT_RETRY_COOLDOWN + Duration::from_millis(50));
        } else if retry_immediately {
            self.ensure_active_workspace_snapshot(false);
        }
    }

    pub fn poll_workspace_snapshot_refreshes(&mut self) -> bool {
        if !matches!(self.connection, ConnectionState::Connected { ws_live: true, .. })
            || self.bridge.is_none()
        {
            return false;
        }
        let Some((instance_id, cwd)) = self
            .active_composer_provider()
            .filter(|p| p.is_usable())
            .and_then(|p| {
                self.active_composer_cwd()
                    .map(|c| (p.instance_id.clone(), c.to_owned()))
            })
        else {
            return false;
        };
        let due = self
            .workspace_snapshot_refreshes
            .get(&(instance_id.clone(), cwd.clone()))
            .is_some_and(|entry| {
                !entry.in_flight
                    && entry.snapshot_pending
                    && entry
                        .retry_not_before
                        .is_some_and(|deadline| Instant::now() >= deadline)
            });
        if due {
            self.ensure_workspace_snapshot(&instance_id, &cwd, false);
            return true;
        }
        false
    }

    /// True while the active composer's `(provider, cwd)` is scanning workspace skills/commands
    /// and does not yet have a complete snapshot.
    pub fn is_active_workspace_skills_scanning(&self) -> bool {
        let Some(prov) = self.active_composer_provider() else {
            return false;
        };
        let Some(cwd) = self.active_composer_cwd() else {
            return false;
        };
        if prov
            .workspace_snapshot_for_cwd(cwd)
            .is_some_and(|s| !s.is_pending())
        {
            return false;
        }
        self.workspace_snapshot_refreshes
            .get(&(prov.instance_id.clone(), cwd.to_owned()))
            .is_some_and(|entry| {
                (entry.in_flight || entry.snapshot_pending)
                    && entry.failed_attempts < WORKSPACE_SNAPSHOT_MAX_ATTEMPTS
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClientEvent;
    use crate::protocol::{
        EnvironmentCapabilities, EnvironmentDescriptor, ModelSelection, ProjectShell,
        ServerConfigSnapshot, ThreadShell, now_iso8601_utc,
    };
    use rune::{Env, Runtime, TextEdit};

    fn antigravity_provider(workspace_rescanned_at: Option<&str>) -> ServerProvider {
        ServerProvider {
            instance_id: "antigravity-default".to_owned(),
            driver: "antigravity".to_owned(),
            display_name: Some("Antigravity".to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            auth: None,
            models: Vec::new(),
            slash_commands: Vec::new(),
            skills: Vec::new(),
            workspace_snapshots: Vec::new(),
            workspace_rescanned_at: workspace_rescanned_at.map(str::to_owned),
            catalog_digest: None,
            usage_limits: None,
            ..Default::default()
        }
    }

    fn skill(name: &str, display_name: Option<&str>, enabled: bool, user_invocable: Option<bool>) -> ServerProviderSkill {
        ServerProviderSkill {
            name: name.to_owned(),
            description: Some(format!("Description for {name}")),
            path: format!("/Users/dev/.agents/skills/{name}/SKILL.md"),
            scope: Some("user".to_owned()),
            enabled,
            display_name: display_name.map(str::to_owned),
            short_description: None,
            user_invocation_only: None,
            user_invocable,
        }
    }

    fn setup_antigravity_state() -> AppState {
        let mut s = AppState::new(false);
        s.environment = EnvironmentDescriptor {
            environment_id: "env-local".to_owned(),
            label: "Local".to_owned(),
            capabilities: EnvironmentCapabilities {
                provider_workspace_snapshots_on_demand: Some(true),
                ..EnvironmentCapabilities::default()
            },
            ..EnvironmentDescriptor::default()
        };
        s.connection = ConnectionState::Connected {
            base_url: "http://127.0.0.1:3773".to_owned(),
            ws_live: true,
        };
        s.projects = vec![ProjectShell {
            id: "proj-r3".to_owned(),
            title: "r3".to_owned(),
            workspace_root: "/work/r3".to_owned(),
            ..ProjectShell::default()
        }]
        .into();
        s.threads = vec![ThreadShell {
            id: "thr-1".to_owned(),
            project_id: "proj-r3".to_owned(),
            title: "Skills".to_owned(),
            model_selection: Box::new(ModelSelection::new("antigravity-default", "gemini-4-neon")),
            worktree_path: Some(Box::<str>::from("")),
            ..ThreadShell::default()
        }]
        .into();
        s.selected_thread = Some("thr-1".to_owned());
        s.providers = vec![antigravity_provider(None)].into();
        s
    }

    #[test]
    fn on_demand_workspace_snapshot_populates_antigravity_skills_and_survives_config_updates() {
        let mut s = setup_antigravity_state();
        // Empty worktree_path must fall back to project workspace_root.
        assert_eq!(s.active_composer_cwd(), Some("/work/r3"));

        let basis = ProviderSnapshotBasis::from_provider(&s.providers[0]);
        s.workspace_snapshot_refreshes.insert(
            ("antigravity-default".to_owned(), "/work/r3".to_owned()),
            WorkspaceSnapshotRefreshState {
                requested_at: Some(Instant::now()),
                in_flight: true,
                in_flight_token: 1,
                in_flight_basis: Some(basis),
                ..WorkspaceSnapshotRefreshState::default()
            },
        );
        assert!(s.is_active_workspace_skills_scanning());

        let snap = ServerProviderWorkspaceSnapshot {
            cwd: "/work/r3".to_owned(),
            fallback_cwd: None,
            checked_at: now_iso8601_utc(),
            slash_commands: vec![ServerProviderSlashCommand {
                name: "compact".to_owned(),
                description: Some("Compact context".to_owned()),
                input: None,
            }],
            slash_commands_pending: None,
            skills: vec![
                skill("code-review", Some("Code Review"), true, Some(true)),
                skill("release-notes", Some("Release Notes"), true, None),
                skill("disabled-skill", None, false, Some(true)),
                skill("agent-only", None, true, Some(false)),
            ],
            models: None,
            models_pending: None,
        };
        s.apply_event(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
            environment_id: "env-local".to_owned(),
            instance_id: "antigravity-default".to_owned(),
            cwd: "/work/r3".to_owned(),
            fresh: false,
            token: 1,
            snapshot: Some(Box::new(snap)),
            failed: false,
        });
        assert!(!s.is_active_workspace_skills_scanning());

        // Typing `$` shows the user-invocable enabled workspace skills.
        s.composer = TextEdit::new("$");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        let (_, items) = s.composer_menu_items().expect("skill trigger");
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["$code-review", "$release-notes"]);

        // Filtering by display_name works too.
        s.composer = TextEdit::new("$Release");
        s.composer.anchor = 8;
        s.composer.focus = 8;
        let (_, filtered) = s.composer_menu_items().expect("filtered skill trigger");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].label, "$release-notes");

        // A subsequent ServerConfigLoaded with empty workspaceSnapshots (same basis) preserves fetched skills.
        let mut updated_prov = antigravity_provider(None);
        updated_prov.status = Some("warning".to_owned());
        s.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            providers: vec![updated_prov],
            ..ServerConfigSnapshot::default()
        })));
        s.composer = TextEdit::new("$");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        let (_, after_delta) = s.composer_menu_items().expect("skills preserved after delta");
        assert_eq!(after_delta.len(), 2);

        // A ServerConfigLoaded whose workspaceRescannedAt changed invalidates the old snapshot.
        s.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
            providers: vec![antigravity_provider(Some("2026-12-22T18:00:00Z"))],
            ..ServerConfigSnapshot::default()
        })));
        let (_, after_rescan) = s.composer_menu_items().expect("skill trigger after rescan");
        assert!(after_rescan.is_empty());
    }

    #[test]
    fn workspace_snapshot_supersedes_machine_skills_for_cwd() {
        let mut s = setup_antigravity_state();
        s.providers[0].skills = vec![skill("machine-only", None, true, Some(true))];
        s.providers[0].workspace_snapshots = vec![ServerProviderWorkspaceSnapshot {
            cwd: "/work/r3".to_owned(),
            checked_at: now_iso8601_utc(),
            skills: vec![skill("workspace-skill", None, true, Some(true))],
            ..ServerProviderWorkspaceSnapshot::default()
        }];

        s.composer = TextEdit::new("$");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        let (_, items) = s.composer_menu_items().expect("skill menu");
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, vec!["$workspace-skill"]);
    }

    #[test]
    fn scanning_state_renders_and_clears_on_failure_and_ignores_stale_tokens() {
        let mut s = setup_antigravity_state();
        let basis = ProviderSnapshotBasis::from_provider(&s.providers[0]);
        s.workspace_snapshot_refreshes.insert(
            ("antigravity-default".to_owned(), "/work/r3".to_owned()),
            WorkspaceSnapshotRefreshState {
                requested_at: Some(Instant::now()),
                in_flight: true,
                in_flight_token: 2,
                in_flight_basis: Some(basis),
                ..WorkspaceSnapshotRefreshState::default()
            },
        );
        s.composer = TextEdit::new("$");
        s.composer.anchor = 1;
        s.composer.focus = 1;
        s.composer.focused = true;

        let mut rt = Runtime::new(s, crate::ui::view, (1280.0, 800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("composer-command-menu").is_some());
        assert!(rt.state.is_active_workspace_skills_scanning());

        // Stale token (1 != 2) and wrong environment are ignored.
        rt.update(|s, _| {
            s.apply_event(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id: "env-local".to_owned(),
                instance_id: "antigravity-default".to_owned(),
                cwd: "/work/r3".to_owned(),
                fresh: false,
                token: 1,
                snapshot: None,
                failed: true,
            });
            s.apply_event(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id: "env-other".to_owned(),
                instance_id: "antigravity-default".to_owned(),
                cwd: "/work/r3".to_owned(),
                fresh: false,
                token: 2,
                snapshot: None,
                failed: true,
            });
        });
        assert!(rt.state.is_active_workspace_skills_scanning());

        // Matching failure clears scanning immediately and arms retry cooldown.
        rt.update(|s, _| {
            s.apply_event(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id: "env-local".to_owned(),
                instance_id: "antigravity-default".to_owned(),
                cwd: "/work/r3".to_owned(),
                fresh: false,
                token: 2,
                snapshot: None,
                failed: true,
            });
        });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.is_active_workspace_skills_scanning());
        let entry = &rt.state.workspace_snapshot_refreshes
            [&("antigravity-default".to_owned(), "/work/r3".to_owned())];
        assert_eq!(entry.failed_attempts, 1);
        assert!(entry.retry_not_before.is_some());
    }

    #[test]
    fn pending_snapshot_retains_scanning_and_skill_reload_helper_matches() {
        let mut s = setup_antigravity_state();
        let basis = ProviderSnapshotBasis::from_provider(&s.providers[0]);
        s.workspace_snapshot_refreshes.insert(
            ("antigravity-default".to_owned(), "/work/r3".to_owned()),
            WorkspaceSnapshotRefreshState {
                requested_at: Some(Instant::now()),
                in_flight: true,
                in_flight_token: 5,
                in_flight_basis: Some(basis),
                ..WorkspaceSnapshotRefreshState::default()
            },
        );
        s.apply_event(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
            environment_id: "env-local".to_owned(),
            instance_id: "antigravity-default".to_owned(),
            cwd: "/work/r3".to_owned(),
            fresh: false,
            token: 5,
            snapshot: Some(Box::new(ServerProviderWorkspaceSnapshot {
                cwd: "/work/r3".to_owned(),
                checked_at: now_iso8601_utc(),
                slash_commands_pending: Some(true),
                ..ServerProviderWorkspaceSnapshot::default()
            })),
            failed: false,
        });
        assert!(s.is_active_workspace_skills_scanning());
        assert!(is_skill_reload_command("/reload-skills"));
        assert!(is_skill_reload_command("  /Reload-Plugins  "));
        assert!(!is_skill_reload_command("/compact"));
    }
}

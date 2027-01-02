#![forbid(unsafe_code)]

//! Host overload detection, multi-machine pressure warnings, dismissal persistence, host-freeze
//! stall notices, and 15-second live machine-load polling matching T3 Code's Electron client.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use rune::Tx;

use super::{AppState, Reach, RightPanelSurfaceKind};
use crate::client::ClientCommand;
use crate::protocol::{
    ForceStopOutcome, HostFreezeNotice, HostPressure, HostPressureAgent, HostPressureHide,
    HostPressureKind, HostPressureRanking, HostResourcesSnapshot, ServerEventLoopStall,
    ThreadShell, epoch_secs_now, format_agent_usage, hide_host_pressure, host_freeze_notice,
    shown_host_pressure_kinds, single_line_title,
};

/// Live polling cadence for `server.getHostResources` while Machine Load gauges are visible
/// (matches `liveHostResources` in `packages/client-runtime/src/state/server.ts`).
const HOST_RESOURCES_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
const HOST_FREEZE_TOAST_TTL: Duration = Duration::from_secs(10);

/// Per-environment live host CPU/memory/disk sample state for Machine Load gauges.
#[derive(Clone, Debug, Default)]
pub struct HostResourcesState {
    pub snapshot: Option<HostResourcesSnapshot>,
    /// Last sample's `sampled_at` when the connection dropped so stale gauges stay hidden until a
    /// newer sample arrives after reconnect (mirrors `ThreadDetailsMachineLoad.tsx`).
    pub stale_sampled_at: Option<u64>,
    pub loading: bool,
    pub last_fetched_at: Option<Instant>,
}

impl HostResourcesState {
    pub fn fresh_snapshot(&self, connected: bool) -> Option<&HostResourcesSnapshot> {
        if !connected {
            return None;
        }
        let snap = self.snapshot.as_ref()?;
        if self.stale_sampled_at == Some(snap.sampled_at) {
            return None;
        }
        Some(snap)
    }

    pub fn mark_disconnected(&mut self) {
        self.loading = false;
        if let Some(ref snap) = self.snapshot {
            self.stale_sampled_at = Some(snap.sampled_at);
        }
    }

    pub fn record_loaded(&mut self, snapshot: Option<HostResourcesSnapshot>) {
        self.loading = false;
        if let Some(snap) = snapshot {
            if self.stale_sampled_at.is_some_and(|stale| snap.sampled_at != stale) {
                self.stale_sampled_at = None;
            }
            self.snapshot = Some(snap);
        }
    }

    pub fn reset(&mut self) {
        self.snapshot = None;
        self.stale_sampled_at = None;
        self.loading = false;
        self.last_fetched_at = None;
    }
}

/// One heavy agent entry rendered inside the host overload warning popover.
#[derive(Clone, Debug, PartialEq)]
pub struct HeavyAgentRow {
    pub thread_id: Option<String>,
    pub agent: String,
    pub display_name: String,
    pub usage_label: String,
    pub can_move: bool,
    pub can_force_stop: bool,
    pub is_force_stopping: bool,
}

/// One connected machine with at least one visible (non-dismissed) host pressure warning.
#[derive(Clone, Debug, PartialEq)]
pub struct StrainedHost {
    pub environment_id: String,
    pub label: String,
    pub is_focused: bool,
    pub pressure: HostPressure,
    /// Visible warnings, most actionable first (`memory`, `disk`, `cpu`, `io`).
    pub kinds: Vec<HostPressureKind>,
    pub ranking: HostPressureRanking,
    pub agents: Vec<HeavyAgentRow>,
}

/// Whether `ThreadHandoff.start` would accept a move started right now (mirrors `threadCanMoveNow`).
pub fn thread_can_move_now(thread: &ThreadShell, draft_threads: &HashSet<String>) -> bool {
    !draft_threads.contains(&thread.id)
        && !thread.is_archived()
        && !thread.is_subagent()
        && !thread.is_side_chat()
        && !thread.is_busy()
        && thread.handoff_blocked != Some(true)
        && !thread.handoff_closes_composer()
        && !thread
            .pending_background_tasks
            .iter()
            .any(|task| task.kind.eq_ignore_ascii_case("subagent"))
}

fn current_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn short_kind_label(kind: HostPressureKind) -> &'static str {
    match kind {
        HostPressureKind::Memory => "low on memory",
        HostPressureKind::Disk => "almost out of disk space",
        HostPressureKind::Cpu => "overloaded",
        HostPressureKind::Io => "disk I/O waits",
    }
}

impl AppState {
    /// Minute-bucketed UTC epoch ms for deterministic memo keys (`useNowMinute` parity).
    pub fn host_pressure_now_ms(&self) -> u64 {
        let min = epoch_secs_now().div_euclid(60).max(0) as u64;
        min.saturating_mul(60_000)
    }

    /// Connected machines with visible (non-dismissed) host pressure warnings.
    pub fn strained_hosts(&self, now_ms: u64) -> Vec<StrainedHost> {
        let mut out = Vec::new();
        let focused_id = self.environment.environment_id.trim();

        if self.connection.is_live()
            && let Some(pressure) = self.host_pressure.as_ref()
        {
            let kinds = shown_host_pressure_kinds(
                &self.persisted.host_pressure_dismissals,
                focused_id,
                pressure,
                now_ms,
            );
            if !kinds.is_empty() {
                let label = if self.environment.label.trim().is_empty() {
                    "Local machine".to_owned()
                } else {
                    self.environment.label.trim().to_owned()
                };
                let ranking = pressure.ranking();
                let can_operate = self.can("orchestration:operate");
                let can_force_stop_env =
                    self.environment.capabilities.thread_force_stop == Some(true) && can_operate;
                let reports_blockers =
                    self.environment.capabilities.thread_handoff_blocked == Some(true);
                let has_move_targets = can_operate
                    && self.environment.capabilities.peer_links == Some(true)
                    && (!self.peer_links.is_empty()
                        || self.other_servers.list().iter().any(|s| s.reach == Reach::Live));
                let agents = pressure
                    .heaviest_agents
                    .iter()
                    .map(|agent| {
                        let thread = agent
                            .thread_id
                            .as_deref()
                            .and_then(|tid| self.thread_by_id(tid));
                        let display_name = match (thread, agent.thread_id.as_deref()) {
                            (Some(t), _) if !t.title.trim().is_empty() => {
                                single_line_title(&t.title)
                            }
                            (_, None) => format!("{} (shared)", agent.agent),
                            (_, Some(_)) => agent.agent.clone(),
                        };
                        let can_move = reports_blockers
                            && has_move_targets
                            && thread.is_some_and(|t| thread_can_move_now(t, &self.draft_threads));
                        let is_force_stopping = agent
                            .thread_id
                            .as_deref()
                            .is_some_and(|tid| self.force_stopping.contains(tid));
                        HeavyAgentRow {
                            thread_id: agent.thread_id.clone(),
                            agent: agent.agent.clone(),
                            display_name,
                            usage_label: format_agent_usage(agent, ranking),
                            can_move,
                            can_force_stop: agent.thread_id.is_some() && can_force_stop_env,
                            is_force_stopping,
                        }
                    })
                    .collect();
                out.push(StrainedHost {
                    environment_id: focused_id.to_owned(),
                    label,
                    is_focused: true,
                    pressure: pressure.clone(),
                    kinds,
                    ranking,
                    agents,
                });
            }
        }

        for server in self.other_servers.list() {
            if server.reach != Reach::Live || (!focused_id.is_empty() && server.id == focused_id) {
                continue;
            }
            let Some(pressure) = server.live.host_pressure.as_ref() else {
                continue;
            };
            let kinds = shown_host_pressure_kinds(
                &self.persisted.host_pressure_dismissals,
                &server.id,
                pressure,
                now_ms,
            );
            if kinds.is_empty() {
                continue;
            }
            let label = if server.label.trim().is_empty() {
                server.id.clone()
            } else {
                server.label.trim().to_owned()
            };
            let ranking = pressure.ranking();
            let can_operate =
                !server.auth.authenticated || server.auth.grants_scope("orchestration:operate");
            let can_force_stop_env =
                server.live.environment.capabilities.thread_force_stop == Some(true)
                    && can_operate;
            let reports_blockers =
                server.live.environment.capabilities.thread_handoff_blocked == Some(true);
            let has_move_targets = can_operate
                && server.live.environment.capabilities.peer_links == Some(true)
                && (!server.live.peer_links.is_empty() || self.connection.is_live());
            let agents = pressure
                .heaviest_agents
                .iter()
                .map(|agent| {
                    let thread = agent.thread_id.as_deref().and_then(|tid| {
                        server.threads.iter().find(|t| t.id == tid)
                    });
                    let display_name = match (thread, agent.thread_id.as_deref()) {
                        (Some(t), _) if !t.title.trim().is_empty() => single_line_title(&t.title),
                        (_, None) => format!("{} (shared)", agent.agent),
                        (_, Some(_)) => agent.agent.clone(),
                    };
                    let can_move = reports_blockers
                        && has_move_targets
                        && thread
                            .is_some_and(|t| thread_can_move_now(t, &server.live.draft_threads));
                    let is_force_stopping = agent.thread_id.as_deref().is_some_and(|tid| {
                        self.force_stopping_elsewhere
                            .contains(&(server.id.clone(), tid.to_owned()))
                    });
                    HeavyAgentRow {
                        thread_id: agent.thread_id.clone(),
                        agent: agent.agent.clone(),
                        display_name,
                        usage_label: format_agent_usage(agent, ranking),
                        can_move,
                        can_force_stop: agent.thread_id.is_some() && can_force_stop_env,
                        is_force_stopping,
                    }
                })
                .collect();
            out.push(StrainedHost {
                environment_id: server.id.clone(),
                label,
                is_focused: false,
                pressure: pressure.clone(),
                kinds,
                ranking,
                agents,
            });
        }

        out
    }

    /// Short status tag for a connected server in the top-right server menu, when strained.
    pub fn server_pressure_short_label(
        &self,
        server_id: Option<&str>,
        now_ms: u64,
    ) -> Option<&'static str> {
        let focused_id = self.environment.environment_id.trim();
        let (env_id, connected, pressure) = match server_id {
            None => (focused_id, self.connection.is_live(), self.host_pressure.as_ref()),
            Some(id) if id == focused_id => {
                (focused_id, self.connection.is_live(), self.host_pressure.as_ref())
            }
            Some(id) => {
                let server = self.other_servers.get(id)?;
                (
                    server.id.as_str(),
                    server.reach == Reach::Live,
                    server.live.host_pressure.as_ref(),
                )
            }
        };
        if !connected {
            return None;
        }
        let pressure = pressure?;
        let kinds = shown_host_pressure_kinds(
            &self.persisted.host_pressure_dismissals,
            env_id,
            pressure,
            now_ms,
        );
        kinds.first().copied().map(short_kind_label)
    }

    /// Returns `(agent, ranking)` when `thread_id` is currently among the heaviest agents on its
    /// connected machine during a memory or CPU warning (mirrors `SidebarThreadHostPressure`).
    pub fn thread_host_pressure_culprit(
        &self,
        server_id: Option<&str>,
        thread_id: &str,
    ) -> Option<(HostPressureAgent, HostPressureRanking)> {
        let focused_id = self.environment.environment_id.trim();
        let (connected, pressure) = match server_id {
            None => (self.connection.is_live(), self.host_pressure.as_ref()),
            Some(id) if id == focused_id => {
                (self.connection.is_live(), self.host_pressure.as_ref())
            }
            Some(id) => {
                let server = self.other_servers.get(id)?;
                (server.reach == Reach::Live, server.live.host_pressure.as_ref())
            }
        };
        if !connected {
            return None;
        }
        let pressure = pressure?;
        let agent = pressure.culprit_for_thread(thread_id)?;
        Some((agent.clone(), pressure.ranking()))
    }

    pub fn toggle_host_pressure_popover(&mut self) {
        self.clear_active_tooltip();
        self.host_pressure_popover_open = !self.host_pressure_popover_open;
        if self.host_pressure_popover_open {
            self.close_notifications_tray();
        }
    }

    pub fn close_host_pressure_popover(&mut self) {
        self.host_pressure_popover_open = false;
    }

    pub fn dismiss_host_pressure(&mut self, hide: HostPressureHide) {
        let now_ms = current_epoch_ms();
        let strained = self.strained_hosts(self.host_pressure_now_ms());
        if strained.is_empty() {
            self.host_pressure_popover_open = false;
            return;
        }
        let targets: Vec<(&str, &HostPressure, &[HostPressureKind])> = strained
            .iter()
            .map(|entry| (entry.environment_id.as_str(), &entry.pressure, entry.kinds.as_slice()))
            .collect();
        self.persisted.host_pressure_dismissals =
            hide_host_pressure(&self.persisted.host_pressure_dismissals, &targets, hide, now_ms);
        self.host_pressure_popover_open = false;
        self.save_persisted();
    }

    pub fn open_host_pressure_thread(&mut self, env_id: &str, thread_id: &str, tx: &mut Tx) {
        self.host_pressure_popover_open = false;
        if env_id == self.environment.environment_id.trim() {
            self.select_thread(thread_id.to_owned());
        } else {
            self.open_thread_elsewhere(env_id, thread_id);
        }
        self.apply_pending_layout_effects(tx);
    }

    pub fn move_host_pressure_thread(&mut self, env_id: &str, thread_id: &str, tx: &mut Tx) {
        self.host_pressure_popover_open = false;
        if env_id == self.environment.environment_id.trim()
            || self.focus_environment(env_id, Some(thread_id.to_owned()))
        {
            self.open_thread_handoff_dialog(thread_id, None);
        }
        self.apply_pending_layout_effects(tx);
    }

    /// Force stops an agent listed as heavy under host overload (works without a prior Stop).
    pub fn force_stop_host_pressure_thread(&mut self, env_id: &str, thread_id: &str) {
        if env_id == self.environment.environment_id.trim() {
            if self.can_force_stop()
                && !self.force_stopping.contains(thread_id)
                && self.send_live(ClientCommand::ForceStopThread {
                    thread_id: thread_id.to_owned(),
                    run_id: None,
                })
            {
                self.force_stopping.insert(thread_id.to_owned());
            }
            return;
        }
        let key = (env_id.to_owned(), thread_id.to_owned());
        if self.force_stopping_elsewhere.contains(&key) {
            return;
        }
        let sent = if let Some(server) = self.other_servers.get(env_id) {
            let can_operate =
                !server.auth.authenticated || server.auth.grants_scope("orchestration:operate");
            let can_force = server.reach == Reach::Live
                && can_operate
                && server.live.environment.capabilities.thread_force_stop == Some(true);
            if can_force && let Some(bridge) = server.bridge.as_ref() {
                bridge.send(ClientCommand::ForceStopThread {
                    thread_id: thread_id.to_owned(),
                    run_id: None,
                });
                true
            } else {
                false
            }
        } else {
            false
        };
        if sent {
            self.force_stopping_elsewhere.insert(key);
        }
    }

    pub(super) fn force_stop_finished_elsewhere(
        &mut self,
        env_id: &str,
        thread_id: &str,
        result: Result<ForceStopOutcome, String>,
    ) {
        self.force_stopping_elsewhere
            .remove(&(env_id.to_owned(), thread_id.to_owned()));
        match result {
            Ok(ForceStopOutcome::Stopped) => {}
            Ok(ForceStopOutcome::Releasing) => {
                self.set_notice_banner("The turn stopped. The agent is still shutting down.");
            }
            Ok(ForceStopOutcome::Shared(others)) => {
                let who = match others {
                    0 => "other threads".to_owned(),
                    1 => "1 other thread".to_owned(),
                    n => format!("{n} other threads"),
                };
                self.set_notice_banner(format!(
                    "The turn stopped. The agent’s process also works for {who}, so it kept running."
                ));
            }
            Err(error) => {
                self.set_error_banner(format!("Couldn’t force stop the agent. {error}"));
            }
        }
    }

    pub(super) fn apply_host_pressure_update(&mut self, pressure: HostPressure) {
        if pressure.is_calm() {
            self.host_pressure = None;
        } else {
            self.host_pressure = Some(pressure);
        }
    }

    /// Announces a server event-loop stall (host freeze) once per `(environment_id, detected_at)`
    /// when a host reports one on connect/reconnect (mirrors `HostFreezeToastCoordinator.ts`).
    pub(super) fn observe_event_loop_stall(
        &mut self,
        env_id: &str,
        host_label: &str,
        stall: Option<&ServerEventLoopStall>,
    ) {
        let Some(stall) = stall else {
            return;
        };
        if stall.detected_at.trim().is_empty() {
            return;
        }
        let key = (env_id.to_owned(), stall.detected_at.clone());
        if !self.shown_event_loop_stalls.insert(key) {
            return;
        }
        let label = if host_label.trim().is_empty() {
            "Server"
        } else {
            host_label.trim()
        };
        self.set_host_freeze_toast(host_freeze_notice(label, stall));
    }

    pub fn set_host_freeze_toast(&mut self, notice: HostFreezeNotice) {
        self.host_freeze_toast = Some(notice);
        self.host_freeze_toast_expires_at = Some(Instant::now() + HOST_FREEZE_TOAST_TTL);
        self.schedule_banner_wake(HOST_FREEZE_TOAST_TTL + Duration::from_millis(50));
    }

    pub fn clear_host_freeze_toast(&mut self) {
        self.host_freeze_toast = None;
        self.host_freeze_toast_expires_at = None;
    }

    /// Fresh live host CPU/memory/disk readings for the focused machine, or `None` while offline
    /// or waiting for a post-reconnect sample.
    pub fn fresh_host_resources(&self) -> Option<&HostResourcesSnapshot> {
        self.host_resources.fresh_snapshot(self.connection.is_live())
    }

    pub(super) fn shows_live_host_resources(&self) -> bool {
        if !self.window_visible
            || !self.connection.is_live()
            || self.bridge.is_none()
            || self.environment.capabilities.host_pressure != Some(true)
        {
            return false;
        }
        let thread_card_visible = self.on_threads_page()
            && self.thread_card_shown()
            && self.active_thread().is_some()
            && !self.is_active_thread_draft_hero();
        let inspector_visible = self.on_threads_page()
            && self.is_right_panel_open()
            && self.active_right_panel_surface().is_some_and(|surf| {
                matches!(surf.kind, RightPanelSurfaceKind::Details)
            });
        thread_card_visible || inspector_visible
    }

    pub(super) fn request_host_resources_if_needed(&mut self, now: Instant, force: bool) -> bool {
        if !self.connection.is_live() || self.bridge.is_none() || self.host_resources.loading {
            return false;
        }
        let due = force
            || self
                .host_resources
                .last_fetched_at
                .is_none_or(|t| now.saturating_duration_since(t) >= HOST_RESOURCES_REFRESH_INTERVAL);
        if !due {
            return false;
        }
        self.host_resources.loading = true;
        self.host_resources.last_fetched_at = Some(now);
        self.send_live(ClientCommand::GetHostResources)
    }

    pub fn poll_host_pressure_and_resources(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let mut dirty = false;

        // 1. Re-evaluate timed host pressure hides ("For 1 hour" / "Until tomorrow") on minute boundaries.
        let now_min = epoch_secs_now().div_euclid(60);
        let has_timed_dismissal = self
            .persisted
            .host_pressure_dismissals
            .iter()
            .any(|d| d.until.is_some());
        if has_timed_dismissal {
            if self.host_pressure_last_tick_min != now_min {
                self.host_pressure_last_tick_min = now_min;
                dirty = true;
            }
            let rem_secs = 60 - epoch_secs_now().rem_euclid(60);
            tx.wake_after(Duration::from_secs(rem_secs.clamp(1, 60) as u64));
        } else {
            self.host_pressure_last_tick_min = now_min;
        }

        // 2. Poll `server.getHostResources` every 15s while Thread Details or Inspector is visible.
        if self.shows_live_host_resources() {
            if self.request_host_resources_if_needed(now, false) {
                dirty = true;
            }
            let next_delay = self
                .host_resources
                .last_fetched_at
                .map(|last| {
                    HOST_RESOURCES_REFRESH_INTERVAL
                        .saturating_sub(now.saturating_duration_since(last))
                        .max(Duration::from_secs(1))
                })
                .unwrap_or(HOST_RESOURCES_REFRESH_INTERVAL);
            tx.wake_after(next_delay);
        }

        dirty
    }
}

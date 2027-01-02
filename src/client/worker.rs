#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::io::ErrorKind;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::Message;
use uuid::Uuid;

use crate::local_server::{
    ManagedLocalServer, discover_local_servers, issue_token_for_existing_server,
};
use crate::protocol::{
    AuthPairingCredentialResult, ChatAttachmentSummary, DiffScope, ORCHESTRATION_PROTOCOL_HEADER,
    ORCHESTRATION_PROTOCOL_VERSION, PullRequestDiffResult, ReviewVerdict, ShellSnapshot,
    ThreadActivity, ThreadDetailSnapshot, git_action_done, lift_line_notes, redact_sensitive_text,
};
use crate::ssh::{SshTunnelManager, SshTunnelStartOutcome, SshTunnelTarget, discover_ssh_hosts};
use crate::storage::{PersistedConnectHostSession, upsert_cached_thread_page};
use crate::t3_connect::{
    CachedRelayDpopToken, ClerkAuthStep, ClerkFactorOutcome, DpopKeyPair, PersistedCloudAccount,
    T3ConnectConfig, clerk_attempt_first_factor, clerk_attempt_second_factor,
    clerk_prepare_email_code, clerk_sign_out, clerk_start_email_sign_in,
    is_transient_connect_error, make_relay_http_agent, read_json_bounded, relay_check_environment_status,
    relay_list_environments,
};

use super::awaited::{request, request_deduped};
use super::browser_files;
use super::browser_stream::BrowserStream;
use super::dispatch::handle_ws_message;
use super::file_save;
use super::http::{
    ConnectOutcome, DpopExchangeError, HttpCallError, RouteAttemptOutcome, RouteUpgradeOutcome,
    ShellHttpAnswer, SocketWakeReceiver, SocketWakeSender, apply_http_auth, build_fresh_http_agent,
    build_http_agent, connect_session, connect_t3_connect_session, fetch_descriptor,
    fetch_descriptor_fresh, fetch_host_cloud_link_state, fetch_shell,
    fetch_shell_unless_resumable, fetch_thread, fetch_thread_history_page,
    link_host_to_t3_connect, mint_clerk_jwt_with_rotation, now_epoch_ms, obtain_relay_dpop_token,
    open_websocket, post_auth_json, renew_t3_connect_session, set_nonblocking, try_direct_route,
    try_direct_upgrade, try_t3_connect_route, try_t3_connect_upgrade, wait_socket_or_wake,
};
use super::outbox::{send_or_hand_back, send_vcs_action};
use super::{
    AuthMode, ClientCommand, ClientEvent, ConnectConfig, ConnectRouteTarget, EventSink,
    LaunchThreadRequest, PendingRpc, QueueChange, RuntimeKey, Session, SessionAuth,
    emit_thread_projection,
};

const MAX_PR_DIFF_JSON_BYTES: u64 = 32 * 1024 * 1024;

type RelayCtx<'a> = (
    &'a ureq::Agent,
    &'a mut Option<String>,
    &'a mut Option<CachedRelayDpopToken>,
);

enum WorkerInternal {
    ThreadHttpFinished {
        session_gen: u64,
        env_id: String,
        thread_id: String,
        result: Result<Box<ThreadDetailSnapshot>, String>,
    },
    ShellHttpFinished {
        session_gen: u64,
        env_id: String,
        result: Result<Box<ShellSnapshot>, HttpCallError>,
    },
    BetterRouteReady {
        session_gen: u64,
        probe_gen: u64,
        route: Box<ConnectRouteTarget>,
    },
}

struct PendingT3ConnectRetry {
    account: PersistedCloudAccount,
    dpop_key: Arc<DpopKeyPair>,
    environment_id: String,
    label: String,
    cached_session: Option<PersistedConnectHostSession>,
}

enum PendingConnectRetry {
    Direct(ConnectConfig),
    T3Connect(Box<PendingT3ConnectRetry>),
    Ssh {
        target: SshTunnelTarget,
        auth_mode: AuthMode,
        credential: String,
        expected_environment_id: Option<String>,
    },
    MultiRoute {
        label: String,
        routes: Vec<ConnectRouteTarget>,
    },
}

struct PendingConnectRetryState {
    kind: PendingConnectRetry,
    next_at: Instant,
    attempts: u32,
}

impl PendingConnectRetryState {
    fn new(kind: PendingConnectRetry) -> Self {
        Self {
            kind,
            next_at: Instant::now() + Duration::from_secs(2),
            attempts: 1,
        }
    }

    fn backoff_next(&mut self) {
        let delay_secs = (2u64 << self.attempts.min(3)).min(15);
        self.attempts = self.attempts.saturating_add(1);
        self.next_at = Instant::now() + Duration::from_secs(delay_secs);
    }

    fn label(&self) -> String {
        match &self.kind {
            PendingConnectRetry::Direct(cfg) => cfg.base_url.clone(),
            PendingConnectRetry::T3Connect(t3) => t3.label.clone(),
            PendingConnectRetry::Ssh { target, .. } => target.destination(),
            PendingConnectRetry::MultiRoute { label, .. } => label.clone(),
        }
    }
}

/// Tracks active HTTP `/bounded` thread fetches so we deduplicate concurrent requests for the
/// same thread while keeping direct single-thread prefetches (`PrefetchThreadSnapshot`) isolated
/// from serial idle-batch prewarming (`PrefetchIdleThreadSnapshots`).
#[derive(Default)]
struct InFlightThreadHttp {
    all: HashSet<String>,
    direct: HashSet<String>,
}

impl InFlightThreadHttp {
    fn contains(&self, thread_id: &str) -> bool {
        self.all.contains(thread_id)
    }

    fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    fn direct_len(&self) -> usize {
        self.direct.len()
    }

    fn insert_batch(&mut self, thread_id: String) -> bool {
        self.all.insert(thread_id)
    }

    fn insert_direct(&mut self, thread_id: String) -> bool {
        if self.all.insert(thread_id.clone()) {
            self.direct.insert(thread_id);
            true
        } else {
            false
        }
    }

    fn remove(&mut self, thread_id: &str) {
        self.all.remove(thread_id);
        self.direct.remove(thread_id);
    }

    fn clear(&mut self) {
        self.all.clear();
        self.direct.clear();
    }
}

fn spawn_bounded_thread_http_fetch(
    session_gen: u64,
    session: &Session,
    thread_id: String,
    in_flight: &mut InFlightThreadHttp,
    is_direct_prefetch: bool,
    internal_tx: &mpsc::Sender<WorkerInternal>,
    wake_tx: &SocketWakeSender,
) {
    let inserted = if is_direct_prefetch {
        in_flight.insert_direct(thread_id.clone())
    } else {
        in_flight.insert_batch(thread_id.clone())
    };
    if !inserted {
        return;
    }
    let agent = session.agent.clone();
    let base_url = session.base_url.clone();
    let auth = session.auth.clone();
    let env_id = session.environment_id.clone();
    let itx = internal_tx.clone();
    let wake = wake_tx.clone();
    thread::spawn(move || {
        let result = fetch_thread(&agent, &base_url, &auth, &thread_id).map(Box::new);
        let _ = itx.send(WorkerInternal::ThreadHttpFinished {
            session_gen,
            env_id,
            thread_id,
            result,
        });
        wake.wake();
    });
}

fn spawn_shell_http_refresh(
    session_gen: u64,
    session: &mut Session,
    internal_tx: &mpsc::Sender<WorkerInternal>,
    wake_tx: &SocketWakeSender,
) {
    if session.shell_http_in_flight {
        return;
    }
    session.needs_shell_http_refresh = false;
    session.shell_http_in_flight = true;
    let base_url = session.base_url.clone();
    let auth = session.auth.clone();
    let env_id = session.environment_id.clone();
    let omit_older_settled = session.shell_older_settled;
    let itx = internal_tx.clone();
    let wake = wake_tx.clone();
    thread::spawn(move || {
        let fresh = build_fresh_http_agent(5, 25);
        let result = fetch_shell(&fresh, &base_url, &auth, omit_older_settled).map(Box::new);
        let _ = itx.send(WorkerInternal::ShellHttpFinished {
            session_gen,
            env_id,
            result,
        });
        wake.wake();
    });
}

fn close_session(session: &mut Option<Session>) {
    if let Some(mut old) = session.take() {
        old.asset_download_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Some(mut ws) = old.ws.take() {
            set_nonblocking(&ws, false);
            let _ = ws.close(None);
        }
    }
}

fn reset_active_connection(
    session_gen: &mut u64,
    in_flight_thread_http: &mut InFlightThreadHttp,
    pending_connect_retry: &mut Option<PendingConnectRetryState>,
    active_ssh_target: &mut Option<SshTunnelTarget>,
    ssh_manager: &mut SshTunnelManager,
    sink: &EventSink,
) {
    *session_gen = session_gen.wrapping_add(1);
    in_flight_thread_http.clear();
    *pending_connect_retry = None;
    *active_ssh_target = None;
    ssh_manager.close_all();
    sink.emit(ClientEvent::SshTunnelUpdated(None));
}

fn complete_cloud_sign_in(
    acct: PersistedCloudAccount,
    relay_dpop_cache: &mut Option<CachedRelayDpopToken>,
    latest_cloud_client_token: &mut Option<String>,
    sink: &EventSink,
) {
    *relay_dpop_cache = None;
    *latest_cloud_client_token = Some(acct.client_token.clone());
    sink.emit(ClientEvent::CloudAuthStep(ClerkAuthStep::Idle));
    sink.emit(ClientEvent::CloudSignedIn(acct));
}

struct SshConnectParams<'a> {
    target: &'a SshTunnelTarget,
    auth_mode: AuthMode,
    credential: &'a str,
    ssh_password: Option<&'a str>,
    expected_environment_id: Option<&'a str>,
}

fn usage_summary_payload(bounds: &crate::protocol::UsageWindowBounds, await_refresh: bool) -> Value {
    let mut payload = json!({
        "sinceDay": bounds.since_day,
        "untilDay": bounds.until_day,
        "timeZone": bounds.time_zone,
        "resolution": bounds.resolution,
    });
    if let Some(since) = &bounds.since_time {
        payload["sinceTime"] = json!(since);
    }
    if let Some(until) = &bounds.until_time {
        payload["untilTime"] = json!(until);
    }
    payload[if await_refresh {
        "awaitRefresh"
    } else {
        "provisional"
    }] = Value::Bool(true);
    payload
}

fn connect_via_ssh_tunnel(
    ssh_manager: &mut SshTunnelManager,
    active_ssh_target: &mut Option<SshTunnelTarget>,
    params: &SshConnectParams<'_>,
    sink: &EventSink,
) -> ConnectOutcome {
    match ssh_manager.start_tunnel(params.target.clone(), params.ssh_password) {
        SshTunnelStartOutcome::Ready(info) => {
            let local_base = format!("http://127.0.0.1:{}", info.local_port);
            sink.emit(ClientEvent::SshTunnelUpdated(Some(info)));
            let cfg = ConnectConfig {
                base_url: local_base,
                credential: params.credential.to_owned(),
                auth_mode: params.auth_mode,
                expected_environment_id: params.expected_environment_id.map(str::to_owned),
                require_https: false,
            };
            match connect_session(cfg, false, sink) {
                ConnectOutcome::Connected(mut s) => {
                    s.connection_method = "ssh";
                    *active_ssh_target = Some(params.target.clone());
                    ConnectOutcome::Connected(s)
                }
                ConnectOutcome::Offline(detail) => {
                    ssh_manager.close_all();
                    sink.emit(ClientEvent::SshTunnelUpdated(None));
                    if params.ssh_password.is_none() {
                        ConnectOutcome::Offline(detail)
                    } else {
                        sink.emit(ClientEvent::Error(detail));
                        ConnectOutcome::Failed
                    }
                }
                ConnectOutcome::Failed => {
                    ssh_manager.close_all();
                    sink.emit(ClientEvent::SshTunnelUpdated(None));
                    ConnectOutcome::Failed
                }
            }
        }
        SshTunnelStartOutcome::NeedsPassword {
            destination,
            prompt,
        } => {
            sink.emit(ClientEvent::SshTunnelUpdated(None));
            sink.emit(ClientEvent::Disconnected);
            sink.emit(ClientEvent::SshPasswordPrompt {
                target: Box::new(params.target.clone()),
                destination,
                prompt,
                auth_mode: params.auth_mode,
                credential: params.credential.to_owned(),
                expected_environment_id: params.expected_environment_id.map(str::to_owned),
            });
            ConnectOutcome::Failed
        }
        SshTunnelStartOutcome::Failed(err) => {
            sink.emit(ClientEvent::SshTunnelUpdated(None));
            if params.ssh_password.is_none() && is_transient_connect_error(&err) {
                ConnectOutcome::Offline(err)
            } else {
                sink.emit(ClientEvent::Disconnected);
                sink.emit(ClientEvent::Error(err));
                ConnectOutcome::Failed
            }
        }
    }
}

fn handle_session_http_result<T>(
    res: Result<T, HttpCallError>,
    session: &mut Option<Session>,
    sink: &EventSink,
) -> Option<T> {
    match res {
        Ok(val) => Some(val),
        Err(HttpCallError::Unauthorized(err)) => {
            *session = None;
            sink.emit(ClientEvent::SessionRevoked(err));
            None
        }
        Err(HttpCallError::Other(err)) => {
            sink.emit(ClientEvent::Error(err));
            None
        }
    }
}

fn insert_non_empty_str(payload: &mut Value, key: &str, value: Option<String>) {
    if let Some(v) = value.filter(|s| !s.trim().is_empty()) {
        payload[key] = Value::String(v);
    }
}

fn pr_ref_payload(
    project_id: String,
    host: Option<String>,
    repository: String,
    number: u64,
    lowercase_host: bool,
) -> (String, Value) {
    let key = crate::protocol::pr_identity_key(host.as_deref(), &repository, number);
    let mut payload = json!({
        "projectId": project_id,
        "repository": repository,
        "number": number,
    });
    let host = if lowercase_host {
        host.map(|h| h.to_ascii_lowercase())
    } else {
        host
    };
    insert_non_empty_str(&mut payload, "host", host);
    (key, payload)
}

fn terminal_payload(thread_id: &str, terminal_id: &str, extra: Value) -> Value {
    let mut payload = json!({
        "threadId": thread_id,
        "terminalId": terminal_id,
    });
    if let (Some(dst), Value::Object(src)) = (payload.as_object_mut(), extra) {
        dst.extend(src);
    }
    payload
}

fn call_session_rpc(
    session: &mut Option<Session>,
    (prefix, method): (&str, &str),
    payload: Value,
    pending: Option<PendingRpc>,
) {
    if let Some(s) = session.as_mut() {
        let _ = s.call_rpc(prefix, method, payload, pending);
    }
}

fn call_session_deduped_read(
    session: &mut Option<Session>,
    (prefix, method): (&str, &str),
    payload: Value,
    pending: PendingRpc,
) {
    if let Some(s) = session.as_mut() {
        let _ = s.call_deduped_read(prefix, method, payload, pending);
    }
}

fn dispatch_session_thread_cmd(
    session: &mut Option<Session>,
    kind: &str,
    thread_id: &str,
    extra: Value,
    toast: Option<&str>,
) {
    if let Some(s) = session.as_mut() {
        let _ = s.dispatch_thread_cmd(kind, thread_id, extra, toast);
    }
}

enum RenewOutcome {
    Renewed,
    ApprovalPending,
    Revoked(String),
    Transient(String),
}

fn try_renew_t3_connect(
    relay_agent: &ureq::Agent,
    session: &mut Session,
    latest_client_token: &mut Option<String>,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    sink: &EventSink,
) -> RenewOutcome {
    match renew_t3_connect_session(
        relay_agent,
        session,
        latest_client_token,
        relay_cache,
        sink,
    ) {
        Ok(()) => {
            session.renewal_attempts = 0;
            session.renewal_retry_at = None;
            RenewOutcome::Renewed
        }
        Err(DpopExchangeError::ApprovalPending) => {
            if let SessionAuth::Dpop {
                key_pair, connect, ..
            } = &session.auth
            {
                sink.emit(ClientEvent::ConnectApprovalPending {
                    environment_id: connect.environment_id.clone(),
                    label: connect.label.clone(),
                    verification_code: key_pair.verification_code(),
                });
            }
            RenewOutcome::ApprovalPending
        }
        Err(DpopExchangeError::Revoked(err)) => RenewOutcome::Revoked(err),
        Err(DpopExchangeError::Transient(err)) => RenewOutcome::Transient(err),
    }
}

/// Non-emitting SSH attempt for multi-route failover so fallback routes are tried silently
/// before surfacing SSH errors or password prompts.
fn try_ssh_route(
    ssh_manager: &mut SshTunnelManager,
    active_ssh_target: &mut Option<SshTunnelTarget>,
    target: &SshTunnelTarget,
    auth_mode: AuthMode,
    credential: &str,
    expected_environment_id: Option<&str>,
    sink: &EventSink,
) -> RouteAttemptOutcome {
    match ssh_manager.start_tunnel(target.clone(), None) {
        SshTunnelStartOutcome::Ready(info) => {
            let local_base = format!("http://127.0.0.1:{}", info.local_port);
            let cfg = ConnectConfig {
                base_url: local_base,
                credential: credential.to_owned(),
                auth_mode,
                expected_environment_id: expected_environment_id.map(str::to_owned),
                require_https: false,
            };
            match try_direct_route(cfg, false, sink) {
                RouteAttemptOutcome::Connected(mut s) => {
                    s.connection_method = "ssh";
                    *active_ssh_target = Some(target.clone());
                    sink.emit(ClientEvent::SshTunnelUpdated(Some(info)));
                    RouteAttemptOutcome::Connected(s)
                }
                other => {
                    ssh_manager.close_all();
                    other
                }
            }
        }
        SshTunnelStartOutcome::NeedsPassword { destination, .. } => {
            RouteAttemptOutcome::Refused(format!("SSH authentication required for {destination}."))
        }
        SshTunnelStartOutcome::Failed(err) => RouteAttemptOutcome::Unreachable(err),
    }
}

/// Attempts an in-place failover onto another route from `s.routes` when the active route drops
/// or fails renewal (e.g. leaving LAN while on a T3 Connect direct-LAN route -> Relay).
#[allow(clippy::too_many_arguments)]
fn try_failover_session_routes(
    s: &mut Session,
    relay_agent: &ureq::Agent,
    connect_cfg: &T3ConnectConfig,
    latest_cloud_client_token: &mut Option<String>,
    relay_dpop_cache: &mut Option<CachedRelayDpopToken>,
    ssh_manager: &mut SshTunnelManager,
    active_ssh_target: &mut Option<SshTunnelTarget>,
    sink: &EventSink,
) -> bool {
    let routes = s.routes.clone();
    if routes.is_empty() {
        return false;
    }
    let expected_env = s.environment_id.clone();
    let current_id = s.active_route_id.clone();
    let mut refused = Vec::new();
    for route in routes {
        let route_id = route.route_id().to_owned();
        if current_id.as_deref() == Some(route_id.as_str()) {
            continue;
        }
        let outcome = match route {
            ConnectRouteTarget::Direct { cfg, is_nearby, .. } => {
                try_direct_upgrade(cfg, is_nearby, &expected_env)
            }
            ConnectRouteTarget::T3Connect {
                environment_id,
                label,
                account,
                dpop_key,
                cached_session,
                direct_base_url,
                ..
            } => try_t3_connect_upgrade(
                relay_agent,
                connect_cfg.clone(),
                *account,
                latest_cloud_client_token,
                dpop_key,
                environment_id,
                label,
                cached_session.map(|b| *b),
                direct_base_url,
                relay_dpop_cache,
                sink,
            ),
            ConnectRouteTarget::Ssh {
                target,
                auth_mode,
                credential,
                expected_environment_id,
                ..
            } => match ssh_manager.start_tunnel(target.clone(), None) {
                SshTunnelStartOutcome::Ready(info) => {
                    let cfg = ConnectConfig {
                        base_url: format!("http://127.0.0.1:{}", info.local_port),
                        credential,
                        auth_mode,
                        expected_environment_id,
                        require_https: false,
                    };
                    match try_direct_upgrade(cfg, false, &expected_env) {
                        RouteUpgradeOutcome::Ready(mut up) => {
                            up.connection_method = "ssh";
                            *active_ssh_target = Some(target);
                            sink.emit(ClientEvent::SshTunnelUpdated(Some(info)));
                            RouteUpgradeOutcome::Ready(up)
                        }
                        other => {
                            ssh_manager.close_all();
                            other
                        }
                    }
                }
                SshTunnelStartOutcome::NeedsPassword { .. } => RouteUpgradeOutcome::Refused,
                SshTunnelStartOutcome::Failed(_) => RouteUpgradeOutcome::Unreachable,
            },
        };
        match outcome {
            RouteUpgradeOutcome::Ready(up) => {
                let upgraded_url = up.base_url.clone();
                let via_t3 = up.via_t3_connect;
                let paired_https = up.paired_over_https;
                s.refused_route_ids = refused.clone();
                s.swap_transport_in_place(
                    up.agent,
                    up.base_url,
                    up.ws_base_url,
                    up.auth,
                    up.ws,
                    up.connection_method,
                    route_id.clone(),
                );
                sink.emit(ClientEvent::RouteUpgraded {
                    route_id: route_id.clone(),
                    base_url: upgraded_url,
                    via_t3_connect: via_t3,
                    paired_over_https: paired_https,
                });
                sink.emit(ClientEvent::RouteStatusUpdated {
                    active_route_id: Some(route_id),
                    refused_route_ids: refused,
                });
                sink.emit(ClientEvent::WsStatus(true));
                return true;
            }
            RouteUpgradeOutcome::Refused => {
                if !refused.contains(&route_id) {
                    refused.push(route_id);
                }
            }
            RouteUpgradeOutcome::ApprovalPending {
                environment_id,
                label,
                verification_code,
            } => {
                if !refused.contains(&route_id) {
                    refused.push(route_id);
                }
                sink.emit(ClientEvent::ConnectApprovalPending {
                    environment_id,
                    label,
                    verification_code,
                });
            }
            RouteUpgradeOutcome::Unreachable => {}
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn connect_multi_route(
    routes: &[ConnectRouteTarget],
    relay_agent: &ureq::Agent,
    connect_cfg: &T3ConnectConfig,
    latest_cloud_client_token: &mut Option<String>,
    relay_dpop_cache: &mut Option<CachedRelayDpopToken>,
    ssh_manager: &mut SshTunnelManager,
    active_ssh_target: &mut Option<SshTunnelTarget>,
    sink: &EventSink,
) -> ConnectOutcome {
    let mut refused_route_ids: Vec<String> = Vec::new();
    let mut last_unreachable: Option<String> = None;
    let mut had_non_nearby_unreachable = false;
    let mut last_refused: Option<String> = None;
    let mut last_approval: Option<(String, String, String)> = None;

    for route in routes {
        let route_id = route.route_id().to_owned();
        let is_nearby_route = matches!(
            route,
            ConnectRouteTarget::Direct { is_nearby: true, .. }
                | ConnectRouteTarget::T3Connect { direct_base_url: Some(_), .. }
        );
        let outcome = match route {
            ConnectRouteTarget::Direct { cfg, is_nearby, .. } => {
                try_direct_route(cfg.clone(), *is_nearby, sink)
            }
            ConnectRouteTarget::Ssh {
                target,
                auth_mode,
                credential,
                expected_environment_id,
                ..
            } => try_ssh_route(
                ssh_manager,
                active_ssh_target,
                target,
                *auth_mode,
                credential,
                expected_environment_id.as_deref(),
                sink,
            ),
            ConnectRouteTarget::T3Connect {
                environment_id,
                label,
                account,
                dpop_key,
                cached_session,
                direct_base_url,
                ..
            } => try_t3_connect_route(
                relay_agent,
                connect_cfg.clone(),
                (**account).clone(),
                latest_cloud_client_token,
                Arc::clone(dpop_key),
                environment_id.clone(),
                label.clone(),
                cached_session.as_deref().cloned(),
                direct_base_url.clone(),
                relay_dpop_cache,
                sink,
            ),
        };
        match outcome {
            RouteAttemptOutcome::Connected(mut session) => {
                session.routes = routes.to_vec();
                session.active_route_id = Some(route_id.clone());
                session.refused_route_ids = refused_route_ids.clone();
                sink.emit(ClientEvent::RouteStatusUpdated {
                    active_route_id: Some(route_id),
                    refused_route_ids,
                });
                return ConnectOutcome::Connected(session);
            }
            RouteAttemptOutcome::Unreachable(detail) => {
                if !is_nearby_route {
                    had_non_nearby_unreachable = true;
                }
                last_unreachable = Some(detail);
            }
            RouteAttemptOutcome::Refused(err) => {
                if !refused_route_ids.contains(&route_id) {
                    refused_route_ids.push(route_id);
                }
                last_refused = Some(err);
            }
            RouteAttemptOutcome::ApprovalPending {
                environment_id,
                label,
                verification_code,
            } => {
                if !refused_route_ids.contains(&route_id) {
                    refused_route_ids.push(route_id);
                }
                last_approval = Some((environment_id, label, verification_code));
            }
        }
    }

    sink.emit(ClientEvent::RouteStatusUpdated {
        active_route_id: None,
        refused_route_ids,
    });
    if let Some((environment_id, label, verification_code)) = last_approval {
        sink.emit(ClientEvent::ConnectApprovalPending {
            environment_id,
            label,
            verification_code,
        });
        return ConnectOutcome::Failed;
    }
    // Preserve auth refusal when all reachable remote routes refused and only nearby LAN was away.
    if !had_non_nearby_unreachable
        && let Some(err) = last_refused.take()
    {
        sink.emit(ClientEvent::SessionRevoked(err));
        return ConnectOutcome::Failed;
    }
    if let Some(detail) = last_unreachable {
        return ConnectOutcome::Offline(detail);
    }
    if let Some(err) = last_refused {
        sink.emit(ClientEvent::SessionRevoked(err));
    }
    ConnectOutcome::Failed
}

pub(super) fn worker_loop(
    cmd_rx: mpsc::Receiver<ClientCommand>,
    wake_tx: SocketWakeSender,
    wake_rx: SocketWakeReceiver,
    mut sink: EventSink,
) {
    let mut session: Option<Session> = None;
    let mut session_gen: u64 = 0;
    let mut probe_gen: u64 = 0;
    let mut in_flight_thread_http = InFlightThreadHttp::default();
    let (internal_tx, internal_rx) = mpsc::channel::<WorkerInternal>();
    let mut local_server: Option<ManagedLocalServer> = None;
    let mut ssh_manager = SshTunnelManager::new();
    let mut active_ssh_target: Option<SshTunnelTarget> = None;
    let mut pending_connect_retry: Option<PendingConnectRetryState> = None;
    let connect_cfg = T3ConnectConfig::default();
    let relay_agent = make_relay_http_agent(12);
    let status_agent = make_relay_http_agent(3);
    let mut latest_cloud_client_token: Option<String> = None;
    let mut relay_dpop_cache: Option<CachedRelayDpopToken> = None;
    let mut next_cmd: Option<ClientCommand> = None;
    let mut next_internal: Option<WorkerInternal> = None;
    let mut consecutive_cmds: u8 = 0;

    loop {
        while let Some(internal) = next_internal.take().or_else(|| internal_rx.try_recv().ok()) {
            match internal {
                WorkerInternal::BetterRouteReady {
                    session_gen: ev_gen,
                    probe_gen: ev_probe,
                    route,
                } => {
                    if ev_gen != session_gen || ev_probe != probe_gen {
                        continue;
                    }
                    let Some(expected_env) = session.as_ref().map(|s| s.environment_id.clone())
                    else {
                        continue;
                    };
                    let route_id = route.route_id().to_owned();
                    let upgraded = match *route {
                        ConnectRouteTarget::Direct { cfg, is_nearby, .. } => {
                            try_direct_upgrade(cfg, is_nearby, &expected_env)
                        }
                        ConnectRouteTarget::T3Connect {
                            environment_id,
                            label,
                            account,
                            dpop_key,
                            cached_session,
                            direct_base_url: Some(direct_url),
                            ..
                        } => try_t3_connect_upgrade(
                            &relay_agent,
                            connect_cfg.clone(),
                            *account,
                            &mut latest_cloud_client_token,
                            dpop_key,
                            environment_id,
                            label,
                            cached_session.map(|b| *b),
                            Some(direct_url),
                            &mut relay_dpop_cache,
                            &sink,
                        ),
                        _ => continue,
                    };
                    if let RouteUpgradeOutcome::Ready(up) = upgraded
                        && let Some(s) = session.as_mut()
                    {
                        probe_gen = probe_gen.wrapping_add(1);
                        let upgraded_url = up.base_url.clone();
                        let via_t3 = up.via_t3_connect;
                        let paired_https = up.paired_over_https;
                        s.refused_route_ids.clear();
                        s.swap_transport_in_place(
                            up.agent,
                            up.base_url,
                            up.ws_base_url,
                            up.auth,
                            up.ws,
                            up.connection_method,
                            route_id.clone(),
                        );
                        sink.emit(ClientEvent::RouteUpgraded {
                            route_id: route_id.clone(),
                            base_url: upgraded_url,
                            via_t3_connect: via_t3,
                            paired_over_https: paired_https,
                        });
                        sink.emit(ClientEvent::RouteStatusUpdated {
                            active_route_id: Some(route_id),
                            refused_route_ids: Vec::new(),
                        });
                    }
                    continue;
                }
                WorkerInternal::ShellHttpFinished {
                    session_gen: ev_gen,
                    env_id,
                    result,
                } => {
                    if ev_gen != session_gen {
                        continue;
                    }
                    if let Some(s) = session.as_mut()
                        && s.environment_id == env_id
                    {
                        s.shell_http_in_flight = false;
                        match result {
                            Ok(snap) => {
                                let snap = *snap;
                                s.shell_sequence = snap.snapshot_sequence;
                                if snap.event_log_id.is_some() {
                                    s.shell_event_log_id = snap.event_log_id.clone();
                                }
                                s.shell_project_identities = snap
                                    .project_identities
                                    .clone()
                                    .map(|id| (snap.snapshot_sequence, id));
                                sink.emit(ClientEvent::ShellLoaded(snap));
                                if s.ws.is_some() && s.subscribe_shell_after_snapshot().is_err() {
                                    s.handle_ws_drop(&sink);
                                }
                            }
                            Err(HttpCallError::Unauthorized(_)) => {
                                // Drop the WS so reconnect triggers DPoP renewal or session revocation.
                                if s.ws.is_some() {
                                    s.abandon_socket();
                                    sink.emit(ClientEvent::WsStatus(false));
                                }
                            }
                            Err(_) => {
                                // HTTP shell reload failed while the WS is still open: fall back to
                                // a full WS snapshot instead of leaving the shell stream dead.
                                if s.ws.is_some() && s.subscribe_shell_full().is_err() {
                                    s.handle_ws_drop(&sink);
                                }
                            }
                        }
                    }
                    continue;
                }
                WorkerInternal::ThreadHttpFinished {
                    session_gen: ev_gen,
                    env_id,
                    thread_id,
                    result,
                } => {
                    if ev_gen != session_gen {
                        continue;
                    }
                    in_flight_thread_http.remove(&thread_id);
                    if let Some(s) = session.as_mut()
                        && s.environment_id == env_id
                    {
                        match result {
                            Ok(detail) => {
                                let seq = detail.snapshot_sequence;
                                sink.record_activity(
                                    &env_id,
                                    &thread_id,
                                    ThreadActivity::from_projection(&thread_id, &detail.projection),
                                );
                                let page =
                                    Arc::new(crate::protocol::CachedThreadPage::from_detail(&detail));
                                drop(detail);
                                let _ = upsert_cached_thread_page(
                                    &env_id,
                                    &thread_id,
                                    Arc::clone(&page),
                                    now_epoch_ms(),
                                    false,
                                );
                                sink.emit(ClientEvent::IdleThreadSnapshotCached {
                                    environment_id: env_id,
                                    thread_id: thread_id.clone(),
                                    page,
                                });
                                s.thread_sequences
                                    .entry(thread_id.clone())
                                    .and_modify(|cur| *cur = (*cur).max(seq))
                                    .or_insert(seq);
                                if s.subscribed_thread_id.as_deref() == Some(thread_id.as_str())
                                    && s.ws.is_some()
                                    && s.thread_sub_id.is_none()
                                    && s.subscribe_thread(&thread_id, Some(seq)).is_err()
                                {
                                    s.ws = None;
                                    s.schedule_reconnect();
                                }
                            }
                            Err(err) => {
                                sink.emit(ClientEvent::ThreadPrefetchFailed(thread_id.clone()));
                                if s.subscribed_thread_id.as_deref() == Some(thread_id.as_str())
                                    && s.thread_sub_id.is_none()
                                {
                                    if s.ws.is_some()
                                        && s.subscribe_thread(&thread_id, None).is_ok()
                                    {
                                        // Mirror Electron `boundedThreadSnapshotHttp.ts`: any HTTP error
                                        // leaves the initial snapshot to the live WebSocket subscription.
                                    } else {
                                        s.ws = None;
                                        if s.reconnect_at.is_none() {
                                            s.reconnect_at = Some(Instant::now());
                                        }
                                        sink.emit(ClientEvent::Error(format!(
                                            "Failed to load thread: {err}"
                                        )));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let cmd = if let Some(queued) = next_cmd.take() {
            Some(queued)
        } else if session.as_ref().and_then(|s| s.ws.as_ref()).is_some() {
            match cmd_rx.try_recv() {
                Ok(c) => Some(c),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        } else if !in_flight_thread_http.is_empty()
            || session.as_ref().is_some_and(|s| s.shell_http_in_flight)
        {
            match cmd_rx.recv_timeout(Duration::from_millis(20)) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else if let Some(next_due) = [
            pending_connect_retry.as_ref().map(|r| r.next_at),
            session.as_ref().and_then(|s| s.reconnect_at),
            session.as_ref().and_then(|s| s.renewal_retry_at),
        ]
        .into_iter()
        .flatten()
        .min()
        {
            let wait = next_due
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(120));
            if wait.is_zero() {
                match cmd_rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => break,
                }
            } else {
                match cmd_rx.recv_timeout(wait) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        } else {
            match cmd_rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        let handled_cmd = cmd.is_some();
        if let Some(cmd) = cmd {
            match cmd {
                ClientCommand::Connect(cfg) => {
                    reset_active_connection(
                        &mut session_gen,
                        &mut in_flight_thread_http,
                        &mut pending_connect_retry,
                        &mut active_ssh_target,
                        &mut ssh_manager,
                        &sink,
                    );
                    let retry_cfg = cfg.clone();
                    match connect_session(cfg, true, &sink) {
                        ConnectOutcome::Connected(s) => session = Some(*s),
                        ConnectOutcome::Offline(detail) => {
                            session = None;
                            let label = retry_cfg.base_url.clone();
                            pending_connect_retry = Some(PendingConnectRetryState::new(
                                PendingConnectRetry::Direct(retry_cfg),
                            ));
                            sink.emit(ClientEvent::ConnectionOffline { label, detail });
                        }
                        ConnectOutcome::Failed => session = None,
                    }
                }
                ClientCommand::CloudStartEmailSignIn {
                    email,
                    use_password,
                } => match clerk_start_email_sign_in(&connect_cfg, &email, use_password) {
                    Ok(step) => sink.emit(ClientEvent::CloudAuthStep(step)),
                    Err(err) => {
                        sink.emit(ClientEvent::CloudAuthStep(ClerkAuthStep::Idle));
                        sink.emit(ClientEvent::Error(err));
                    }
                },
                ClientCommand::CloudAttemptFirstFactor {
                    sign_in_id,
                    client_token,
                    email,
                    strategy,
                    secret,
                } => match clerk_attempt_first_factor(
                    &connect_cfg,
                    &sign_in_id,
                    &client_token,
                    &email,
                    &strategy,
                    &secret,
                ) {
                    Ok(ClerkFactorOutcome::Complete(acct)) => complete_cloud_sign_in(
                        acct,
                        &mut relay_dpop_cache,
                        &mut latest_cloud_client_token,
                        &sink,
                    ),
                    Ok(ClerkFactorOutcome::NeedsSecondFactor(step)) => {
                        sink.emit(ClientEvent::CloudAuthStep(step));
                    }
                    Err(err) => sink.emit(ClientEvent::Error(err)),
                },
                ClientCommand::CloudAttemptSecondFactor {
                    sign_in_id,
                    client_token,
                    email,
                    strategy,
                    code,
                } => match clerk_attempt_second_factor(
                    &connect_cfg,
                    &sign_in_id,
                    &client_token,
                    &email,
                    &strategy,
                    &code,
                ) {
                    Ok(acct) => complete_cloud_sign_in(
                        acct,
                        &mut relay_dpop_cache,
                        &mut latest_cloud_client_token,
                        &sink,
                    ),
                    Err(err) => sink.emit(ClientEvent::Error(err)),
                },
                ClientCommand::CloudResendEmailCode {
                    sign_in_id,
                    client_token,
                    email,
                    email_address_id,
                } => match clerk_prepare_email_code(
                    &connect_cfg,
                    &sign_in_id,
                    &client_token,
                    &email_address_id,
                ) {
                    Ok(updated_token) => {
                        sink.emit(ClientEvent::CloudAuthStep(
                            ClerkAuthStep::AwaitingEmailCode {
                                sign_in_id,
                                client_token: updated_token,
                                email: email.clone(),
                                email_address_id,
                            },
                        ));
                        sink.emit(ClientEvent::Notice(format!("Sent a fresh code to {email}")));
                    }
                    Err(err) => sink.emit(ClientEvent::Error(err)),
                },
                ClientCommand::CloudCancelAuth => {
                    sink.emit(ClientEvent::CloudAuthStep(ClerkAuthStep::Idle));
                }
                ClientCommand::CloudSignOut { mut account } => {
                    relay_dpop_cache = None;
                    probe_gen = probe_gen.wrapping_add(1);
                    if let Some(tok) = latest_cloud_client_token.take() {
                        account.client_token = tok;
                    }
                    let remote_err = clerk_sign_out(&connect_cfg, &account).err();
                    if session
                        .as_ref()
                        .is_some_and(|s| matches!(s.auth, SessionAuth::Dpop { .. }))
                    {
                        close_session(&mut session);
                        sink.emit(ClientEvent::Disconnected);
                    }
                    if let Some(s) = session.as_mut() {
                        s.routes
                            .retain(|r| !matches!(r, ConnectRouteTarget::T3Connect { .. }));
                    }
                    match pending_connect_retry.as_mut().map(|r| &mut r.kind) {
                        Some(PendingConnectRetry::T3Connect(_)) => {
                            pending_connect_retry = None;
                        }
                        Some(PendingConnectRetry::MultiRoute { routes, .. }) => {
                            routes.retain(|r| !matches!(r, ConnectRouteTarget::T3Connect { .. }));
                            if routes.is_empty() {
                                pending_connect_retry = None;
                            }
                        }
                        _ => {}
                    }
                    sink.emit(ClientEvent::CloudSignedOut);
                    if let Some(err) = remote_err {
                        sink.emit(ClientEvent::Notice(format!(
                            "Signed out locally, but remote session revocation could not be confirmed: {err}"
                        )));
                    }
                }
                ClientCommand::DropCloudSessions => {
                    relay_dpop_cache = None;
                    latest_cloud_client_token = None;
                    probe_gen = probe_gen.wrapping_add(1);
                    if session
                        .as_ref()
                        .is_some_and(|s| matches!(s.auth, SessionAuth::Dpop { .. }))
                    {
                        close_session(&mut session);
                        sink.emit(ClientEvent::Disconnected);
                    }
                    if let Some(s) = session.as_mut() {
                        s.routes
                            .retain(|r| !matches!(r, ConnectRouteTarget::T3Connect { .. }));
                    }
                    match pending_connect_retry.as_mut().map(|r| &mut r.kind) {
                        Some(PendingConnectRetry::T3Connect(_)) => {
                            pending_connect_retry = None;
                        }
                        Some(PendingConnectRetry::MultiRoute { routes, .. }) => {
                            routes.retain(|r| !matches!(r, ConnectRouteTarget::T3Connect { .. }));
                            if routes.is_empty() {
                                pending_connect_retry = None;
                            }
                        }
                        _ => {}
                    }
                }
                ClientCommand::CloudRefreshEnvironments {
                    mut account,
                    dpop_key,
                } => match mint_clerk_jwt_with_rotation(
                    &relay_agent,
                    &connect_cfg,
                    &mut account,
                    &mut latest_cloud_client_token,
                    &sink,
                ) {
                    Ok(clerk_jwt) => match relay_list_environments(
                        &relay_agent,
                        &connect_cfg.relay_url,
                        &clerk_jwt,
                    ) {
                        Ok(envs) => {
                            // Emit environment list immediately so UI and worker aren't blocked by offline hosts.
                            sink.emit(ClientEvent::CloudEnvironmentsLoaded(envs.clone()));
                            if !envs.is_empty()
                                && let Ok(dpop_tok) = obtain_relay_dpop_token(
                                    &relay_agent,
                                    &connect_cfg,
                                    &mut account,
                                    &mut latest_cloud_client_token,
                                    &dpop_key,
                                    &mut relay_dpop_cache,
                                    false,
                                    Some(&clerk_jwt),
                                    &sink,
                                )
                            {
                                // Probe environment health off the worker thread so offline hosts never stall startup or RPCs.
                                let probe_agent = status_agent.clone();
                                let relay_url = connect_cfg.relay_url.clone();
                                let sink = sink.clone();
                                thread::spawn(move || {
                                    let mut enriched = envs;
                                    let statuses: Vec<Option<String>> = thread::scope(|scope| {
                                        let handles: Vec<_> = enriched
                                            .iter()
                                            .map(|env| {
                                                let ag = &probe_agent;
                                                let url = relay_url.as_str();
                                                let tok = dpop_tok.as_str();
                                                let env_id = env.environment_id.as_str();
                                                let key = &dpop_key;
                                                scope.spawn(move || {
                                                    relay_check_environment_status(
                                                        ag, url, tok, env_id, key,
                                                    )
                                                })
                                            })
                                            .collect();
                                        handles
                                            .into_iter()
                                            .map(|h| h.join().ok().flatten())
                                            .collect()
                                    });
                                    for (env, status) in enriched.iter_mut().zip(statuses) {
                                        env.live_status = status;
                                    }
                                    sink.emit(ClientEvent::CloudEnvironmentsLoaded(enriched));
                                });
                            }
                        }
                        Err(err) => sink.emit(ClientEvent::CloudEnvironmentsLoadFailed(err)),
                    },
                    Err(err) => sink.emit(ClientEvent::CloudEnvironmentsLoadFailed(err)),
                },
                ClientCommand::ConnectT3ConnectEnvironment {
                    account,
                    dpop_key,
                    environment_id,
                    label,
                    cached_session,
                } => {
                    reset_active_connection(
                        &mut session_gen,
                        &mut in_flight_thread_http,
                        &mut pending_connect_retry,
                        &mut active_ssh_target,
                        &mut ssh_manager,
                        &sink,
                    );
                    let retry_account = (*account).clone();
                    let retry_key = Arc::clone(&dpop_key);
                    let retry_env_id = environment_id.clone();
                    let retry_label = label.clone();
                    let retry_cached = cached_session.as_deref().cloned();
                    match connect_t3_connect_session(
                        &relay_agent,
                        connect_cfg.clone(),
                        *account,
                        &mut latest_cloud_client_token,
                        dpop_key,
                        environment_id,
                        label,
                        cached_session.map(|c| *c),
                        &mut relay_dpop_cache,
                        false,
                        &sink,
                    ) {
                        ConnectOutcome::Connected(s) => session = Some(*s),
                        ConnectOutcome::Offline(detail) => {
                            session = None;
                            pending_connect_retry = Some(PendingConnectRetryState::new(
                                PendingConnectRetry::T3Connect(Box::new(PendingT3ConnectRetry {
                                    account: retry_account,
                                    dpop_key: retry_key,
                                    environment_id: retry_env_id,
                                    label: retry_label.clone(),
                                    cached_session: retry_cached,
                                })),
                            ));
                            sink.emit(ClientEvent::ConnectionOffline {
                                label: retry_label,
                                detail,
                            });
                        }
                        ConnectOutcome::Failed => session = None,
                    }
                }
                ClientCommand::FetchHostCloudLinkState => {
                    if let Some(s) = session.as_ref() {
                        let agent = s.agent.clone();
                        let base_url = s.base_url.clone();
                        let auth = s.auth.clone();
                        let sink = sink.clone();
                        thread::spawn(move || {
                            if let Ok(state) = fetch_host_cloud_link_state(&agent, &base_url, &auth)
                            {
                                sink.emit(ClientEvent::HostCloudLinkStateLoaded(state));
                            }
                        });
                    }
                }
                ClientCommand::LinkCurrentHostToT3Connect {
                    mut account,
                    dpop_key,
                    publish_activity,
                } => {
                    if let Some(s) = session.as_ref() {
                        match link_host_to_t3_connect(
                            &relay_agent,
                            &connect_cfg,
                            &mut account,
                            &mut latest_cloud_client_token,
                            &s.agent,
                            &s.base_url,
                            &s.environment_id,
                            &s.auth,
                            publish_activity,
                            &sink,
                        ) {
                            Ok(env_id) => {
                                sink.emit(ClientEvent::HostT3ConnectLinkFinished(Ok(env_id)));
                                if let Ok(st) =
                                    fetch_host_cloud_link_state(&s.agent, &s.base_url, &s.auth)
                                {
                                    sink.emit(ClientEvent::HostCloudLinkStateLoaded(st));
                                }
                                next_cmd = Some(ClientCommand::CloudRefreshEnvironments {
                                    account,
                                    dpop_key,
                                });
                            }
                            Err(err) => {
                                sink.emit(ClientEvent::HostT3ConnectLinkFinished(Err(err)));
                            }
                        }
                    } else {
                        sink.emit(ClientEvent::HostT3ConnectLinkFinished(Err(
                            "Connect to a host first to enable T3 Connect on it.".to_owned(),
                        )));
                    }
                }
                ClientCommand::DiscoverLocalServers => {
                    // Run filesystem scan + local HTTP probes off the worker thread so cold-start connect starts immediately.
                    let sink = sink.clone();
                    thread::spawn(move || {
                        sink.emit(ClientEvent::LocalServersDiscovered(discover_local_servers()));
                    });
                }
                ClientCommand::DiscoverSshHosts => {
                    let sink = sink.clone();
                    thread::spawn(move || {
                        sink.emit(ClientEvent::SshHostsDiscovered(discover_ssh_hosts(None)));
                    });
                }
                ClientCommand::ConnectSshEnvironment {
                    target,
                    auth_mode,
                    credential,
                    ssh_password,
                    expected_environment_id,
                } => {
                    pending_connect_retry = None;
                    active_ssh_target = None;
                    close_session(&mut session);
                    session_gen = session_gen.wrapping_add(1);
                    in_flight_thread_http.clear();
                    sink.emit(ClientEvent::Connecting(format!(
                        "Opening SSH tunnel to {}…",
                        target.destination()
                    )));
                    let params = SshConnectParams {
                        target: &target,
                        auth_mode,
                        credential: &credential,
                        ssh_password: ssh_password.as_deref(),
                        expected_environment_id: expected_environment_id.as_deref(),
                    };
                    match connect_via_ssh_tunnel(
                        &mut ssh_manager,
                        &mut active_ssh_target,
                        &params,
                        &sink,
                    ) {
                        ConnectOutcome::Connected(s) => session = Some(*s),
                        ConnectOutcome::Offline(detail) => {
                            let label = target.destination();
                            pending_connect_retry = Some(PendingConnectRetryState::new(
                                PendingConnectRetry::Ssh {
                                    target,
                                    auth_mode,
                                    credential,
                                    expected_environment_id,
                                },
                            ));
                            sink.emit(ClientEvent::ConnectionOffline { label, detail });
                        }
                        ConnectOutcome::Failed => {}
                    }
                }
                ClientCommand::SshForwardPort { remote_port } => {
                    match ssh_manager.add_port_forward(remote_port) {
                        Ok(info) => sink.emit(ClientEvent::SshTunnelUpdated(Some(info))),
                        Err(err) => sink.emit(ClientEvent::SshForwardFailed(err)),
                    }
                }
                ClientCommand::SshStopPortForward { remote_port } => {
                    match ssh_manager.remove_port_forward(remote_port) {
                        Ok(info) => sink.emit(ClientEvent::SshTunnelUpdated(info)),
                        Err(err) => sink.emit(ClientEvent::SshForwardFailed(err)),
                    }
                }
                ClientCommand::AttachDiscoveredLocalServer {
                    base_dir,
                    origin,
                    expected_environment_id,
                } => {
                    reset_active_connection(
                        &mut session_gen,
                        &mut in_flight_thread_http,
                        &mut pending_connect_retry,
                        &mut active_ssh_target,
                        &mut ssh_manager,
                        &sink,
                    );
                    sink.emit(ClientEvent::Connecting(format!("Attaching to {origin}…")));
                    match issue_token_for_existing_server(&base_dir) {
                        Ok(token) => {
                            let cfg = ConnectConfig {
                                base_url: origin,
                                credential: token,
                                auth_mode: AuthMode::BearerToken,
                                expected_environment_id: Some(expected_environment_id),
                                require_https: false,
                            };
                            session = match connect_session(cfg, false, &sink) {
                                ConnectOutcome::Connected(s) => Some(*s),
                                _ => None,
                            };
                        }
                        Err(err) => sink.emit(ClientEvent::Error(redact_sensitive_text(&err))),
                    }
                }
                ClientCommand::StopLocalServer => {
                    if let Some(mut srv) = local_server.take() {
                        srv.stop();
                    }
                    sink.emit(ClientEvent::LocalServerState {
                        running: false,
                        base_url: None,
                    });
                }
                command @ (ClientCommand::Disconnect | ClientCommand::CancelConnect) => {
                    let cancelled = matches!(command, ClientCommand::CancelConnect);
                    close_session(&mut session);
                    reset_active_connection(
                        &mut session_gen,
                        &mut in_flight_thread_http,
                        &mut pending_connect_retry,
                        &mut active_ssh_target,
                        &mut ssh_manager,
                        &sink,
                    );
                    sink.emit(ClientEvent::Disconnected);
                    if cancelled {
                        sink.emit(ClientEvent::ConnectCancelled);
                    }
                }
                ClientCommand::UseCloudToken(token) => latest_cloud_client_token = Some(token),
                ClientCommand::WakeProbe => {
                    if let Some(s) = session.as_mut() {
                        s.renewal_attempts = 0;
                        s.renewal_retry_at = None;
                        if s.ws.is_some() {
                            if s.send_server_probe(now_epoch_ms() as i64).is_err() {
                                s.abandon_socket();
                                sink.emit(ClientEvent::WsStatus(false));
                            }
                        } else {
                            // Already disconnected: cancel backoff and reconnect immediately on wake/online.
                            s.reconnect_attempts = 0;
                            s.reconnect_at = Some(Instant::now());
                        }
                    } else if let Some(retry) = pending_connect_retry.as_mut() {
                        // Cold-start offline target: retry immediately when Wi-Fi returns or user clicks Reconnect.
                        retry.attempts = 0;
                        retry.next_at = Instant::now();
                    }
                }
                ClientCommand::PrefetchIdleThreadSnapshots(thread_ids) => {
                    if let Some(s) = session.as_ref()
                        && !thread_ids.is_empty()
                    {
                        let mut to_fetch = Vec::new();
                        for tid in thread_ids {
                            if to_fetch.len() < 8 && in_flight_thread_http.insert_batch(tid.clone()) {
                                to_fetch.push(tid);
                            } else if !in_flight_thread_http.contains(&tid) {
                                sink.emit(ClientEvent::ThreadPrefetchFailed(tid));
                            }
                        }
                        if !to_fetch.is_empty() {
                            let agent = s.agent.clone();
                            let base_url = s.base_url.clone();
                            let auth = s.auth.clone();
                            let env_id = s.environment_id.clone();
                            let itx = internal_tx.clone();
                            let wake = wake_tx.clone();
                            let gen_id = session_gen;
                            thread::spawn(move || {
                                // Background HTTP-only `/bounded` fetches (never WS `subscribeThread`)
                                // so server viewer counts and provider sessions stay untouched.
                                // All cache/UI writes happen back on the worker loop after verifying
                                // `session_gen` so stale fetches never repopulate cleared state.
                                for tid in to_fetch {
                                    let result =
                                        fetch_thread(&agent, &base_url, &auth, &tid).map(Box::new);
                                    let _ = itx.send(WorkerInternal::ThreadHttpFinished {
                                        session_gen: gen_id,
                                        env_id: env_id.clone(),
                                        thread_id: tid,
                                        result,
                                    });
                                    wake.wake();
                                }
                            });
                        }
                    } else {
                        for tid in thread_ids {
                            sink.emit(ClientEvent::ThreadPrefetchFailed(tid));
                        }
                    }
                }
                ClientCommand::PrefetchThreadSnapshot(thread_id) => {
                    const MAX_IN_FLIGHT_HOVER_PREFETCHES: usize = 6;
                    if in_flight_thread_http.contains(&thread_id) {
                        // Already fetching this thread; let that completion notify the UI.
                    } else if let Some(s) = session.as_ref()
                        && in_flight_thread_http.direct_len() < MAX_IN_FLIGHT_HOVER_PREFETCHES
                    {
                        spawn_bounded_thread_http_fetch(
                            session_gen,
                            s,
                            thread_id,
                            &mut in_flight_thread_http,
                            true,
                            &internal_tx,
                            &wake_tx,
                        );
                    } else {
                        sink.emit(ClientEvent::ThreadPrefetchFailed(thread_id));
                    }
                }
                ClientCommand::ReloadThread(thread_id) => {
                    if let Some(s) = session.as_mut() {
                        s.thread_sequences.remove(&thread_id);
                        in_flight_thread_http.remove(&thread_id);
                        s.subscribed_thread_id = Some(thread_id.clone());
                        if let Some(old_id) = s.thread_sub_id.take() {
                            s.interrupt_stream(old_id);
                        }
                        spawn_bounded_thread_http_fetch(
                            session_gen,
                            s,
                            thread_id,
                            &mut in_flight_thread_http,
                            false,
                            &internal_tx,
                            &wake_tx,
                        );
                    }
                }
                ClientCommand::RefreshShell => {
                    let res = session
                        .as_ref()
                        .map(|s| fetch_shell(&s.agent, &s.base_url, &s.auth, s.shell_older_settled));
                    if let Some(res) = res
                        && let Some(snap) = handle_session_http_result(res, &mut session, &sink)
                    {
                        if let Some(s) = session.as_mut() {
                            s.shell_sequence = snap.snapshot_sequence;
                            if snap.event_log_id.is_some() {
                                s.shell_event_log_id = snap.event_log_id.clone();
                            }
                            s.shell_project_identities = snap
                                .project_identities
                                .clone()
                                .map(|id| (snap.snapshot_sequence, id));
                        }
                        sink.emit(ClientEvent::ShellLoaded(snap));
                    }
                }
                ClientCommand::LoadArchivedThreads => call_session_rpc(
                    &mut session,
                    ("arch", "orchestration.getArchivedShellSnapshot"),
                    json!({}),
                    Some(PendingRpc::ArchivedThreads),
                ),
                ClientCommand::LoadOlderSettledThreads {
                    before_settled_at,
                    before_thread_id,
                    project_ids,
                    limit,
                } => {
                    let limit = limit.clamp(1, 50);
                    let mut before = json!({ "settledAt": before_settled_at });
                    if let Some(tid) = before_thread_id.filter(|s| !s.is_empty()) {
                        before["threadId"] = json!(tid);
                    }
                    let mut payload = json!({
                        "before": before,
                        "limit": limit,
                        "compactShell": true,
                        "compactIds": true,
                    });
                    if let Some(pids) = project_ids.filter(|v| !v.is_empty()) {
                        payload["projectIds"] = json!(pids);
                    }
                    request(
                        session.as_mut(),
                        ("settled", "orchestration.getOlderSettledThreads"),
                        payload,
                        PendingRpc::OlderSettledThreads { limit },
                        &sink,
                    );
                }
                ClientCommand::SearchThread {
                    request_id,
                    thread_id,
                    query,
                    index,
                    offset,
                    dark,
                } => {
                    let mut payload = json!({
                        "threadId": thread_id,
                        "query": query,
                        "theme": if dark { "dark" } else { "light" },
                    });
                    if let Some(i) = index {
                        payload["index"] = json!(i);
                    }
                    if let Some(off) = offset {
                        payload["offset"] = json!(off);
                    }
                    request(
                        session.as_mut(),
                        ("find", "orchestration.searchThread"),
                        payload,
                        PendingRpc::SearchThread {
                            request_id,
                            thread_id,
                            query,
                        },
                        &sink,
                    );
                }
                ClientCommand::RefreshProviders => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "refresh",
                            "server.refreshProviders",
                            json!({}),
                            Some(PendingRpc::Toast("Refreshed providers".to_owned())),
                        );
                        if s.config_sub_id.is_none() {
                            let _ = s.call_rpc(
                                "cfg",
                                "server.getConfig",
                                json!({}),
                                Some(PendingRpc::ServerGetConfig),
                            );
                        }
                    }
                }
                ClientCommand::RefreshServerConfig => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "cfg",
                            "server.getConfig",
                            json!({}),
                            Some(PendingRpc::ServerGetConfig),
                        );
                    }
                }
                ClientCommand::RefreshProviderWorkspaceSnapshot {
                    instance_id,
                    cwd,
                    fresh,
                    token,
                } => {
                    let mut sent = false;
                    let env_id = session
                        .as_ref()
                        .map(|s| s.environment_id.clone())
                        .unwrap_or_default();
                    if let Some(s) = session.as_mut() {
                        let mut payload = json!({
                            "instanceId": instance_id,
                            "cwd": cwd,
                            "workspaceSnapshotsOnDemand": true,
                        });
                        if fresh {
                            payload["fresh"] = Value::Bool(true);
                        }
                        sent = s
                            .call_rpc(
                                "ws-snap",
                                "server.refreshProviders",
                                payload,
                                Some(PendingRpc::RefreshProviderWorkspaceSnapshot {
                                    environment_id: s.environment_id.clone(),
                                    instance_id: instance_id.clone(),
                                    cwd: cwd.clone(),
                                    fresh,
                                    token,
                                }),
                            )
                            .is_ok();
                    }
                    if !sent {
                        sink.emit(ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                            environment_id: env_id,
                            instance_id,
                            cwd,
                            fresh,
                            token,
                            snapshot: None,
                            failed: true,
                        });
                    }
                }
                cmd @ (ClientCommand::SelectThread(_)
                | ClientCommand::SelectThreadWithCursor { .. }) => {
                    let (thread_id, after_sequence) = match cmd {
                        ClientCommand::SelectThread(thread_id) => (thread_id, None),
                        ClientCommand::SelectThreadWithCursor {
                            thread_id,
                            after_sequence,
                        } => (thread_id, after_sequence),
                        _ => unreachable!(),
                    };
                    if let Some(s) = session.as_mut() {
                        // Selecting a background-launched thread promotes it to the primary stream;
                        // drop its implicit background side subscription so it doesn't receive
                        // duplicate live deltas or keep streaming after switching away.
                        if s.background_launch_side_threads.remove(&thread_id) {
                            s.unsubscribe_side_thread(&thread_id);
                        }
                        s.subscribed_thread_id = Some(thread_id.clone());
                        if let Some(seq) = after_sequence {
                            // Resume incrementally only when `AppState` explicitly holds a
                            // hydrated timeline up to `seq`.
                            s.thread_sequences.insert(thread_id.clone(), seq);
                            if s.ws.is_none() || s.subscribe_thread(&thread_id, Some(seq)).is_err()
                            {
                                load_and_subscribe_thread_inner(
                                    s,
                                    &thread_id,
                                    Some(seq),
                                    Some((
                                        &relay_agent,
                                        &mut latest_cloud_client_token,
                                        &mut relay_dpop_cache,
                                    )),
                                    &sink,
                                    false,
                                );
                            }
                        } else {
                            // Cold open or post-eviction reload: `AppState` holds no local
                            // timeline for this thread, so forget any stale worker sequence and
                            // fetch a fresh gzip-compressed HTTP `/bounded` snapshot (deduplicating
                            // against any in-flight prefetch), then attach WS with `afterSequence`.
                            s.thread_sequences.remove(&thread_id);
                            if let Some(old_id) = s.thread_sub_id.take() {
                                s.interrupt_stream(old_id);
                            }
                            spawn_bounded_thread_http_fetch(
                                session_gen,
                                s,
                                thread_id,
                                &mut in_flight_thread_http,
                                false,
                                &internal_tx,
                                &wake_tx,
                            );
                        }
                    }
                }
                ClientCommand::LaunchThread(req) => {
                    let LaunchThreadRequest {
                        thread_id,
                        reuse_existing_thread,
                        project_id,
                        title,
                        generate_title,
                        model_selection,
                        runtime_mode,
                        interaction_mode,
                        use_worktree,
                        worktree_base_ref,
                        group,
                        initial_prompt,
                        initial_message_id,
                        attachments,
                        context_threads,
                        link_pr,
                        background,
                    } = *req;
                    let strategy = build_launch_workspace_strategy(
                        use_worktree,
                        worktree_base_ref.as_deref(),
                    );
                    let mut payload = json!({
                        "commandId": Uuid::new_v4().to_string(),
                        "creationSource": "web",
                        "projectId": project_id,
                        "title": title,
                        "modelSelection": model_selection.to_wire_json(),
                        "runtimeMode": runtime_mode,
                        "interactionMode": interaction_mode,
                        "workspaceStrategy": strategy,
                    });
                    if let Some(obj) = payload.as_object_mut() {
                        if let Some(tid) = thread_id.as_ref().filter(|t| !t.trim().is_empty()) {
                            obj.insert("threadId".to_owned(), Value::String(tid.clone()));
                        }
                        if reuse_existing_thread {
                            obj.insert("reuseExistingThread".to_owned(), Value::Bool(true));
                        }
                        if generate_title {
                            obj.insert("generateTitle".to_owned(), Value::Bool(true));
                        }
                        if let Some(grp) = group
                            && !grp.id.trim().is_empty()
                            && !grp.name.trim().is_empty()
                        {
                            obj.insert(
                                "group".to_owned(),
                                json!({ "id": grp.id, "name": grp.name }),
                            );
                        }
                        let wire_attachments: Vec<Value> = attachments
                            .iter()
                            .map(ChatAttachmentSummary::to_wire_json)
                            .collect();
                        let has_prompt = initial_prompt
                            .as_deref()
                            .is_some_and(|p| !p.trim().is_empty());
                        if has_prompt || !wire_attachments.is_empty() || !context_threads.is_empty()
                        {
                            let (final_text, context_records) = build_message_with_context_threads(
                                initial_prompt.unwrap_or_default(),
                                context_threads,
                            );
                            let msg_id = initial_message_id
                                .filter(|m| !m.trim().is_empty())
                                .unwrap_or_else(|| Uuid::new_v4().to_string());
                            let mut init_msg = json!({
                                "messageId": msg_id,
                                "text": final_text,
                                "attachments": wire_attachments,
                            });
                            if !context_records.is_empty() {
                                init_msg["context"] = json!({
                                    "version": 1,
                                    "records": context_records,
                                });
                            }
                            obj.insert("initialMessage".to_owned(), init_msg);
                        }
                    }
                    send_or_hand_back(
                        session.as_mut(),
                        ("launch", "orchestration.launchThread"),
                        payload,
                        PendingRpc::LaunchThread {
                            requested_thread_id: thread_id,
                            link_pr: link_pr.map(Box::new),
                            background,
                        },
                        &sink,
                    );
                }
                ClientCommand::SendMessage {
                    thread_id,
                    message_id,
                    draft,
                    model_selection,
                    title_seed,
                    dispatch_mode,
                    target_run_id,
                } => {
                    let wire_attachments: Vec<Value> = draft
                        .attachments
                        .iter()
                        .map(ChatAttachmentSummary::to_wire_json)
                        .collect();
                    let msg_id = if message_id.is_empty() {
                        Uuid::new_v4().to_string()
                    } else {
                        message_id
                    };
                    let (final_text, context_records) = build_message_with_context_threads(
                        draft.text.clone(),
                        draft.context_threads.clone(),
                    );
                    let wire_dispatch_mode = match dispatch_mode.as_deref() {
                        Some("queue") => json!({
                            "type": "queue_after_active",
                            "explicitQueue": true,
                        }),
                        Some("steer") => {
                            if let Some(ref trid) = target_run_id
                                && !trid.is_empty()
                            {
                                json!({
                                    "type": "steer_active",
                                    "targetRunId": trid,
                                })
                            } else {
                                json!({ "type": "start_immediately" })
                            }
                        }
                        _ => json!({ "type": "start_immediately" }),
                    };
                    let mut cmd = json!({
                        "type": "message.dispatch",
                        "createdBy": "user",
                        "creationSource": "web",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": thread_id,
                        "messageId": msg_id,
                        "text": final_text,
                        "attachments": wire_attachments,
                        "dispatchMode": wire_dispatch_mode,
                    });
                    if !context_records.is_empty() {
                        cmd["context"] = json!({
                            "version": 1,
                            "records": context_records,
                        });
                    }
                    insert_non_empty_str(&mut cmd, "titleSeed", title_seed);
                    if draft.fresh_context {
                        cmd["freshContext"] = Value::Bool(true);
                    } else if dispatch_mode.as_deref() != Some("queue") {
                        cmd["deliveryIntent"] = json!("steer");
                    }
                    if let Some(ms) = model_selection
                        && !ms.model.is_empty()
                    {
                        cmd["modelSelection"] = ms.to_wire_json();
                    }
                    send_or_hand_back(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        cmd,
                        PendingRpc::SendMessage {
                            thread_id,
                            message_id: msg_id,
                            draft,
                        },
                        &sink,
                    );
                }
                ClientCommand::ChangeQueue { thread_id, change } => {
                    let mut command = match change.as_ref() {
                        QueueChange::Start(run) => {
                            json!({ "type": "queued-run.start", "runId": run.run_id })
                        }
                        QueueChange::Cancel(run) => {
                            json!({ "type": "queued-run.cancel", "runId": run.run_id })
                        }
                        QueueChange::Steer { run, target_run_id } => json!({
                            "type": "queued-message.promote-to-steer",
                            "queuedRunId": run.run_id,
                            "targetRunId": target_run_id,
                        }),
                        QueueChange::Resume => json!({ "type": "queue.resume" }),
                    };
                    command["commandId"] = json!(Uuid::new_v4().to_string());
                    command["threadId"] = json!(thread_id);
                    send_or_hand_back(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        command,
                        PendingRpc::ChangeQueue { thread_id, change },
                        &sink,
                    );
                }
                ClientCommand::EditQueuedRun {
                    thread_id,
                    previous,
                    draft,
                } => {
                    let wire_attachments: Vec<Value> = draft
                        .attachments
                        .iter()
                        .map(ChatAttachmentSummary::to_wire_json)
                        .collect();
                    let (text, records) = lift_line_notes(&draft.text);
                    let mut edit = json!({
                        "type": "queued-run.edit",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": thread_id,
                        "runId": previous.run_id,
                        "text": text,
                        "attachments": wire_attachments,
                    });
                    if !records.is_empty() {
                        edit["context"] = json!({ "version": 1, "records": records });
                    }
                    send_or_hand_back(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        edit,
                        PendingRpc::EditQueuedRun {
                            thread_id,
                            previous,
                            draft,
                        },
                        &sink,
                    );
                }
                ClientCommand::SubscribeWorktreeSetup { thread_id } => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.subscribe_worktree_setup(&thread_id);
                    }
                }
                ClientCommand::UnsubscribeWorktreeSetup => {
                    if let Some(s) = session.as_mut() {
                        s.unsubscribe_worktree_setup();
                    }
                }
                ClientCommand::SubscribePromptSuggestion { thread_id } => {
                    if let Some(s) = session.as_mut() {
                        match thread_id {
                            Some(tid) => {
                                let _ = s.subscribe_prompt_suggestion(&tid);
                            }
                            None => s.unsubscribe_prompt_suggestion(),
                        }
                    }
                }
                ClientCommand::CancelWorktreeSetup { thread_id } => call_session_rpc(
                    &mut session,
                    ("wt-cancel", "worktreeSetup.cancel"),
                    json!({ "threadId": thread_id }),
                    None,
                ),
                ClientCommand::RetryPreparedRun { thread_id, run_id } => {
                    if let Some(s) = session.as_mut() {
                        let command = json!({
                            "type": "prepared-run.retry",
                            "commandId": Uuid::new_v4().to_string(),
                            "threadId": thread_id,
                            "runId": run_id,
                        });
                        let _ = s.dispatch_command(command, None);
                    }
                }
                ClientCommand::UploadAttachment {
                    local_id,
                    kind,
                    name,
                    mime_type,
                    bytes,
                } => {
                    if let Some(s) = session.as_mut() {
                        let mut payload = json!({
                            "name": name,
                            "mimeType": mime_type,
                            "sizeBytes": bytes.len(),
                        });
                        if kind == "file" {
                            payload["type"] = json!("file");
                        }
                        if let Err(err) = s.call_rpc(
                            "att-up",
                            "attachments.createUploadUrl",
                            payload,
                            Some(PendingRpc::CreateAttachmentUploadUrl {
                                local_id: local_id.clone(),
                                mime_type,
                                bytes,
                            }),
                        ) {
                            sink.emit(ClientEvent::AttachmentUploadFailed {
                                local_id,
                                error: redact_sensitive_text(&err),
                            });
                        }
                    } else {
                        sink.emit(ClientEvent::AttachmentUploadFailed {
                            local_id,
                            error: "Not connected to a server.".to_owned(),
                        });
                    }
                }
                ClientCommand::DeletePendingAttachment(attachment_id) => call_session_rpc(
                    &mut session,
                    ("att-del", "attachments.delete"),
                    json!({ "attachmentId": attachment_id }),
                    None,
                ),
                ClientCommand::FetchAssetImage {
                    cache_key,
                    resource,
                } => {
                    let res = match session.as_mut() {
                        Some(s) => s.call_rpc(
                            "asset-url",
                            "assets.createUrl",
                            json!({ "resource": resource }),
                            Some(PendingRpc::CreateAssetUrl {
                                cache_key: cache_key.clone(),
                            }),
                        ),
                        None => Err("Not connected to a server.".to_owned()),
                    };
                    if let Err(error) = res {
                        sink.emit(ClientEvent::AssetImageFailed { cache_key, error });
                    }
                }
                ClientCommand::FetchAssetHtml {
                    attachment_id,
                    file_name,
                } => {
                    let res = match session.as_mut() {
                        Some(s) => s.call_rpc(
                            "asset-html",
                            "assets.createUrl",
                            json!({
                                "resource": {
                                    "_tag": "attachment",
                                    "attachmentId": attachment_id,
                                    "fileName": file_name,
                                    "mimeType": "text/html",
                                    "disposition": "inline",
                                }
                            }),
                            Some(PendingRpc::CreateAssetHtmlUrl {
                                attachment_id: attachment_id.clone(),
                            }),
                        ),
                        None => Err("Not connected to a server.".to_owned()),
                    };
                    if let Err(error) = res {
                        sink.emit(ClientEvent::AssetHtmlFailed {
                            attachment_id,
                            error,
                        });
                    }
                }
                ClientCommand::StopThread(thread_id) => {
                    if let Some(s) = session.as_mut()
                        && let Err(err) =
                            s.dispatch_thread_cmd("thread.stop", &thread_id, json!({}), None)
                    {
                        sink.emit(ClientEvent::Error(err));
                    }
                }
                ClientCommand::InterruptRun { thread_id, run_id } => {
                    if let Some(s) = session.as_mut()
                        && let Err(err) = s.dispatch_thread_cmd(
                            "run.interrupt",
                            &thread_id,
                            json!({ "runId": run_id, "holdQueue": true }),
                            None,
                        )
                    {
                        sink.emit(ClientEvent::Error(err));
                    }
                }
                ClientCommand::ForceStopThread { thread_id, run_id } => {
                    let mut input = json!({ "threadId": &thread_id });
                    if let Some(run_id) = run_id {
                        input["runId"] = run_id.into();
                    }
                    request(
                        session.as_mut(),
                        ("stop", "orchestration.forceStopThread"),
                        input,
                        PendingRpc::ForceStop { thread_id },
                        &sink,
                    );
                }
                ClientCommand::StopSubagent {
                    thread_id,
                    run_id,
                    subagent_id,
                    best_effort,
                } => {
                    if let Some(s) = session.as_mut() {
                        let cmd = json!({
                            "type": "subagent.stop",
                            "commandId": Uuid::new_v4().to_string(),
                            "threadId": thread_id,
                            "runId": run_id,
                            "subagentId": subagent_id,
                        });
                        if let Err(err) = s.call_rpc(
                            "cmd",
                            "orchestration.dispatchCommand",
                            cmd,
                            best_effort.then_some(PendingRpc::SilentCommand),
                        ) && !best_effort
                        {
                            sink.emit(ClientEvent::Error(err));
                        }
                    }
                }
                ClientCommand::SetThreadModel {
                    thread_id,
                    model_selection,
                } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.model-selection.set",
                    &thread_id,
                    json!({ "modelSelection": model_selection.to_wire_json() }),
                    None,
                ),
                ClientCommand::SetThreadRuntimeMode {
                    thread_id,
                    runtime_mode,
                } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.runtime-mode.set",
                    &thread_id,
                    json!({ "runtimeMode": runtime_mode }),
                    None,
                ),
                ClientCommand::SetThreadInteractionMode {
                    thread_id,
                    interaction_mode,
                } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.interaction-mode.set",
                    &thread_id,
                    json!({ "interactionMode": interaction_mode }),
                    None,
                ),
                ClientCommand::RenameThread { thread_id, title } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.metadata.update",
                    &thread_id,
                    json!({ "title": title }),
                    Some("Thread renamed"),
                ),
                ClientCommand::RegenerateThreadTitle {
                    command_id,
                    thread_id,
                } => {
                    let payload = json!({
                        "type": "thread.metadata.update",
                        "commandId": command_id,
                        "threadId": thread_id,
                        "regenerateTitle": true,
                    });
                    let dispatched = session.as_mut().map(|s| {
                        s.call_rpc(
                            "cmd",
                            "orchestration.dispatchCommand",
                            payload,
                            Some(PendingRpc::RegenerateThreadTitle {
                                thread_id: thread_id.clone(),
                                command_id: command_id.clone(),
                            }),
                        )
                    });
                    match dispatched {
                        Some(Ok(_)) => {}
                        Some(Err(err)) => sink.emit(ClientEvent::ThreadTitleRegenerationFailed {
                            thread_id,
                            command_id,
                            error: err,
                        }),
                        None => sink.emit(ClientEvent::ThreadTitleRegenerationFailed {
                            thread_id,
                            command_id,
                            error: "Could not reach the server to regenerate the title.".to_owned(),
                        }),
                    }
                }
                ClientCommand::SetThreadPinned {
                    thread_id,
                    pinned,
                    order_key,
                } => {
                    let kind = if pinned { "thread.pin" } else { "thread.unpin" };
                    let extra = match order_key.filter(|_| pinned) {
                        Some(key) => json!({ "orderKey": key }),
                        None => json!({}),
                    };
                    dispatch_session_thread_cmd(&mut session, kind, &thread_id, extra, None);
                }
                ClientCommand::ReorderPinnedThread {
                    thread_id,
                    order_key,
                } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.pin.reorder",
                    &thread_id,
                    json!({ "orderKey": order_key }),
                    None,
                ),
                ClientCommand::ReorderActiveThread {
                    thread_id,
                    order_key,
                } => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.active.reorder",
                    &thread_id,
                    json!({ "orderKey": order_key }),
                    None,
                ),
                ClientCommand::ChangeThread {
                    command_id,
                    thread_id,
                    change,
                } => {
                    // The app keeps it, and sends it again on the next connection.
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "cmd",
                            "orchestration.dispatchCommand",
                            change.to_wire(&command_id, &thread_id),
                            Some(PendingRpc::ThreadChange { command_id }),
                        );
                    }
                }
                ClientCommand::DeleteThread(thread_id) => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.delete",
                    &thread_id,
                    json!({}),
                    Some("Thread deleted"),
                ),
                ClientCommand::DeleteThreadIfUnused(thread_id) => dispatch_session_thread_cmd(
                    &mut session,
                    "thread.delete",
                    &thread_id,
                    json!({ "onlyIfUnused": true }),
                    None,
                ),
                ClientCommand::SetThreadGroup { thread_id, group } => {
                    let group_val = match group {
                        Some(g) if !g.id.trim().is_empty() && !g.name.trim().is_empty() => {
                            json!({ "id": g.id, "name": g.name })
                        }
                        _ => Value::Null,
                    };
                    dispatch_session_thread_cmd(
                        &mut session,
                        "thread.group.set",
                        &thread_id,
                        json!({ "group": group_val }),
                        None,
                    );
                }
                ClientCommand::ForkThread {
                    source_thread_id,
                    target_thread_id,
                    title,
                    select_after,
                    for_pr,
                    worktree_on_first_send,
                    prefill,
                } => {
                    if let Some(s) = session.as_mut() {
                        let target_id = target_thread_id
                            .filter(|id| !id.trim().is_empty())
                            .unwrap_or_else(|| format!("thread-{}", Uuid::new_v4()));
                        let mut cmd = json!({
                            "type": "thread.fork",
                            "createdBy": "user",
                            "creationSource": "web",
                            "commandId": Uuid::new_v4().to_string(),
                            "sourceThreadId": source_thread_id,
                            "targetThreadId": target_id,
                            "sourcePoint": { "type": "latest_stable" },
                        });
                        insert_non_empty_str(&mut cmd, "title", title);
                        if let Err(err) = s.call_rpc(
                            "fork-thr",
                            "orchestration.dispatchCommand",
                            cmd,
                            Some(PendingRpc::ForkThread {
                                source_thread_id: source_thread_id.clone(),
                                target_thread_id: target_id,
                                select_after,
                                for_pr: for_pr.clone(),
                                worktree_on_first_send,
                                prefill: prefill.clone(),
                            }),
                        ) {
                            sink.emit(ClientEvent::ThreadForkFailed {
                                source_thread_id,
                                for_pr,
                                prefill,
                                error: err,
                            });
                        }
                    }
                }
                ClientCommand::StartSideChat {
                    source_thread_id,
                    title,
                    initial_prompt,
                    from_composer,
                    model_selection,
                    runtime_mode,
                } => {
                    let target_id = format!("thread-{}", Uuid::new_v4());
                    // Matches Electron `useSideChat.ts`: fork with `"Side chat"` title,
                    // `sourcePoint: { type: "latest_stable" }`, and `sideChat: true`.
                    let fork_cmd = json!({
                        "type": "thread.fork",
                        "createdBy": "user",
                        "creationSource": "web",
                        "commandId": Uuid::new_v4().to_string(),
                        "sourceThreadId": source_thread_id,
                        "targetThreadId": target_id,
                        "sourcePoint": { "type": "latest_stable" },
                        "title": title,
                        "sideChat": true,
                    });
                    send_or_hand_back(
                        session.as_mut(),
                        ("fork", "orchestration.dispatchCommand"),
                        fork_cmd,
                        PendingRpc::ForkSideChat {
                            source_thread_id,
                            target_thread_id: target_id,
                            title,
                            initial_prompt,
                            from_composer,
                            model_selection,
                            runtime_mode,
                        },
                        &sink,
                    );
                }
                ClientCommand::SubscribeSideThread {
                    thread_id,
                    after_sequence,
                } => {
                    if let Some(s) = session.as_mut() {
                        s.background_launch_side_threads.remove(&thread_id);
                        load_and_subscribe_thread_inner(
                            s,
                            &thread_id,
                            after_sequence,
                            Some((
                                &relay_agent,
                                &mut latest_cloud_client_token,
                                &mut relay_dpop_cache,
                            )),
                            &sink,
                            true,
                        );
                    }
                }
                ClientCommand::UnsubscribeSideThread(thread_id) => {
                    if let Some(s) = session.as_mut() {
                        s.unsubscribe_side_thread(&thread_id);
                    }
                }
                ClientCommand::RespondRuntime { key, response } => {
                    let mut command = json!({
                        "type": "runtime-request.respond",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": key.thread_id,
                        "requestId": key.request_id,
                        "createdBy": "user",
                        "creationSource": "web",
                    });
                    match response {
                        super::RuntimeResponse::Decision(decision) => {
                            command["decision"] = json!(decision)
                        }
                        super::RuntimeResponse::Answers {
                            answers,
                            model_selection,
                        } => {
                            command["answers"] = json!(answers);
                            if let Some(ms) = model_selection
                                && !ms.model.trim().is_empty()
                            {
                                command["modelSelection"] = json!(ms);
                            }
                        }
                    }
                    answer_request(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        command,
                        key,
                        &sink,
                    );
                }
                ClientCommand::RollbackCheckpoint {
                    thread_id,
                    scope_id,
                    checkpoint_id,
                    restore_files,
                } => {
                    let sent = session
                        .as_mut()
                        .ok_or_else(|| "No active session".to_owned())
                        .and_then(|s| {
                            s.dispatch_command(
                                rollback_command(
                                    &thread_id,
                                    &scope_id,
                                    &checkpoint_id,
                                    restore_files,
                                ),
                                Some("Checkpoint rollback requested".to_owned()),
                            )
                        });
                    if let Err(error) = sent {
                        sink.emit(ClientEvent::Error(redact_sensitive_text(&format!(
                            "Could not roll back. {error}"
                        ))));
                    }
                }
                ClientCommand::DismissUserInput { key } => {
                    let command = json!({
                        "type": "thread.user-input.dismiss",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": key.thread_id,
                        "requestId": key.request_id,
                    });
                    answer_request(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        command,
                        key,
                        &sink,
                    );
                }
                ClientCommand::WatchCommandOutput { thread_id, item_id } => {
                    if let Some(s) = session.as_mut() {
                        s.watch_command(thread_id, item_id);
                    }
                }
                ClientCommand::UnwatchCommandOutput { item_id } => {
                    if let Some(s) = session.as_mut() {
                        s.unwatch_command(&item_id);
                    }
                }
                ClientCommand::LoadTurnItem { thread_id, item_id } => request(
                    session.as_mut(),
                    ("item", "orchestration.getTurnItem"),
                    json!({ "threadId": thread_id, "itemId": &item_id }),
                    PendingRpc::GetTurnItem { item_id },
                    &sink,
                ),
                ClientCommand::LoadThreadDiff { thread_id, scope, cwd, last_turn } => {
                    if let Err(error) =
                        load_thread_diff(session.as_mut(), &thread_id, &scope, cwd, last_turn)
                    {
                        sink.emit(match scope {
                            DiffScope::All => ClientEvent::ThreadDiffFailed { thread_id, error },
                            scope => ClientEvent::ScopedDiffFinished {
                                thread_id,
                                scope,
                                result: Err(error),
                            },
                        });
                    }
                }
                ClientCommand::LoadBranchCommits { cwd } => {
                    let sent = session.as_mut().is_some_and(|s| {
                        s.call_rpc(
                            "commits",
                            "review.getBranchCommits",
                            json!({ "cwd": &cwd }),
                            Some(PendingRpc::BranchCommits { cwd: cwd.clone() }),
                        )
                        .is_ok()
                    });
                    if !sent {
                        sink.emit(ClientEvent::BranchCommitsFinished {
                            cwd,
                            result: Err("Couldn’t reach the server to list the commits.".to_owned()),
                        });
                    }
                }
                ClientCommand::EnsureScratchProject { request_id } => {
                    let sent = session.as_mut().is_some_and(|s| {
                        s.call_rpc(
                            "scratch",
                            "projects.ensureScratch",
                            json!({}),
                            Some(PendingRpc::EnsureScratchProject {
                                request_id: request_id.clone(),
                            }),
                        )
                        .is_ok()
                    });
                    if !sent {
                        sink.emit(ClientEvent::ScratchProjectResolved {
                            request_id,
                            result: Err(
                                "Could not reach the server to open a scratch folder.".into(),
                            ),
                        });
                    }
                }
                ClientCommand::CreateProject {
                    project_id,
                    title,
                    workspace_root,
                    create_workspace_root_if_missing,
                } => {
                    if let Some(s) = session.as_mut() {
                        let mut payload = json!({
                            "type": "project.create",
                            "commandId": Uuid::new_v4().to_string(),
                            "projectId": project_id,
                            "title": title,
                            "workspaceRoot": workspace_root,
                        });
                        if create_workspace_root_if_missing {
                            payload["createWorkspaceRootIfMissing"] = Value::Bool(true);
                        }
                        let _ = s.call_rpc(
                            "proj",
                            "projects.mutate",
                            payload,
                            Some(PendingRpc::ProjectCreated {
                                project_id,
                                title,
                                workspace_root,
                            }),
                        );
                    } else {
                        sink.emit(ClientEvent::ProjectCreated {
                            project_id,
                            title,
                            workspace_root,
                            result: Err("Not connected to server.".into()),
                        });
                    }
                }
                ClientCommand::DiscoverSourceControl => call_session_rpc(
                    &mut session,
                    ("sc-disc", "server.discoverSourceControl"),
                    json!({}),
                    Some(PendingRpc::DiscoverSourceControl),
                ),
                ClientCommand::BrowseFilesystem {
                    request_id,
                    partial_path,
                    cwd,
                } => {
                    if let Some(s) = session.as_mut() {
                        let mut payload = json!({ "partialPath": partial_path });
                        insert_non_empty_str(&mut payload, "cwd", cwd);
                        let _ = s.call_rpc(
                            "fs-browse",
                            "filesystem.browse",
                            payload,
                            Some(PendingRpc::BrowseFilesystem { request_id }),
                        );
                    } else {
                        sink.emit(ClientEvent::FilesystemBrowsed {
                            request_id,
                            result: Err(crate::protocol::FilesystemBrowseErrorInfo {
                                failure: None,
                                path_missing: false,
                                message: "Not connected to server.".into(),
                            }),
                        });
                    }
                }
                ClientCommand::CreateNewProject {
                    request_id,
                    name,
                    publish_provider,
                    publish_owner,
                } => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "proj-new",
                            "projects.createNew",
                            json!({ "name": name }),
                            Some(PendingRpc::CreateNewProject {
                                request_id,
                                name,
                                publish_provider,
                                publish_owner,
                            }),
                        );
                    } else {
                        sink.emit(ClientEvent::NewProjectCreated {
                            request_id,
                            name,
                            publish_provider,
                            publish_owner,
                            result: Err("Not connected to server.".into()),
                        });
                    }
                }
                ClientCommand::PublishSourceControlRepository {
                    cwd,
                    provider,
                    repository,
                    visibility,
                } => call_session_rpc(
                    &mut session,
                    ("sc-pub", "sourceControl.publishRepository"),
                    json!({
                        "cwd": cwd,
                        "provider": provider,
                        "repository": repository,
                        "visibility": visibility,
                    }),
                    Some(PendingRpc::PublishSourceControlRepository { provider }),
                ),
                ClientCommand::LookupSourceControlRepository {
                    request_id,
                    provider,
                    repository,
                } => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "sc-lookup",
                            "sourceControl.lookupRepository",
                            json!({
                                "provider": provider,
                                "repository": repository,
                            }),
                            Some(PendingRpc::LookupSourceControlRepository {
                                request_id,
                                provider,
                            }),
                        );
                    } else {
                        sink.emit(ClientEvent::RepositoryLookedUp {
                            request_id,
                            provider,
                            result: Err("Not connected to server.".into()),
                        });
                    }
                }
                ClientCommand::StartProjectClone {
                    request_id,
                    project_id,
                    title,
                    created_at,
                    remote_url,
                    destination_path,
                } => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.call_rpc(
                            "proj-clone",
                            "projectClone.start",
                            json!({
                                "projectId": project_id,
                                "title": title,
                                "createdAt": created_at,
                                "remoteUrl": remote_url,
                                "destinationPath": destination_path,
                            }),
                            Some(PendingRpc::StartProjectClone { request_id }),
                        );
                    } else {
                        sink.emit(ClientEvent::ProjectCloneStarted {
                            request_id,
                            result: Err("Not connected to server.".into()),
                        });
                    }
                }
                ClientCommand::ListProjectEntries {
                    cwd,
                    directory_path,
                } => {
                    let mut payload = json!({ "cwd": cwd });
                    if let Some(dir) = &directory_path {
                        payload["directoryPath"] = json!(dir);
                    }
                    call_session_rpc(
                        &mut session,
                        ("files", "projects.listEntries"),
                        payload,
                        Some(PendingRpc::ListProjectEntries {
                            cwd,
                            directory_path,
                        }),
                    );
                }
                ClientCommand::ReadProjectFile { cwd, relative_path } => {
                    if let Some(s) = session.as_mut() {
                        s.drop_file_reads();
                    }
                    let payload = json!({ "cwd": &cwd, "relativePath": &relative_path });
                    send_or_hand_back(
                        session.as_mut(),
                        ("read", "projects.readFile"),
                        payload,
                        PendingRpc::ReadProjectFile { cwd, relative_path },
                        &sink,
                    );
                }
                ClientCommand::SearchProjectEntries { cwd, query, limit } => {
                    let payload =
                        json!({ "cwd": &cwd, "query": &query, "limit": limit, "kind": "file" });
                    let pending =
                        PendingRpc::SearchProjectEntries { cwd: cwd.clone(), query: query.clone() };
                    let sent = session.as_mut().is_some_and(|s| {
                        s.call_rpc("names", "projects.searchEntries", payload, Some(pending)).is_ok()
                    });
                    if !sent {
                        sink.emit(ClientEvent::ProjectEntriesFound {
                            cwd,
                            query,
                            result: Err("Couldn’t reach the server to look for files.".to_owned()),
                        });
                    }
                }
                ClientCommand::SearchProjectContents { cwd, query } => call_session_rpc(
                    &mut session,
                    ("grep", "projects.searchContents"),
                    json!({
                        "cwd": cwd,
                        "query": query,
                        "limit": 80,
                        "caseSensitive": false,
                        "wholeWord": false,
                        "useRegex": false,
                    }),
                    Some(PendingRpc::SearchProjectContents { cwd, query }),
                ),
                ClientCommand::WatchRepo { cwd } => {
                    let known = session.as_mut().and_then(|s| s.watch_repo(cwd.clone()));
                    if let (Some(cwd), Some(status)) = (cwd, known) {
                        sink.emit(ClientEvent::VcsStatusLoaded {
                            cwd,
                            status: Box::new(status),
                        });
                    }
                }
                ClientCommand::RefreshVcsStatus { cwd } => call_session_rpc(
                    &mut session,
                    ("vcs", "vcs.refreshStatus"),
                    json!({ "cwd": cwd }),
                    Some(PendingRpc::RefreshVcsStatus { cwd }),
                ),
                ClientCommand::ListVcsRefs { cwd } => call_session_rpc(
                    &mut session,
                    ("refs", "vcs.listRefs"),
                    json!({ "cwd": cwd, "limit": 50 }),
                    Some(PendingRpc::ListVcsRefs { cwd }),
                ),
                ClientCommand::SwitchVcsRef { cwd, ref_name } => {
                    let message = format!("Switched branch to {ref_name}");
                    send_vcs_action(
                        session.as_mut(),
                        ("switch", "vcs.switchRef"),
                        json!({ "cwd": &cwd, "refName": ref_name }),
                        (cwd, message),
                        &sink,
                    );
                }
                ClientCommand::CreateVcsRef { cwd, ref_name } => {
                    let message = format!("Created branch {ref_name}");
                    send_vcs_action(
                        session.as_mut(),
                        ("branch", "vcs.createRef"),
                        json!({ "cwd": &cwd, "refName": ref_name, "switchRef": true }),
                        (cwd, message),
                        &sink,
                    );
                }
                ClientCommand::CreateWorktreeAhead {
                    cwd,
                    ref_name,
                    start_from_origin,
                } => {
                    if let Some(s) = session.as_mut() {
                        let in_flight = s.pending_rpcs.values().any(|p| {
                            matches!(
                                p,
                                PendingRpc::CreateWorktreeAhead {
                                    cwd: c,
                                    ref_name: r,
                                    start_from_origin: o,
                                } if c == &cwd && r == &ref_name && *o == start_from_origin
                            )
                        });
                        if !in_flight {
                            let _ = s.call_rpc(
                                "wt-ahead",
                                "vcs.createWorktree",
                                json!({
                                    "cwd": cwd,
                                    "refName": ref_name,
                                    "startFromOrigin": start_from_origin,
                                    "path": null,
                                    "ahead": true,
                                }),
                                Some(PendingRpc::CreateWorktreeAhead {
                                    cwd,
                                    ref_name,
                                    start_from_origin,
                                }),
                            );
                        }
                    }
                }
                ClientCommand::PullVcs { cwd } => send_vcs_action(
                    session.as_mut(),
                    ("pull", "vcs.pull"),
                    json!({ "cwd": &cwd }),
                    (cwd, "Pulled latest changes".to_owned()),
                    &sink,
                ),
                ClientCommand::RunGitStackedAction {
                    cwd,
                    action,
                    commit_message,
                    thread_id,
                    project_id,
                    expected_branch,
                    new_branch,
                    files,
                } => {
                    let mut payload = json!({
                        "actionId": Uuid::new_v4().to_string(),
                        "cwd": &cwd,
                        "action": &action,
                    });
                    insert_non_empty_str(&mut payload, "commitMessage", commit_message);
                    insert_non_empty_str(&mut payload, "expectedBranch", expected_branch);
                    if new_branch {
                        payload["featureBranch"] = json!(true);
                    }
                    if let Some(files) = files {
                        payload["filePaths"] = json!(files);
                    }
                    if let Some(tid) = thread_id {
                        payload["threadId"] = json!(tid);
                    }
                    if let Some(pid) = project_id {
                        payload["projectId"] = json!(pid);
                    }
                    send_vcs_action(
                        session.as_mut(),
                        ("git", "git.runStackedAction"),
                        payload,
                        (cwd, git_action_done(&action).to_owned()),
                        &sink,
                    );
                }
                ClientCommand::TerminalAttach(terminal) => {
                    if let Some(s) = session.as_mut()
                        && let Err(err) = s.attach_terminal(&terminal)
                    {
                        sink.emit(ClientEvent::Error(err));
                        sink.emit(ClientEvent::TerminalStatus {
                            thread_id: terminal.thread_id,
                            terminal_id: terminal.terminal_id,
                            status: "closed".to_owned(),
                        });
                    }
                }
                ClientCommand::TerminalWrite {
                    thread_id,
                    terminal_id,
                    data,
                } => call_session_rpc(
                    &mut session,
                    ("twrite", "terminal.write"),
                    terminal_payload(&thread_id, &terminal_id, json!({ "data": data })),
                    None,
                ),
                ClientCommand::TerminalResize {
                    thread_id,
                    terminal_id,
                    cols,
                    rows,
                } => call_session_rpc(
                    &mut session,
                    ("tresize", "terminal.resize"),
                    terminal_payload(
                        &thread_id,
                        &terminal_id,
                        json!({ "cols": cols.max(20), "rows": rows.max(5) }),
                    ),
                    None,
                ),
                ClientCommand::TerminalClear {
                    thread_id,
                    terminal_id,
                } => call_session_rpc(
                    &mut session,
                    ("tclr", "terminal.clear"),
                    terminal_payload(&thread_id, &terminal_id, json!({})),
                    None,
                ),
                ClientCommand::TerminalClose {
                    thread_id,
                    terminal_id,
                } => {
                    if let Some(s) = session.as_mut() {
                        s.close_terminal(&thread_id, &terminal_id);
                    }
                }
                ClientCommand::ListBrowserTabs { thread_id } => call_session_rpc(
                    &mut session,
                    ("tabs", "preview.list"),
                    json!({ "threadId": &thread_id }),
                    Some(PendingRpc::BrowserTabs { thread_id }),
                ),
                ClientCommand::OpenBrowserTab { thread_id, url } => call_session_rpc(
                    &mut session,
                    ("tabopen", "preview.open"),
                    json!({ "threadId": &thread_id, "url": url, "runtime": "server" }),
                    Some(PendingRpc::OpenBrowserTab { thread_id }),
                ),
                ClientCommand::CloseBrowserTab { thread_id, tab_id } => call_session_rpc(
                    &mut session,
                    ("tabclose", "preview.close"),
                    json!({ "threadId": thread_id, "tabId": tab_id }),
                    None,
                ),
                ClientCommand::WatchBrowserTab(watch) => {
                    if let Some(s) = session.as_mut() {
                        s.browser_stream = None;
                        s.browser_stream =
                            watch.map(|watch| BrowserStream::start(s.login(), *watch, &sink));
                    }
                }
                ClientCommand::WatchLocalSites(watch) => {
                    if let Some(s) = session.as_mut() {
                        s.watch_local_sites(watch);
                    }
                }
                ClientCommand::GiveBrowserFiles { thread_id, tab_id, request, paths } => {
                    if let Some(login) = session.as_ref().map(Session::login) {
                        let sink = sink.clone();
                        thread::spawn(move || {
                            let tab = (thread_id.as_str(), tab_id.as_str());
                            let given = browser_files::give(&login, tab, &request, &paths);
                            if let Err(why) = given {
                                sink.emit(ClientEvent::Error(why));
                            }
                        });
                    }
                }
                ClientCommand::SaveBrowserDownload { thread_id, tab_id, download, to } => {
                    if let Some(login) = session.as_ref().map(Session::login) {
                        let sink = sink.clone();
                        thread::spawn(move || {
                            let tab = (thread_id.as_str(), tab_id.as_str());
                            let result = browser_files::save(&login, tab, &download, &to);
                            sink.emit(ClientEvent::BrowserDownloadSaved { to, result });
                        });
                    }
                }
                ClientCommand::DeleteProject { project_id, force } => {
                    let mut payload = json!({
                        "type": "project.delete",
                        "commandId": Uuid::new_v4().to_string(),
                        "projectId": project_id,
                    });
                    if force {
                        payload["force"] = Value::Bool(true);
                    }
                    call_session_rpc(
                        &mut session,
                        ("projdel", "projects.mutate"),
                        payload,
                        Some(PendingRpc::Toast("Project removed".to_owned())),
                    );
                }
                ClientCommand::WriteProjectFile(save) => {
                    let (rpc, payload, pending) = file_save::start_request(save);
                    send_or_hand_back(session.as_mut(), rpc, payload, pending, &sink);
                }
                ClientCommand::AnswerSecretRequest { key, answer } => {
                    let answer_json = match &answer {
                        super::SecretRequestAnswer::Single(val) => {
                            json!({ "type": "save", "secret": val })
                        }
                        super::SecretRequestAnswer::Fields(values) => {
                            json!({ "type": "save", "values": values })
                        }
                        super::SecretRequestAnswer::Decline => json!({ "type": "decline" }),
                    };
                    drop(answer);
                    answer_request(
                        session.as_mut(),
                        ("secret", "secrets.answerRequest"),
                        turn_item_answer(&key, answer_json),
                        key,
                        &sink,
                    );
                }
                ClientCommand::AnswerFeedbackRequest { key, send } => {
                    let answer = if send {
                        json!({ "type": "send", "includeConversation": false })
                    } else {
                        json!({ "type": "decline" })
                    };
                    answer_request(
                        session.as_mut(),
                        ("fb", "agentFeedback.answerRequest"),
                        turn_item_answer(&key, answer),
                        key,
                        &sink,
                    );
                }
                ClientCommand::DeclineLinkRequest { key } => {
                    answer_request(
                        session.as_mut(),
                        ("pl", "peerLinks.answerRequest"),
                        turn_item_answer(&key, json!({ "type": "decline" })),
                        key,
                        &sink,
                    );
                }
                ClientCommand::DeclineHandoffRequest { key } => {
                    let payload = json!({
                        "threadId": key.thread_id,
                        "turnItemId": key.request_id,
                    });
                    answer_request(
                        session.as_mut(),
                        ("ho", "threadHandoff.cancel"),
                        payload,
                        key,
                        &sink,
                    );
                }
                ClientCommand::LoadThreadHandoffOptions { thread_id } => {
                    request(
                        session.as_mut(),
                        ("ho-opt", "threadHandoff.options"),
                        json!({ "threadId": thread_id }),
                        PendingRpc::ThreadHandoffOptions { thread_id },
                        &sink,
                    );
                }
                ClientCommand::StartThreadHandoff {
                    thread_id,
                    environment_id,
                    project_id,
                    turn_item_id,
                } => {
                    let mut payload = json!({
                        "threadId": thread_id,
                        "environmentId": environment_id,
                    });
                    if let Some(pid) = project_id.filter(|s| !s.is_empty()) {
                        payload["projectId"] = json!(pid);
                    }
                    if let Some(item_id) = turn_item_id.filter(|s| !s.is_empty()) {
                        payload["turnItemId"] = json!(item_id);
                    }
                    request(
                        session.as_mut(),
                        ("ho-start", "threadHandoff.start"),
                        payload,
                        PendingRpc::StartThreadHandoff { thread_id },
                        &sink,
                    );
                }
                ClientCommand::CancelThreadHandoff {
                    thread_id,
                    handoff_id,
                } => {
                    let mut payload = json!({ "threadId": thread_id });
                    if let Some(hid) = handoff_id.filter(|s| !s.is_empty()) {
                        payload["handoffId"] = json!(hid);
                    }
                    request(
                        session.as_mut(),
                        ("ho-cancel", "threadHandoff.cancel"),
                        payload,
                        PendingRpc::CancelThreadHandoff { thread_id },
                        &sink,
                    );
                }
                ClientCommand::AdoptThreadHandoff { thread_id } => {
                    request(
                        session.as_mut(),
                        ("ho-adopt", "threadHandoff.adopt"),
                        json!({ "threadId": thread_id }),
                        PendingRpc::AdoptThreadHandoff { thread_id },
                        &sink,
                    );
                }
                ClientCommand::UpdateServerSettings { patch, notice } => {
                    request(
                        session.as_mut(),
                        ("cfg-set", "server.updateSettings"),
                        json!({ "patch": *patch }),
                        PendingRpc::UpdateServerSettings { notice },
                        &sink,
                    );
                }
                ClientCommand::UpdateProvider {
                    provider,
                    instance_id,
                    target_version,
                } => {
                    let mut payload = json!({
                        "provider": provider,
                        "instanceId": instance_id,
                    });
                    if let Some(ver) = target_version.filter(|v| !v.trim().is_empty()) {
                        payload["targetVersion"] = json!(ver);
                    }
                    request(
                        session.as_mut(),
                        ("prov-upd", "server.updateProvider"),
                        payload,
                        PendingRpc::UpdateProvider { instance_id },
                        &sink,
                    );
                }
                ClientCommand::ProviderAuthStart { instance_id } => {
                    request(
                        session.as_mut(),
                        ("prov-auth", "provider.auth.start"),
                        json!({ "instanceId": instance_id }),
                        PendingRpc::ProviderAuthStart { instance_id },
                        &sink,
                    );
                }
                ClientCommand::ProviderAuthCancel {
                    instance_id,
                    flow_id,
                } => {
                    request(
                        session.as_mut(),
                        ("prov-auth-cancel", "provider.auth.cancel"),
                        json!({
                            "instanceId": instance_id,
                            "flowId": flow_id,
                        }),
                        PendingRpc::ProviderAuthCancel { instance_id },
                        &sink,
                    );
                }
                ClientCommand::ProviderAuthUnsubscribe { instance_id } => {
                    if let Some(s) = session.as_mut() {
                        s.unsubscribe_provider_auth(&instance_id);
                    }
                }
                ClientCommand::ProviderAuthLogout { instance_id } => {
                    if let Some(s) = session.as_mut() {
                        s.unsubscribe_provider_auth(&instance_id);
                    }
                    request(
                        session.as_mut(),
                        ("prov-out", "provider.auth.logout"),
                        json!({ "instanceId": instance_id }),
                        PendingRpc::ProviderAuthLogout { instance_id },
                        &sink,
                    );
                }
                ClientCommand::CheckServerRelease { spec } => {
                    request(
                        session.as_mut(),
                        ("srv-rel", "server.getNpmRelease"),
                        json!({ "spec": spec }),
                        PendingRpc::CheckServerRelease { spec },
                        &sink,
                    );
                }
                ClientCommand::UpdateServer {
                    target_version,
                    target_database_migration,
                } => {
                    let mut payload = json!({ "targetVersion": target_version });
                    if let Some(mig) = target_database_migration {
                        payload["targetDatabaseMigration"] = json!(mig);
                    }
                    request(
                        session.as_mut(),
                        ("srv-upd", "server.updateServer"),
                        payload,
                        PendingRpc::UpdateServer { target_version },
                        &sink,
                    );
                }
                ClientCommand::RunStorageCleanup => {
                    request(
                        session.as_mut(),
                        ("storage-clean", "server.runStorageCleanup"),
                        json!({}),
                        PendingRpc::RunStorageCleanup,
                        &sink,
                    );
                }
                ClientCommand::LoadDatabaseStorage => {
                    request(
                        session.as_mut(),
                        ("db-storage", "server.getDatabaseStorage"),
                        json!({}),
                        PendingRpc::DatabaseStorage,
                        &sink,
                    );
                }
                ClientCommand::ReclaimDatabaseSpace => {
                    request(
                        session.as_mut(),
                        ("db-reclaim", "server.reclaimDatabaseSpace"),
                        json!({}),
                        PendingRpc::ReclaimDatabaseSpace,
                        &sink,
                    );
                }
                ClientCommand::LoadAgentTools { thread_id } => {
                    request(
                        session.as_mut(),
                        ("tools", "tools.list"),
                        json!({ "threadId": thread_id }),
                        PendingRpc::LoadAgentTools { thread_id },
                        &sink,
                    );
                }
                ClientCommand::SetThreadToolOverrides {
                    thread_id,
                    mcp_servers,
                    skills,
                } => {
                    let mut overrides = serde_json::Map::new();
                    if !mcp_servers.is_empty() {
                        overrides.insert("mcpServers".to_owned(), json!(mcp_servers));
                    }
                    if !skills.is_empty() {
                        overrides.insert("skills".to_owned(), json!(skills));
                    }
                    request(
                        session.as_mut(),
                        ("tool-ovr", "orchestration.dispatchCommand"),
                        json!({
                            "type": "thread.tool-overrides.set",
                            "commandId": format!("cmd-{}", Uuid::new_v4()),
                            "threadId": thread_id,
                            "toolOverrides": Value::Object(overrides),
                        }),
                        PendingRpc::SetThreadToolOverrides { thread_id },
                        &sink,
                    );
                }
                ClientCommand::CreateGuestShare(thread_id) => {
                    request(
                        session.as_mut(),
                        ("guest", "guestShare.create"),
                        json!({ "threadId": thread_id }),
                        PendingRpc::GuestShareCreated { thread_id },
                        &sink,
                    );
                }
                ClientCommand::CloseGuestShare(thread_id) => {
                    let command = json!({
                        "type": "thread.guest-share.close",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": thread_id,
                    });
                    request(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        command,
                        PendingRpc::CloseGuestShare { thread_id },
                        &sink,
                    );
                }
                ClientCommand::CloseGuestShareById {
                    thread_id,
                    share_id,
                } => {
                    let command = json!({
                        "type": "thread.guest-share.close",
                        "commandId": Uuid::new_v4().to_string(),
                        "threadId": thread_id,
                        "shareId": share_id,
                    });
                    request(
                        session.as_mut(),
                        ("cmd", "orchestration.dispatchCommand"),
                        command,
                        PendingRpc::CloseGuestShare { thread_id },
                        &sink,
                    );
                }
                ClientCommand::ListGuestShares => {
                    request(
                        session.as_mut(),
                        ("guest-list", "guestShare.list"),
                        json!({}),
                        PendingRpc::ListGuestShares,
                        &sink,
                    );
                }
                ClientCommand::MoveThreadWorkspace {
                    thread_id,
                    target,
                    destination_label,
                } => {
                    let target_json = match target {
                        super::ThreadMoveTarget::Project(project_id) => {
                            json!({ "type": "project", "projectId": project_id })
                        }
                        super::ThreadMoveTarget::Scratch => json!({ "type": "scratch" }),
                    };
                    request(
                        session.as_mut(),
                        ("move-ws", "threads.moveWorkspace"),
                        json!({ "threadId": thread_id, "target": target_json }),
                        PendingRpc::MoveThreadWorkspace {
                            thread_id,
                            destination_label,
                        },
                        &sink,
                    );
                }
                ClientCommand::SubscribeAuthAccess => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.subscribe_auth_access();
                    }
                }
                ClientCommand::CreatePairingCredential { label, read_only } => {
                    let mut body = json!({});
                    if !label.trim().is_empty() {
                        body["label"] = json!(label.trim());
                    }
                    if read_only {
                        body["scopes"] = json!(["orchestration:read", "filesystem:read"]);
                    }
                    let res = session.as_ref().map(|s| {
                        post_auth_json(
                            &s.agent,
                            &s.base_url,
                            "/api/auth/pairing-token",
                            &s.auth,
                            Some(body),
                        )
                    });
                    if let Some(res) = res
                        && let Some(val) = handle_session_http_result(res, &mut session, &sink)
                        && let Ok(parsed) = serde_json::from_value::<AuthPairingCredentialResult>(val)
                    {
                        sink.emit(ClientEvent::PairingCodeCreated(parsed));
                    }
                }
                cmd @ (ClientCommand::RevokePairingLink(_)
                | ClientCommand::RevokeClientSession(_)
                | ClientCommand::RevokeOtherClients
                | ClientCommand::ApproveConnectDevice(_)
                | ClientCommand::RevokeConnectDevice(_)) => {
                    let (path, body, notice) = match cmd {
                        ClientCommand::RevokePairingLink(id) => (
                            "/api/auth/pairing-links/revoke",
                            Some(json!({ "id": id })),
                            "Pairing link revoked",
                        ),
                        ClientCommand::RevokeClientSession(session_id) => (
                            "/api/auth/clients/revoke",
                            Some(json!({ "sessionId": session_id })),
                            "Client session revoked",
                        ),
                        ClientCommand::RevokeOtherClients => (
                            "/api/auth/clients/revoke-others",
                            None,
                            "Revoked all other client sessions",
                        ),
                        ClientCommand::ApproveConnectDevice(pairing_link_id) => (
                            "/api/auth/connect-devices/approve",
                            Some(json!({ "pairingLinkId": pairing_link_id })),
                            "T3 Connect device approved",
                        ),
                        ClientCommand::RevokeConnectDevice(proof_key_thumbprint) => (
                            "/api/auth/connect-devices/revoke",
                            Some(json!({ "proofKeyThumbprint": proof_key_thumbprint })),
                            "T3 Connect device revoked",
                        ),
                        _ => unreachable!(),
                    };
                    let res = session
                        .as_ref()
                        .map(|s| post_auth_json(&s.agent, &s.base_url, path, &s.auth, body));
                    if let Some(res) = res
                        && handle_session_http_result(res, &mut session, &sink).is_some()
                    {
                        sink.emit(ClientEvent::Notice(notice.to_owned()));
                    }
                }
                ClientCommand::LoadPeerLinks => call_session_rpc(
                    &mut session,
                    ("peers", "peerLinks.list"),
                    json!({}),
                    Some(PendingRpc::PeerLinks),
                ),
                ClientCommand::LinkPeerEnvironment {
                    request_id,
                    url,
                    alternate_urls,
                    pairing_code,
                    access,
                    expected_environment_id,
                    expected_label,
                } => {
                    let mut payload = json!({
                        "url": url,
                        "pairingCode": pairing_code,
                        "access": access,
                    });
                    if !alternate_urls.is_empty() {
                        payload["alternateUrls"] = json!(alternate_urls);
                    }
                    insert_non_empty_str(&mut payload, "expectedEnvironmentId", expected_environment_id);
                    insert_non_empty_str(&mut payload, "expectedLabel", expected_label);
                    request(
                        session.as_mut(),
                        ("peerlink", "peerLinks.link"),
                        payload,
                        PendingRpc::LinkPeerEnvironment { request_id },
                        &sink,
                    );
                }
                ClientCommand::UnlinkPeerEnvironment { environment_id } => {
                    request(
                        session.as_mut(),
                        ("peerunlink", "peerLinks.unlink"),
                        json!({ "environmentId": environment_id }),
                        PendingRpc::UnlinkPeerEnvironment { environment_id },
                        &sink,
                    );
                }
                ClientCommand::MintPeerLinkPairingCode { request_id, access } => {
                    let body = json!({
                        "label": "T3 Code link",
                        "access": access,
                        "purpose": "peer-link",
                    });
                    if let Some(s) = session.as_ref() {
                        if !s.peer_link_pairing_codes {
                            sink.emit(ClientEvent::PeerLinkPairingCodeMinted {
                                request_id,
                                result: Err(
                                    "This environment’s T3 Code server doesn’t support scoped peer-link pairing codes; update it or link manually."
                                        .to_owned(),
                                ),
                            });
                            continue;
                        }
                        let agent = s.agent.clone();
                        let base_url = s.base_url.clone();
                        let auth = s.auth.clone();
                        let expected_access = access.clone();
                        let sink = sink.clone();
                        thread::spawn(move || {
                            let result = match post_auth_json(
                                &agent,
                                &base_url,
                                "/api/auth/pairing-token",
                                &auth,
                                Some(body),
                            ) {
                                Ok(val) => match serde_json::from_value::<AuthPairingCredentialResult>(val) {
                                    Ok(parsed)
                                        if parsed.purpose.as_deref() == Some("peer-link")
                                            && parsed.access.as_deref() == Some(expected_access.as_str()) =>
                                    {
                                        Ok(parsed.credential)
                                    }
                                    Ok(_) => Err(
                                        "Target server did not honor peer-link purpose/access scope; refusing to send an unscoped pairing code."
                                            .to_owned(),
                                    ),
                                    Err(e) => Err(format!("Invalid pairing token response: {e}")),
                                },
                                Err(HttpCallError::Unauthorized(err)) => Err(err),
                                Err(HttpCallError::Other(err)) => Err(err),
                            };
                            sink.emit(ClientEvent::PeerLinkPairingCodeMinted { request_id, result });
                        });
                    } else {
                        sink.emit(ClientEvent::PeerLinkPairingCodeMinted {
                            request_id,
                            result: Err("Target environment is not connected.".to_owned()),
                        });
                    }
                }
                ClientCommand::UpdateSessionRoutes { routes } => {
                    probe_gen = probe_gen.wrapping_add(1);
                    if let Some(s) = session.as_mut() {
                        s.routes = routes.clone();
                    }
                    if let Some(PendingConnectRetryState {
                        kind: PendingConnectRetry::MultiRoute { routes: retry_routes, .. },
                        ..
                    }) = pending_connect_retry.as_mut()
                    {
                        *retry_routes = routes;
                    }
                }
                ClientCommand::ConnectMultiRoute {
                    label,
                    routes,
                    background,
                } => {
                    sink.background = background;
                    probe_gen = probe_gen.wrapping_add(1);
                    close_session(&mut session);
                    reset_active_connection(
                        &mut session_gen,
                        &mut in_flight_thread_http,
                        &mut pending_connect_retry,
                        &mut active_ssh_target,
                        &mut ssh_manager,
                        &sink,
                    );
                    if !background {
                        sink.emit(ClientEvent::Connecting(format!("Connecting to {label}…")));
                    }
                    match connect_multi_route(
                        &routes,
                        &relay_agent,
                        &connect_cfg,
                        &mut latest_cloud_client_token,
                        &mut relay_dpop_cache,
                        &mut ssh_manager,
                        &mut active_ssh_target,
                        &sink,
                    ) {
                        ConnectOutcome::Connected(s) => session = Some(*s),
                        ConnectOutcome::Offline(detail) => {
                            session = None;
                            pending_connect_retry = Some(PendingConnectRetryState::new(
                                PendingConnectRetry::MultiRoute {
                                    label: label.clone(),
                                    routes,
                                },
                            ));
                            sink.emit(ClientEvent::ConnectionOffline { label, detail });
                        }
                        ConnectOutcome::Failed => session = None,
                    }
                }
                ClientCommand::ProbeBetterRoute { routes } => {
                    if let Some(s) = session.as_ref() {
                        probe_gen = probe_gen.wrapping_add(1);
                        let expected_env = s.environment_id.clone();
                        let gen_id = session_gen;
                        let p_gen = probe_gen;
                        let itx = internal_tx.clone();
                        let wake = wake_tx.clone();
                        thread::spawn(move || {
                            let agent = build_http_agent(2, 4);
                            for route in routes {
                                let candidate_url = match &route {
                                    ConnectRouteTarget::Direct { cfg, .. } => {
                                        super::http::normalize_base_url(&cfg.base_url)
                                            .ok()
                                            .filter(|u| !cfg.require_https || u.starts_with("https://"))
                                    }
                                    ConnectRouteTarget::T3Connect {
                                        direct_base_url: Some(raw),
                                        ..
                                    } => super::http::t3_connect_direct_url(raw).ok(),
                                    _ => None,
                                };
                                if let Some(url) = candidate_url
                                    && let Ok(desc) = fetch_descriptor(&agent, &url)
                                    && desc.environment_id == expected_env
                                {
                                    let _ = itx.send(WorkerInternal::BetterRouteReady {
                                        session_gen: gen_id,
                                        probe_gen: p_gen,
                                        route: Box::new(route),
                                    });
                                    wake.wake();
                                    break;
                                }
                            }
                        });
                    }
                }
                ClientCommand::SetBackgroundMode(bg) => {
                    sink.background = bg;
                    if let Some(s) = session.as_mut() {
                        s.set_background_mode(bg);
                    }
                }
                ClientCommand::StartManagedLocalServer => {
                    let fetch_local_identity = |base_url: &str| -> Result<(String, String), String> {
                        let agent = build_http_agent(2, 5);
                        let mut last_err = String::new();
                        for _ in 0..5 {
                            match fetch_descriptor(&agent, base_url) {
                                Ok(desc) if !desc.environment_id.is_empty() => {
                                    let label = if desc.label.trim().is_empty() {
                                        "This computer".to_owned()
                                    } else {
                                        desc.label
                                    };
                                    return Ok((desc.environment_id, label));
                                }
                                Ok(_) => last_err = "Local server returned an empty environmentId.".to_owned(),
                                Err(err) => last_err = err,
                            }
                            thread::sleep(Duration::from_millis(120));
                        }
                        Err(format!("Could not verify local server identity: {last_err}"))
                    };
                    if let Some(srv) = local_server.as_ref() {
                        match fetch_local_identity(&srv.base_url) {
                            Ok((environment_id, label)) => {
                                sink.emit(ClientEvent::LocalServerState {
                                    running: true,
                                    base_url: Some(srv.base_url.clone()),
                                });
                                sink.emit(ClientEvent::ManagedLocalServerStarted {
                                    environment_id,
                                    label,
                                    base_url: srv.base_url.clone(),
                                    bearer_token: srv.bearer_token.clone(),
                                });
                            }
                            Err(err) => sink.emit(ClientEvent::Error(redact_sensitive_text(&err))),
                        }
                    } else {
                        match ManagedLocalServer::start(None) {
                            Ok(mut srv) => match fetch_local_identity(&srv.base_url) {
                                Ok((environment_id, label)) => {
                                    sink.emit(ClientEvent::LocalServerState {
                                        running: true,
                                        base_url: Some(srv.base_url.clone()),
                                    });
                                    sink.emit(ClientEvent::ManagedLocalServerStarted {
                                        environment_id,
                                        label,
                                        base_url: srv.base_url.clone(),
                                        bearer_token: srv.bearer_token.clone(),
                                    });
                                    sink.emit(ClientEvent::Notice(format!(
                                        "Managed local server running ({})",
                                        srv.base_dir.display()
                                    )));
                                    local_server = Some(srv);
                                }
                                Err(err) => {
                                    srv.stop();
                                    sink.emit(ClientEvent::LocalServerState {
                                        running: false,
                                        base_url: None,
                                    });
                                    sink.emit(ClientEvent::Error(redact_sensitive_text(&err)));
                                }
                            },
                            Err(err) => {
                                sink.emit(ClientEvent::LocalServerState {
                                    running: false,
                                    base_url: None,
                                });
                                sink.emit(ClientEvent::Error(redact_sensitive_text(&err)));
                            }
                        }
                    }
                }
                ClientCommand::StopManagedLocalServer => {
                    if let Some(mut srv) = local_server.take() {
                        srv.stop();
                    }
                    sink.emit(ClientEvent::LocalServerState {
                        running: false,
                        base_url: None,
                    });
                }
                ClientCommand::LoadPullRequests {
                    state,
                    project_id,
                    project_ids,
                    limit,
                    cursors,
                    page,
                    merge,
                    refresh_epoch,
                } => {
                    let mut payload = json!({
                        "state": state,
                        "limit": limit.clamp(1, 500),
                    });
                    if project_id.as_deref().is_some_and(|p| !p.trim().is_empty()) {
                        insert_non_empty_str(&mut payload, "projectId", project_id.clone());
                    } else if !project_ids.is_empty() {
                        let mut bounded: Vec<&str> = project_ids
                            .iter()
                            .map(|id| id.trim())
                            .filter(|id| !id.is_empty())
                            .collect();
                        bounded.sort_unstable();
                        bounded.dedup();
                        bounded.truncate(100);
                        if bounded.len() == 1 {
                            payload["projectId"] = json!(bounded[0]);
                        } else if !bounded.is_empty() {
                            payload["projectIds"] = json!(bounded);
                        }
                    }
                    if !cursors.is_empty() {
                        payload["cursors"] = json!(cursors);
                    }
                    request_deduped(
                        session.as_mut(),
                        ("prs", "pullRequests.list"),
                        payload,
                        PendingRpc::PullRequests {
                            state,
                            project_id,
                            project_ids,
                            limit,
                            page,
                            merge,
                            refresh_epoch,
                        },
                        &sink,
                    );
                }
                ClientCommand::InvalidatePullRequests {
                    project_id,
                    host,
                    repository,
                    number,
                } => {
                    if let Some(s) = session.as_mut() {
                        s.invalidate_in_flight_pr_reads();
                    }
                    let (payload, detail_only_key) = match (project_id, repository, number) {
                        (Some(pid), Some(repo), Some(num))
                            if !pid.trim().is_empty() && !repo.trim().is_empty() && num > 0 =>
                        {
                            let (key, reference) = pr_ref_payload(pid, host, repo, num, true);
                            (json!({ "reference": reference }), Some(key))
                        }
                        _ => (json!({}), None),
                    };
                    call_session_rpc(
                        &mut session,
                        ("pr-inv", "pullRequests.invalidate"),
                        payload,
                        Some(PendingRpc::PullRequestInvalidate { detail_only_key }),
                    );
                }
                ClientCommand::LoadPullRequestDetail {
                    project_id,
                    host,
                    repository,
                    number,
                    include_activity,
                    fresh,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, true);
                    payload["allowStale"] = Value::Bool(!fresh);
                    request_deduped(
                        session.as_mut(),
                        ("pr-detail", "pullRequests.detail"),
                        payload.clone(),
                        PendingRpc::PullRequestDetail { key: key.clone() },
                        &sink,
                    );
                    if include_activity {
                        request_deduped(
                            session.as_mut(),
                            ("pr-act", "pullRequests.activity"),
                            payload,
                            PendingRpc::PullRequestActivity { key },
                            &sink,
                        );
                    }
                }
                ClientCommand::LoadPullRequestChecks {
                    project_id,
                    host,
                    repository,
                    number,
                } => {
                    let (key, payload) = pr_ref_payload(project_id, host, repository, number, true);
                    call_session_deduped_read(
                        &mut session,
                        ("pr-checks", "pullRequests.checks"),
                        payload,
                        PendingRpc::PullRequestChecks { key },
                    );
                }
                ClientCommand::LoadPullRequestStack {
                    project_id,
                    host,
                    repository,
                    number,
                } => {
                    let (key, payload) = pr_ref_payload(project_id, host, repository, number, true);
                    call_session_deduped_read(
                        &mut session,
                        ("pr-stack", "pullRequests.stack"),
                        payload,
                        PendingRpc::PullRequestStack { key },
                    );
                }
                ClientCommand::LoadPullRequestPreview {
                    project_id,
                    host,
                    repository,
                    number,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, true);
                    payload["allowStale"] = Value::Bool(true);
                    call_session_deduped_read(
                        &mut session,
                        ("pr-preview", "pullRequests.preview"),
                        payload,
                        PendingRpc::PullRequestPreview { key },
                    );
                }
                ClientCommand::LoadPullRequestSummary {
                    project_id,
                    host,
                    repository,
                    number,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, true);
                    // `t3code`'s `pullRequests.summary` returns its TTL-less in-memory
                    // `lastGoodSummary` forever unless `allowStale: false` is set, which still
                    // reuses the server's 60 s `PullRequestReadCache` while revalidating after
                    // expiry.
                    payload["allowStale"] = Value::Bool(false);
                    call_session_deduped_read(
                        &mut session,
                        ("pr-summary", "pullRequests.summary"),
                        payload,
                        PendingRpc::PullRequestSummary { key },
                    );
                }
                ClientCommand::LoadPullRequestActivity {
                    project_id,
                    host,
                    repository,
                    number,
                    fresh,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, true);
                    payload["allowStale"] = Value::Bool(!fresh);
                    request_deduped(
                        session.as_mut(),
                        ("pr-act", "pullRequests.activity"),
                        payload,
                        PendingRpc::PullRequestActivity { key },
                        &sink,
                    );
                }
                ClientCommand::LoadPullRequestDiff {
                    project_id,
                    host,
                    repository,
                    number,
                    fresh,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, true);
                    payload["allowStale"] = Value::Bool(!fresh);
                    if let Some(s) = session.as_ref() {
                        let agent = s.agent.clone();
                        let base_url = s.base_url.clone();
                        let auth = s.auth.clone();
                        let sink = sink.clone();
                        thread::spawn(move || {
                            let url = format!("{base_url}/api/pull-requests/diff");
                            let req = agent
                                .post(&url)
                                .set(ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION);
                            let loaded = apply_http_auth(req, "POST", &url, &auth)
                                .map_err(|err| err.message())
                                .and_then(|req| {
                                    req.send_json(payload).map_err(|err| err.to_string())
                                })
                                .and_then(|resp| {
                                    read_json_bounded::<PullRequestDiffResult>(resp, MAX_PR_DIFF_JSON_BYTES)
                                });
                            let event = match loaded {
                                Ok(diff) => ClientEvent::PullRequestDiffLoaded { key, diff },
                                Err(err) => ClientEvent::PullRequestDiffFailed {
                                    key,
                                    error: redact_sensitive_text(&err),
                                },
                            };
                            sink.emit(event);
                        });
                    } else {
                        sink.emit(ClientEvent::PullRequestDiffFailed {
                            key,
                            error: "Couldn’t reach the server, so the changes couldn’t load."
                                .to_owned(),
                        });
                    }
                }
                ClientCommand::LinkThreadPullRequest {
                    thread_id,
                    host,
                    repository,
                    number,
                    url,
                } => {
                    if let Some(s) = session.as_mut() {
                        s.link_thread_pr(&thread_id, Some(&host), &repository, number, &url);
                    }
                }
                ClientCommand::RunPullRequestAction {
                    project_id,
                    host,
                    repository,
                    number,
                    action,
                    merge_method,
                    expected_head_sha,
                    stack_number,
                    expected_stack_heads,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["action"] = json!(action);
                    payload["replyWithSummary"] = Value::Bool(true);
                    insert_non_empty_str(&mut payload, "mergeMethod", merge_method);
                    insert_non_empty_str(&mut payload, "expectedHeadSha", expected_head_sha);
                    if let Some(sn) = stack_number {
                        payload["stackNumber"] = json!(sn);
                    }
                    if let Some(heads) = expected_stack_heads.filter(|h| !h.is_empty()) {
                        payload["expectedStackHeads"] = json!(heads);
                    }
                    let merges = (action == "merge" && stack_number.is_none()).then_some(number);
                    let message = match (action.as_str(), stack_number) {
                        ("merge", Some(_)) => format!("Merged stack through PR #{number}"),
                        ("merge", None) => format!("Merged PR #{number}"),
                        ("enable-auto-merge", Some(_)) => {
                            format!("Enabled stack auto-merge through PR #{number}")
                        }
                        ("enable-auto-merge", None) => {
                            format!("Enabled auto-merge on PR #{number}")
                        }
                        ("disable-auto-merge", Some(_)) => {
                            format!("Canceled stack auto-merge on PR #{number}")
                        }
                        ("disable-auto-merge", None) => {
                            format!("Disabled auto-merge on PR #{number}")
                        }
                        ("ready", _) => format!("Marked PR #{number} ready for review"),
                        ("close", _) => format!("Closed PR #{number}"),
                        ("reopen", _) => format!("Reopened PR #{number}"),
                        (other, _) => format!("Completed {other} on PR #{number}"),
                    };
                    request(
                        session.as_mut(),
                        ("pr-act-run", "pullRequests.runAction"),
                        payload,
                        PendingRpc::PullRequestAction {
                            key,
                            message,
                            merges,
                        },
                        &sink,
                    );
                }
                ClientCommand::SubmitPullRequestReview {
                    project_id,
                    host,
                    repository,
                    number,
                    verdict,
                    body,
                    comments,
                    expected_head_sha,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["verdict"] = json!(verdict.wire());
                    payload["body"] = json!(body);
                    payload["comments"] = json!(comments);
                    insert_non_empty_str(&mut payload, "expectedHeadSha", expected_head_sha);
                    let message = match verdict {
                        ReviewVerdict::Approve => format!("Approved PR #{number}"),
                        ReviewVerdict::RequestChanges => {
                            format!("Requested changes on PR #{number}")
                        }
                        ReviewVerdict::Comment => format!("Posted your review on PR #{number}"),
                    };
                    request(
                        session.as_mut(),
                        ("pr-review", "pullRequests.submitReview"),
                        payload,
                        PendingRpc::PullRequestAction {
                            key,
                            message,
                            merges: None,
                        },
                        &sink,
                    );
                }
                ClientCommand::ReplyToPullRequestThread {
                    project_id,
                    host,
                    repository,
                    number,
                    review_thread_id,
                    body,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["threadId"] = json!(review_thread_id);
                    payload["body"] = json!(body);
                    request(
                        session.as_mut(),
                        ("pr-reply", "pullRequests.replyToThread"),
                        payload,
                        PendingRpc::PullRequestAction {
                            key,
                            message: "Reply posted".to_owned(),
                            merges: None,
                        },
                        &sink,
                    );
                }
                ClientCommand::ResolvePullRequestThread {
                    project_id,
                    host,
                    repository,
                    number,
                    review_thread_id,
                    resolved,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["threadId"] = json!(review_thread_id);
                    payload["resolved"] = Value::Bool(resolved);
                    request(
                        session.as_mut(),
                        ("pr-resolve", "pullRequests.setThreadResolution"),
                        payload,
                        PendingRpc::PullRequestAction {
                            key,
                            message: if resolved {
                                "Comment resolved"
                            } else {
                                "Comment reopened"
                            }
                            .to_owned(),
                            merges: None,
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadPullRequestFilesViewed {
                    project_id,
                    host,
                    repository,
                    number,
                    head_generation,
                } => {
                    let (key, payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    request_deduped(
                        session.as_mut(),
                        ("pr-viewed", "pullRequests.filesViewed"),
                        payload,
                        PendingRpc::PullRequestFilesViewed {
                            key,
                            head_generation,
                        },
                        &sink,
                    );
                }
                ClientCommand::SetPullRequestFilesViewed {
                    project_id,
                    host,
                    repository,
                    number,
                    head_generation,
                    files,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    let list: Vec<Value> = files
                        .iter()
                        .map(|(path, viewed)| json!({ "path": path, "viewed": viewed }))
                        .collect();
                    payload["files"] = Value::Array(list);
                    request(
                        session.as_mut(),
                        ("pr-set-viewed", "pullRequests.setFilesViewed"),
                        payload,
                        PendingRpc::SetPullRequestFilesViewed {
                            key,
                            head_generation,
                            files,
                        },
                        &sink,
                    );
                }
                ClientCommand::CommentOnPullRequest {
                    project_id,
                    host,
                    repository,
                    number,
                    body,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["body"] = json!(body);
                    request(
                        session.as_mut(),
                        ("pr-comment", "pullRequests.comment"),
                        payload,
                        PendingRpc::PullRequestAction {
                            key,
                            message: "Comment posted".to_owned(),
                            merges: None,
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadPullRequestReviewGuide {
                    project_id,
                    host,
                    repository,
                    number,
                    head_generation,
                } => {
                    let (key, payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    request(
                        session.as_mut(),
                        ("pr-guide", "pullRequests.reviewGuide"),
                        payload,
                        PendingRpc::PullRequestReviewGuide {
                            key,
                            head_generation,
                        },
                        &sink,
                    );
                }
                ClientCommand::GeneratePullRequestReviewGuide {
                    project_id,
                    host,
                    repository,
                    number,
                    head_generation,
                } => {
                    let (key, payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    request(
                        session.as_mut(),
                        ("pr-guide-gen", "pullRequests.generateReviewGuide"),
                        payload,
                        PendingRpc::PullRequestReviewGuide {
                            key,
                            head_generation,
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadPullRequestArtifacts {
                    project_id,
                    host,
                    repository,
                    number,
                    page,
                    head_sha,
                    head_generation,
                } => {
                    let (key, mut payload) =
                        pr_ref_payload(project_id, host, repository, number, false);
                    payload["page"] = json!(page.max(1));
                    insert_non_empty_str(&mut payload, "headSha", head_sha);
                    request_deduped(
                        session.as_mut(),
                        ("pr-artifacts", "pullRequests.artifacts"),
                        payload,
                        PendingRpc::PullRequestArtifacts {
                            key,
                            page: page.max(1),
                            head_generation,
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadThreadHistoryPage { thread_id, cursor } => {
                    if let Some(s) = session.as_ref() {
                        let environment = s.environment_id.clone();
                        let agent = s.agent.clone();
                        let base_url = s.base_url.clone();
                        let auth = s.auth.clone();
                        let sink = sink.clone();
                        thread::spawn(move || {
                            match fetch_thread_history_page(
                                &agent,
                                &base_url,
                                &auth,
                                &thread_id,
                                &cursor,
                            ) {
                                Ok((items, run_ids, next_cursor, has_more_history, activity)) => {
                                    sink.record_activity(&environment, &thread_id, activity);
                                    sink.emit(ClientEvent::ThreadHistoryPageLoaded {
                                        thread_id,
                                        items,
                                        run_ids,
                                        next_cursor,
                                        has_more_history,
                                    });
                                }
                                Err(error) => sink.emit(ClientEvent::ThreadHistoryPageFailed {
                                    thread_id,
                                    error: redact_sensitive_text(&error),
                                }),
                            }
                        });
                    }
                }
                ClientCommand::SearchThreads {
                    query,
                    project_ids,
                    environment_label,
                    older_settled_before,
                } => {
                    let trimmed = query.trim();
                    if trimmed.chars().count() >= 2 {
                        let bounded: String = trimmed.chars().take(200).collect();
                        let mut payload = json!({
                            "query": bounded,
                            "limit": 50,
                        });
                        if let Some(pids) = project_ids.filter(|p| !p.is_empty()) {
                            payload["projectIds"] = json!(pids);
                        }
                        if let Some(lbl) = environment_label.filter(|l| !l.is_empty()) {
                            payload["environmentLabel"] = Value::String(lbl);
                        }
                        if let Some(before) = older_settled_before.filter(|b| !b.is_empty()) {
                            payload["olderSettledBefore"] = Value::String(before);
                        }
                        call_session_rpc(
                            &mut session,
                            ("search-thr", "orchestration.searchThreads"),
                            payload,
                            Some(PendingRpc::SearchThreads { query }),
                        );
                    }
                }
                ClientCommand::LoadIssues {
                    state,
                    project_id,
                    exclude_project_ids,
                    limit,
                    merge,
                    refresh_epoch,
                } => {
                    let mut payload = json!({
                        "state": state,
                        "limit": limit.clamp(1, 200),
                    });
                    if project_id.as_deref().is_some_and(|p| !p.trim().is_empty()) {
                        insert_non_empty_str(&mut payload, "projectId", project_id);
                    } else if !exclude_project_ids.is_empty() {
                        let mut excluded: Vec<&str> = exclude_project_ids
                            .iter()
                            .map(|id| id.trim())
                            .filter(|id| !id.is_empty())
                            .collect();
                        excluded.sort_unstable();
                        excluded.dedup();
                        excluded.truncate(1000);
                        if !excluded.is_empty() {
                            payload["excludeProjectIds"] = json!(excluded);
                        }
                    }
                    request_deduped(
                        session.as_mut(),
                        ("issues", "issues.list"),
                        payload,
                        PendingRpc::Issues {
                            merge,
                            refresh_epoch,
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadIssueDetail {
                    key,
                    generation,
                    project_id,
                    tracker,
                    host,
                    scope,
                    issue_key,
                    fresh,
                } => {
                    let mut payload = json!({
                        "projectId": project_id,
                        "tracker": tracker,
                        "scope": scope,
                        "key": issue_key,
                    });
                    // An empty host is not a host, and the server refuses one.
                    if !host.trim().is_empty() {
                        payload["host"] = Value::String(host);
                    }
                    if fresh {
                        payload["refresh"] = Value::Bool(true);
                    }
                    request_deduped(
                        session.as_mut(),
                        ("issue-detail", "issues.detail"),
                        payload,
                        PendingRpc::IssueDetail { key, generation },
                        &sink,
                    );
                }
                ClientCommand::CommentOnIssue(cmd) => {
                    let cmd = *cmd;
                    let mut payload = json!({
                        "projectId": cmd.project_id,
                        "tracker": cmd.tracker,
                        "scope": cmd.scope,
                        "key": cmd.issue_key,
                        "body": cmd.body,
                    });
                    if !cmd.host.trim().is_empty() {
                        payload["host"] = Value::String(cmd.host);
                    }
                    request(
                        session.as_mut(),
                        ("issue-comment", "issues.comment"),
                        payload,
                        PendingRpc::IssueAction {
                            key: cmd.key,
                            notice: "Comment posted".to_owned(),
                        },
                        &sink,
                    );
                }
                ClientCommand::SetIssueState(cmd) => {
                    let cmd = *cmd;
                    let mut payload = json!({
                        "projectId": cmd.project_id,
                        "tracker": cmd.tracker,
                        "scope": cmd.scope,
                        "key": cmd.issue_key,
                        "state": cmd.state,
                    });
                    if !cmd.host.trim().is_empty() {
                        payload["host"] = Value::String(cmd.host);
                    }
                    request(
                        session.as_mut(),
                        ("issue-state", "issues.setState"),
                        payload,
                        PendingRpc::IssueAction {
                            key: cmd.key,
                            notice: format!("Updated issue state to {}", cmd.state),
                        },
                        &sink,
                    );
                }
                ClientCommand::LoadIssueLinkedThreads {
                    key,
                    tracker,
                    host,
                    scope,
                    issue_key,
                } => {
                    request(
                        session.as_mut(),
                        ("issue-threads", "issues.linkedThreads"),
                        json!({
                            "tracker": tracker,
                            "host": host,
                            "scope": scope,
                            "key": issue_key,
                        }),
                        PendingRpc::IssueLinkedThreads { key },
                        &sink,
                    );
                }
                ClientCommand::LinkThreadIssue(cmd) => {
                    let cmd = *cmd;
                    request(
                        session.as_mut(),
                        ("issue-link", "orchestration.dispatchCommand"),
                        json!({
                            "type": "thread.issue.link",
                            "commandId": format!("cmd-{}", Uuid::new_v4()),
                            "threadId": cmd.thread_id,
                            "projectId": cmd.project_id,
                            "tracker": cmd.tracker,
                            "host": cmd.host,
                            "scope": cmd.scope,
                            "key": cmd.issue_key,
                            "url": cmd.url,
                            "displayKey": cmd.display_key,
                            "title": cmd.title,
                            "source": cmd.source,
                        }),
                        PendingRpc::ThreadIssueLink {
                            thread_id: cmd.thread_id,
                            linked: true,
                        },
                        &sink,
                    );
                }
                ClientCommand::UnlinkThreadIssue {
                    thread_id,
                    tracker,
                    host,
                    scope,
                    issue_key,
                } => {
                    request(
                        session.as_mut(),
                        ("issue-unlink", "orchestration.dispatchCommand"),
                        json!({
                            "type": "thread.issue.unlink",
                            "commandId": format!("cmd-{}", Uuid::new_v4()),
                            "threadId": thread_id,
                            "tracker": tracker,
                            "host": host,
                            "scope": scope,
                            "key": issue_key,
                        }),
                        PendingRpc::ThreadIssueLink {
                            thread_id,
                            linked: false,
                        },
                        &sink,
                    );
                }
                ClientCommand::SubscribeWorkflows => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.subscribe_workflows();
                    }
                }
                ClientCommand::AnswerWorkflowQuestion {
                    run_id,
                    name,
                    choice,
                    reason,
                } => {
                    let mut payload = json!({
                        "runId": run_id,
                        "name": name,
                        "choice": choice,
                    });
                    if let Some(reason) = reason {
                        payload["reason"] = Value::String(reason);
                    }
                    request(
                        session.as_mut(),
                        ("wfans", "workflows.answer"),
                        payload,
                        PendingRpc::AnswerWorkflowQuestion { run_id, name },
                        &sink,
                    );
                }
                ClientCommand::ResumeWorkflow(run_id) => call_session_rpc(
                    &mut session,
                    ("wfres", "workflows.resume"),
                    json!({ "runId": run_id }),
                    Some(PendingRpc::Toast("Workflow resumed".to_owned())),
                ),
                ClientCommand::CancelWorkflow(run_id) => call_session_rpc(
                    &mut session,
                    ("wfcan", "workflows.cancel"),
                    json!({ "runId": run_id }),
                    Some(PendingRpc::Toast("Workflow cancelled".to_owned())),
                ),
                ClientCommand::LoadWorkflowDefinitions => {
                    request(
                        session.as_mut(),
                        ("wfdef", "workflows.getDefinition"),
                        json!({}),
                        PendingRpc::LoadWorkflowDefinitions,
                        &sink,
                    );
                }
                ClientCommand::SaveWorkflowDefinition { name, source } => {
                    request(
                        session.as_mut(),
                        ("wfdefsave", "workflows.saveDefinition"),
                        json!({ "name": name, "source": source }),
                        PendingRpc::SaveWorkflowDefinition { name },
                        &sink,
                    );
                }
                ClientCommand::DeleteWorkflowDefinition { name } => {
                    request(
                        session.as_mut(),
                        ("wfdefdel", "workflows.deleteDefinition"),
                        json!({ "name": name }),
                        PendingRpc::DeleteWorkflowDefinition { name },
                        &sink,
                    );
                }
                ClientCommand::SubscribeScheduledTasks => {
                    if let Some(s) = session.as_mut() {
                        let _ = s.subscribe_scheduled_tasks();
                    }
                }
                ClientCommand::SaveScheduledTask(task) => {
                    let mut payload = json!({
                        "commandId": Uuid::new_v4().to_string(),
                        "title": task.title,
                        "prompt": task.prompt,
                        "enabled": task.enabled,
                        "schedule": task.schedule,
                        "projectId": task.project_id,
                        "workspaceStrategy": task.workspace_strategy,
                        "modelSelection": task.model_selection.to_wire_json(),
                        "runtimeMode": task.runtime_mode,
                        "interactionMode": task.interaction_mode,
                        "createdBy": "user",
                        "creationSource": "web",
                    });
                    if let Some(id) = task.id {
                        payload["id"] = Value::String(id);
                        // One that was deleted meanwhile stays deleted.
                        payload["requireExisting"] = Value::Bool(true);
                    }
                    if let Some(thread_mode) = task.thread_mode {
                        payload["threadMode"] = Value::String(thread_mode);
                    }
                    if let Some(send_mode) = task.send_mode {
                        payload["sendMode"] = Value::String(send_mode);
                    }
                    if let Some(gate_script) = task.gate_script {
                        payload["gateScript"] = match gate_script {
                            Some(cmd) => Value::String(cmd),
                            None => Value::Null,
                        };
                    }
                    if task.unbind_thread {
                        payload["unbindThread"] = Value::Bool(true);
                    }
                    request(
                        session.as_mut(),
                        ("schednew", "scheduledTasks.upsert"),
                        payload,
                        PendingRpc::SaveScheduledTask,
                        &sink,
                    );
                }
                ClientCommand::ToggleScheduledTask { id, enabled } => call_session_rpc(
                    &mut session,
                    ("schedtog", "scheduledTasks.setEnabled"),
                    json!({ "id": id, "enabled": enabled }),
                    Some(PendingRpc::Toast(
                        if enabled {
                            "Task enabled"
                        } else {
                            "Task paused"
                        }
                        .to_owned(),
                    )),
                ),
                ClientCommand::RunScheduledTaskNow(id) => {
                    request(
                        session.as_mut(),
                        ("schedrun", "scheduledTasks.runNow"),
                        json!({ "id": id }),
                        PendingRpc::RunScheduledTask { id },
                        &sink,
                    );
                }
                ClientCommand::DeleteScheduledTask(id) => call_session_rpc(
                    &mut session,
                    ("scheddel", "scheduledTasks.delete"),
                    json!({ "id": id }),
                    Some(PendingRpc::Toast("Scheduled task deleted".to_owned())),
                ),
                ClientCommand::RotateScheduledTaskWebhookToken(id) => {
                    request(
                        session.as_mut(),
                        ("schedrot", "scheduledTasks.rotateWebhookToken"),
                        json!({ "id": id }),
                        PendingRpc::RotateScheduledTaskWebhookToken { id },
                        &sink,
                    );
                }
                ClientCommand::ListScheduledTaskWebhookDeliveries(id) => {
                    request(
                        session.as_mut(),
                        ("scheddlv", "scheduledTasks.listWebhookDeliveries"),
                        json!({ "id": id, "acceptAnyOutcome": true }),
                        PendingRpc::ListScheduledTaskWebhookDeliveries { id },
                        &sink,
                    );
                }
                ClientCommand::GetScheduledTaskWebhookDelivery { id, delivery_id } => {
                    request(
                        session.as_mut(),
                        ("scheddlvget", "scheduledTasks.getWebhookDelivery"),
                        json!({ "id": id, "deliveryId": delivery_id, "acceptAnyOutcome": true }),
                        PendingRpc::GetScheduledTaskWebhookDelivery { id, delivery_id },
                        &sink,
                    );
                }
                ClientCommand::LoadUsageSummary {
                    bounds,
                    await_refresh,
                    recap_id,
                } => {
                    let payload = usage_summary_payload(&bounds, await_refresh);
                    request(
                        session.as_mut(),
                        ("usage", "server.getUsageSummary"),
                        payload,
                        PendingRpc::UsageSummary { recap_id, bounds },
                        &sink,
                    );
                }
                ClientCommand::LoadStatusBarUsage { bounds, await_refresh } => {
                    let payload = usage_summary_payload(&bounds, await_refresh);
                    request(
                        session.as_mut(),
                        ("usage-sb", "server.getUsageSummary"),
                        payload,
                        PendingRpc::StatusBarUsage,
                        &sink,
                    );
                }
                ClientCommand::RefreshProviderLimits => {
                    request(
                        session.as_mut(),
                        ("limits", "server.refreshProviders"),
                        json!({
                            "limitsOnly": true,
                            "fresh": true,
                        }),
                        PendingRpc::ProviderLimits,
                        &sink,
                    );
                    if let Some(s) = session.as_mut().filter(|s| s.config_sub_id.is_none()) {
                        let _ = s.call_rpc(
                            "cfg",
                            "server.getConfig",
                            json!({}),
                            Some(PendingRpc::ServerGetConfig),
                        );
                    }
                }
                ClientCommand::LoadWrappedHistory => {
                    request(
                        session.as_mut(),
                        ("wrapped", "server.getWrappedHistory"),
                        json!({}),
                        PendingRpc::WrappedHistory,
                        &sink,
                    );
                }
                ClientCommand::GetHostResources => {
                    request(
                        session.as_mut(),
                        ("hostres", "server.getHostResources"),
                        json!({}),
                        PendingRpc::HostResources,
                        &sink,
                    );
                }
                ClientCommand::OpenInEditor { cwd, editor } => {
                    let label = crate::protocol::editor_display_label(&editor).to_owned();
                    call_session_rpc(
                        &mut session,
                        ("editor", "shell.openInEditor"),
                        json!({
                            "cwd": cwd,
                            "editor": editor,
                        }),
                        Some(PendingRpc::Toast(format!("Opened in {label}"))),
                    );
                }
            }
        }

        // Drain queued UI/RPC commands in a burst (up to 16) before blocking on ws.read().
        if handled_cmd
            && consecutive_cmds < 16
            && let Ok(more) = cmd_rx.try_recv()
        {
            next_cmd = Some(more);
            consecutive_cmds += 1;
            continue;
        }
        consecutive_cmds = 0;

        // Background cold-start / offline auto-reconnect loop: keeps trying with exponential
        // backoff while Wi-Fi is away instead of dropping the warm-cached workspace to Disconnected.
        if session.is_none()
            && pending_connect_retry
                .as_ref()
                .is_some_and(|r| Instant::now() >= r.next_at)
            && let Some(mut retry) = pending_connect_retry.take()
        {
            let outcome = match &retry.kind {
                PendingConnectRetry::Direct(cfg) => connect_session(cfg.clone(), true, &sink),
                PendingConnectRetry::T3Connect(t3) => connect_t3_connect_session(
                    &relay_agent,
                    connect_cfg.clone(),
                    t3.account.clone(),
                    &mut latest_cloud_client_token,
                    Arc::clone(&t3.dpop_key),
                    t3.environment_id.clone(),
                    t3.label.clone(),
                    t3.cached_session.clone(),
                    &mut relay_dpop_cache,
                    true,
                    &sink,
                ),
                PendingConnectRetry::Ssh {
                    target,
                    auth_mode,
                    credential,
                    expected_environment_id,
                } => connect_via_ssh_tunnel(
                    &mut ssh_manager,
                    &mut active_ssh_target,
                    &SshConnectParams {
                        target,
                        auth_mode: *auth_mode,
                        credential,
                        ssh_password: None,
                        expected_environment_id: expected_environment_id.as_deref(),
                    },
                    &sink,
                ),
                PendingConnectRetry::MultiRoute { routes, .. } => connect_multi_route(
                    routes,
                    &relay_agent,
                    &connect_cfg,
                    &mut latest_cloud_client_token,
                    &mut relay_dpop_cache,
                    &mut ssh_manager,
                    &mut active_ssh_target,
                    &sink,
                ),
            };
            match outcome {
                ConnectOutcome::Connected(s) => session = Some(*s),
                ConnectOutcome::Offline(detail) => {
                    let label = retry.label();
                    retry.backoff_next();
                    pending_connect_retry = Some(retry);
                    sink.emit(ClientEvent::ConnectionOffline { label, detail });
                }
                ConnectOutcome::Failed => {}
            }
        }

        // Auto-reconnect WebSocket with environment identity re-verification, exponential backoff,
        // and proactive 1-hour T3 Connect relay session re-minting (never self-renewing on host).
        let mut drop_revoked_session = false;
        if let Some(s) = session.as_mut() {
            let now = Instant::now();
            let needs_connect_renewal = s.renewal_retry_at.is_none_or(|due| now >= due)
                && matches!(
                    &s.auth,
                    SessionAuth::Dpop { connect, .. }
                        if now + Duration::from_secs(300) >= connect.expires_at
                );
            if needs_connect_renewal {
                match try_renew_t3_connect(
                    &relay_agent,
                    s,
                    &mut latest_cloud_client_token,
                    &mut relay_dpop_cache,
                    &sink,
                ) {
                    RenewOutcome::Renewed => {
                        // Force a fresh WS ticket bound to the renewed DPoP session if disconnected.
                        if s.ws.is_none() && s.reconnect_at.is_none() {
                            s.reconnect_at = Some(Instant::now());
                        }
                    }
                    RenewOutcome::ApprovalPending => drop_revoked_session = true,
                    RenewOutcome::Revoked(err) => {
                        drop_revoked_session = true;
                        sink.emit(ClientEvent::SessionRevoked(format!(
                            "T3 Connect session expired and could not be renewed through relay ({err})."
                        )));
                    }
                    RenewOutcome::Transient(_) => {
                        // Wi-Fi offline or relay temporarily unreachable: NEVER drop or revoke the
                        // session! Keep the workspace open and retry renewal with exponential backoff.
                        s.schedule_renewal_retry();
                        let expired_already = matches!(
                            &s.auth,
                            SessionAuth::Dpop { connect, .. } if Instant::now() >= connect.expires_at
                        );
                        if expired_already && s.ws.is_some() {
                            if let Some(mut ws) = s.ws.take() {
                                set_nonblocking(&ws, false);
                                let _ = ws.close(None);
                            }
                            s.handle_ws_drop(&sink);
                        }
                    }
                }
            }

            if !drop_revoked_session
                && s.ws.is_none()
                && let Some(due) = s.reconnect_at
                && Instant::now() >= due
            {
                s.reconnect_at = None;
                // Rebuild the pooled HTTP agent so stale pre-sleep sockets never hang reconnects.
                s.agent = build_http_agent(5, 30);
                let mut identity_ok = fetch_descriptor_fresh(&s.base_url)
                    .map(|d| d.environment_id == s.environment_id)
                    .unwrap_or(false);
                // If an SSH tunnel died while Wi-Fi was away, transparently restart it on reconnect.
                if !identity_ok
                    && let Some(target) = active_ssh_target.as_ref()
                    && !ssh_manager.is_primary_alive()
                    && let SshTunnelStartOutcome::Ready(info) =
                        ssh_manager.start_tunnel(target.clone(), None)
                {
                    s.base_url = format!("http://127.0.0.1:{}", info.local_port);
                    sink.emit(ClientEvent::SshTunnelUpdated(Some(info)));
                    identity_ok = fetch_descriptor_fresh(&s.base_url)
                        .map(|d| d.environment_id == s.environment_id)
                        .unwrap_or(false);
                    if identity_ok {
                        s.renew_browser();
                    }
                }
                // If the host server restarted and its Cloudflare tunnel rotated (HTTP 530),
                // re-resolve the managed endpoint via the T3 Connect relay before reconnecting WS.
                // Skip this when on an unreachable direct LAN T3 Connect route with fallback routes
                // so we fail over straight to Relay without probing the dead LAN IP twice.
                let prefer_route_failover = s.ws_base_url.is_none() && s.routes.len() > 1;
                if !identity_ok
                    && !prefer_route_failover
                    && matches!(s.auth, SessionAuth::Dpop { .. })
                {
                    match try_renew_t3_connect(
                        &relay_agent,
                        s,
                        &mut latest_cloud_client_token,
                        &mut relay_dpop_cache,
                        &sink,
                    ) {
                        RenewOutcome::Renewed => {
                            identity_ok = fetch_descriptor_fresh(&s.base_url)
                                .map(|d| d.environment_id == s.environment_id)
                                .unwrap_or(false);
                        }
                        RenewOutcome::ApprovalPending => drop_revoked_session = true,
                        RenewOutcome::Revoked(err) => {
                            drop_revoked_session = true;
                            sink.emit(ClientEvent::SessionRevoked(format!(
                                "T3 Connect session revoked during reconnect ({err})."
                            )));
                        }
                        RenewOutcome::Transient(_) => {}
                    }
                }
                if !drop_revoked_session && identity_ok {
                    // On modern servers that support `resumeFrom`, check/load the gzipped HTTP
                    // shell snapshot concurrently with `open_websocket` so large disconnect gaps
                    // catch up during the WS handshake instead of ping-ponging through
                    // `snapshot-required`.
                    let pipeline_shell_resume = |sess: &Session| {
                        let can_resume_http = sess.shell_event_log_id.is_some()
                            || sess.shell_older_settled
                            || sess.shell_thread_families;
                        if !can_resume_http {
                            let ws_res = open_websocket(
                                &sess.agent,
                                &sess.base_url,
                                sess.ws_base_url.as_deref(),
                                sess.connection_method,
                                &sess.auth,
                            );
                            return (ws_res, None);
                        }
                        let (ws_res, shell_res) = thread::scope(|scope| {
                            let ws_h = scope.spawn(|| {
                                open_websocket(
                                    &sess.agent,
                                    &sess.base_url,
                                    sess.ws_base_url.as_deref(),
                                    sess.connection_method,
                                    &sess.auth,
                                )
                            });
                            let shell_h = scope.spawn(|| {
                                let fresh = build_fresh_http_agent(4, 20);
                                fetch_shell_unless_resumable(
                                    &fresh,
                                    &sess.base_url,
                                    &sess.auth,
                                    sess.shell_older_settled,
                                    Some((
                                        sess.shell_sequence,
                                        sess.shell_event_log_id.as_deref(),
                                    )),
                                )
                            });
                            (
                                ws_h.join().unwrap_or_else(|_| {
                                    Err(HttpCallError::Other(
                                        "WebSocket connect thread panicked".to_owned(),
                                    ))
                                }),
                                shell_h.join().unwrap_or_else(|_| {
                                    Err(HttpCallError::Other(
                                        "Shell resume check thread panicked".to_owned(),
                                    ))
                                }),
                            )
                        });
                        let loaded_snap = match shell_res {
                            Ok(ShellHttpAnswer::Snapshot(snap)) => Some(snap),
                            Ok(ShellHttpAnswer::Resumable) | Err(_) => None,
                        };
                        (ws_res, loaded_snap)
                    };

                    let (ws_attempt, preloaded_shell) = match pipeline_shell_resume(s) {
                        (Ok(sock), snap) => (Ok(sock), snap),
                        (Err(HttpCallError::Unauthorized(_)), _)
                            if matches!(s.auth, SessionAuth::Dpop { .. }) =>
                        {
                            // T3 Connect host session expired: re-mint via relay once before declaring revoked.
                            match try_renew_t3_connect(
                                &relay_agent,
                                s,
                                &mut latest_cloud_client_token,
                                &mut relay_dpop_cache,
                                &sink,
                            ) {
                                RenewOutcome::Renewed => pipeline_shell_resume(s),
                                RenewOutcome::ApprovalPending => {
                                    drop_revoked_session = true;
                                    (Err(HttpCallError::Other("approval pending".to_owned())), None)
                                }
                                RenewOutcome::Revoked(err) => {
                                    (Err(HttpCallError::Unauthorized(err)), None)
                                }
                                RenewOutcome::Transient(err) => {
                                    // Never treat an offline/network error during renewal as Unauthorized!
                                    (Err(HttpCallError::Other(err)), None)
                                }
                            }
                        }
                        (Err(err), _) => (Err(err), None),
                    };

                    if !drop_revoked_session {
                        match ws_attempt {
                            Ok(sock) => {
                                s.ws = Some(sock);
                                s.reconnect_attempts = 0;
                                s.reset_ws_transport_state();
                                let allow_http_fallback = if let Some(snap) = preloaded_shell {
                                    s.shell_sequence = snap.snapshot_sequence;
                                    if snap.event_log_id.is_some() {
                                        s.shell_event_log_id = snap.event_log_id.clone();
                                    }
                                    s.shell_project_identities = snap
                                        .project_identities
                                        .clone()
                                        .map(|id| (snap.snapshot_sequence, id));
                                    sink.emit(ClientEvent::ShellLoaded(snap));
                                    false
                                } else {
                                    true
                                };
                                s.resubscribe_all_streams_with_shell_fallback(allow_http_fallback);
                                sink.emit(ClientEvent::WsStatus(true));
                            }
                            Err(HttpCallError::Unauthorized(err)) => {
                                if !try_failover_session_routes(
                                    s,
                                    &relay_agent,
                                    &connect_cfg,
                                    &mut latest_cloud_client_token,
                                    &mut relay_dpop_cache,
                                    &mut ssh_manager,
                                    &mut active_ssh_target,
                                    &sink,
                                ) {
                                    drop_revoked_session = true;
                                    sink.emit(ClientEvent::SessionRevoked(format!(
                                        "Session revoked during reconnect ({err})."
                                    )));
                                } else {
                                    probe_gen = probe_gen.wrapping_add(1);
                                }
                            }
                            Err(_) => {
                                if try_failover_session_routes(
                                    s,
                                    &relay_agent,
                                    &connect_cfg,
                                    &mut latest_cloud_client_token,
                                    &mut relay_dpop_cache,
                                    &mut ssh_manager,
                                    &mut active_ssh_target,
                                    &sink,
                                ) {
                                    probe_gen = probe_gen.wrapping_add(1);
                                } else {
                                    s.schedule_reconnect();
                                }
                            }
                        }
                    }
                } else if !drop_revoked_session {
                    if try_failover_session_routes(
                        s,
                        &relay_agent,
                        &connect_cfg,
                        &mut latest_cloud_client_token,
                        &mut relay_dpop_cache,
                        &mut ssh_manager,
                        &mut active_ssh_target,
                        &sink,
                    ) {
                        probe_gen = probe_gen.wrapping_add(1);
                    } else {
                        s.schedule_reconnect();
                    }
                }
            }

            s.outbox.give_up_unsent(Instant::now());

            // Idle-only client pings + dead-socket / wake-probe timeout detection
            // (matches `withIdleOnlyClientPings` in `packages/client-runtime/src/rpc/session.ts`).
            if s.ws.is_some() {
                const IDLE_PING_INTERVAL: Duration = Duration::from_secs(5);
                const PING_TIMEOUT: Duration = Duration::from_secs(15);
                const PROBE_REPLY_GRACE: Duration = Duration::from_secs(5);
                let now = Instant::now();
                let wake_probe_expired = s.wake_probe_deadline.is_some_and(|dl| now >= dl);
                let ping_timed_out = s.first_ping_sent_at.is_some_and(|first_ping| {
                    let deadline =
                        (s.last_inbound_at + PING_TIMEOUT).max(first_ping + PROBE_REPLY_GRACE);
                    now >= deadline
                });
                if wake_probe_expired || ping_timed_out {
                    s.abandon_socket();
                    sink.emit(ClientEvent::WsStatus(false));
                } else if let Some(first_ping) = s.first_ping_sent_at {
                    let last_ping = s.last_ping_sent_at.unwrap_or(first_ping);
                    if now.duration_since(last_ping) >= IDLE_PING_INTERVAL {
                        s.last_ping_sent_at = Some(now);
                        let _ = s.send_ws_json(&json!({ "_tag": "Ping" }));
                    }
                } else if now.duration_since(s.last_inbound_at) >= IDLE_PING_INTERVAL {
                    s.first_ping_sent_at = Some(now);
                    s.last_ping_sent_at = Some(now);
                    let _ = s.send_ws_json(&json!({ "_tag": "Ping" }));
                }
            }

            #[cfg(unix)]
            let mut should_poll_wait = false;
            #[cfg(unix)]
            if s.ws.is_some() {
                s.ensure_nonblocking_ws();
                for _ in 0..64 {
                    let Some(result) = s.ws.as_mut().map(|ws| ws.read()) else {
                        break;
                    };
                    match result {
                        Ok(msg @ (Message::Text(_) | Message::Binary(_))) => {
                            s.note_inbound_frame();
                            let frame = match &msg {
                                Message::Text(txt) => Some(txt.as_str()),
                                Message::Binary(bytes) => std::str::from_utf8(bytes.as_ref()).ok(),
                                _ => None,
                            };
                            if let Some(frame) = frame
                                && let Some(full) = s.frame_assembler.push_frame(frame)
                            {
                                handle_ws_message(s, &full, &sink);
                                if s.needs_shell_http_refresh {
                                    spawn_shell_http_refresh(session_gen, s, &internal_tx, &wake_tx);
                                }
                            }
                            // Any command handler inside `handle_ws_message` may have switched the
                            // socket back to blocking for an outbound ack/RPC; restore nonblocking.
                            s.ensure_nonblocking_ws();
                        }
                        Ok(Message::Ping(payload)) => {
                            s.note_inbound_frame();
                            s.ensure_blocking_ws();
                            if let Some(ws) = s.ws.as_mut() {
                                let _ = ws.send(Message::Pong(payload));
                            }
                            s.ensure_nonblocking_ws();
                        }
                        Ok(Message::Pong(_)) => {
                            s.note_inbound_frame();
                        }
                        Err(tungstenite::Error::Io(ref io_err))
                            if matches!(
                                io_err.kind(),
                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                            ) =>
                        {
                            should_poll_wait = true;
                            break;
                        }
                        Ok(Message::Close(_)) | Err(_) => {
                            s.handle_ws_drop(&sink);
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            }

            #[cfg(unix)]
            if should_poll_wait && !drop_revoked_session && s.ws.is_some() {
                // Drain wake pipe BEFORE re-checking command/internal channels so a send racing
                // with us either lands before our re-check or writes a fresh wake byte into the pipe.
                wake_rx.drain();
                match cmd_rx.try_recv() {
                    Ok(c) => {
                        next_cmd = Some(c);
                        should_poll_wait = false;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                if should_poll_wait
                    && let Ok(ev) = internal_rx.try_recv()
                {
                    next_internal = Some(ev);
                    should_poll_wait = false;
                }
                if should_poll_wait
                    && let Some(ws) = s.ws.as_ref()
                {
                    let wait_dur = next_ws_wait_timeout(s, Instant::now());
                    wait_socket_or_wake(ws, &wake_rx, wait_dur);
                }
            }

            #[cfg(not(unix))]
            {
                let read_result = s.ws.as_mut().map(|ws| ws.read());

                if let Some(result) = read_result {
                    match result {
                        Ok(msg @ (Message::Text(_) | Message::Binary(_))) => {
                            s.note_inbound_frame();
                            let frame = match &msg {
                                Message::Text(txt) => Some(txt.as_str()),
                                Message::Binary(bytes) => std::str::from_utf8(bytes.as_ref()).ok(),
                                _ => None,
                            };
                            if let Some(frame) = frame
                                && let Some(full) = s.frame_assembler.push_frame(frame)
                            {
                                handle_ws_message(s, &full, &sink);
                                if s.needs_shell_http_refresh {
                                    spawn_shell_http_refresh(session_gen, s, &internal_tx, &wake_tx);
                                }
                            }
                        }
                        Ok(Message::Ping(payload)) => {
                            s.note_inbound_frame();
                            if let Some(ws) = s.ws.as_mut() {
                                let _ = ws.send(Message::Pong(payload));
                            }
                        }
                        Ok(Message::Pong(_)) => {
                            s.note_inbound_frame();
                        }
                        Err(tungstenite::Error::Io(ref io_err))
                            if matches!(
                                io_err.kind(),
                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                            ) =>
                        {
                            s.tune_idle_read_timeout(Instant::now());
                        }
                        Ok(Message::Close(_)) | Err(_) => s.handle_ws_drop(&sink),
                        Ok(_) => {}
                    }
                }
            }
        }
        if drop_revoked_session {
            session = None;
        }
    }
}

#[cfg(unix)]
fn next_ws_wait_timeout(s: &Session, now: Instant) -> Duration {
    const IDLE_PING_INTERVAL: Duration = Duration::from_secs(5);
    const PING_TIMEOUT: Duration = Duration::from_secs(15);
    const PROBE_REPLY_GRACE: Duration = Duration::from_secs(5);

    let mut deadline = if let Some(first_ping) = s.first_ping_sent_at {
        let next_ping = s.last_ping_sent_at.unwrap_or(first_ping) + IDLE_PING_INTERVAL;
        let ping_timeout = (s.last_inbound_at + PING_TIMEOUT).max(first_ping + PROBE_REPLY_GRACE);
        next_ping.min(ping_timeout)
    } else {
        s.last_inbound_at + IDLE_PING_INTERVAL
    };
    if let Some(probe) = s.wake_probe_deadline {
        deadline = deadline.min(probe);
    }
    if let Some(retry) = s.renewal_retry_at {
        deadline = deadline.min(retry);
    }
    if let super::SessionAuth::Dpop { connect, .. } = &s.auth {
        let renew_at = connect
            .expires_at
            .checked_sub(Duration::from_secs(300))
            .unwrap_or(now);
        deadline = deadline.min(renew_at);
    }
    let mut wait = deadline.saturating_duration_since(now);
    if !s.outbox_is_empty() {
        wait = wait.min(Duration::from_millis(250));
    }
    wait.clamp(Duration::from_millis(1), Duration::from_secs(5))
}

fn turn_item_answer(key: &RuntimeKey, answer: Value) -> Value {
    json!({ "threadId": key.thread_id, "turnItemId": key.request_id, "answer": answer })
}

/// Sends the answer to something an agent asked. Either way it ends in
/// [`ClientEvent::RuntimeResponseFinished`], so an answer that never left is not taken for sent.
fn answer_request(
    session: Option<&mut Session>,
    (prefix, method): (&str, &str),
    payload: Value,
    key: RuntimeKey,
    sink: &EventSink,
) {
    let sent = session
        .ok_or_else(|| "No active session".to_owned())
        .and_then(|s| {
            s.call_rpc(
                prefix,
                method,
                payload,
                Some(PendingRpc::RuntimeResponse(key.clone())),
            )
        });
    if let Err(error) = sent {
        sink.emit(ClientEvent::RuntimeResponseFinished {
            key,
            result: Err(redact_sensitive_text(&error)),
        });
    }
}

pub(super) fn rollback_command(
    thread_id: &str,
    scope_id: &str,
    checkpoint_id: &str,
    restore_files: bool,
) -> Value {
    json!({
        "type": "checkpoint.rollback",
        "commandId": Uuid::new_v4().to_string(),
        "threadId": thread_id,
        "scopeId": scope_id,
        "checkpointId": checkpoint_id,
        "restoreFiles": restore_files,
    })
}

fn fetch_thread_with_recovery(
    session: &mut Session,
    thread_id: &str,
    mut connect_ctx: Option<RelayCtx<'_>>,
    sink: &EventSink,
) -> Result<ThreadDetailSnapshot, String> {
    let first_err = match fetch_thread(
        &session.agent,
        &session.base_url,
        &session.auth,
        thread_id,
    ) {
        Ok(detail) => return Ok(detail),
        Err(err) => err,
    };

    if !is_transient_connect_error(&first_err) && !first_err.contains("HTTP 401") {
        return Err(first_err);
    }

    // For T3 Connect sessions, a Cloudflare 530 or 401 often means the host restarted its tunnel
    // or the host DPoP session rolled over. Refresh the managed endpoint once before retrying.
    if matches!(session.auth, SessionAuth::Dpop { .. })
        && let Some((relay_agent, latest_token, relay_cache)) = connect_ctx.as_mut()
        && renew_t3_connect_session(relay_agent, session, latest_token, relay_cache, sink).is_ok()
    {
        // Tunnel endpoint or DPoP token changed; reopen WS cleanly on the next tick.
        session.ws = None;
        session.reconnect_at = Some(Instant::now());
        if let Ok(detail) =
            fetch_thread(&session.agent, &session.base_url, &session.auth, thread_id)
        {
            return Ok(detail);
        }
    }

    thread::sleep(Duration::from_millis(350));
    fetch_thread(&session.agent, &session.base_url, &session.auth, thread_id).map_err(|_| first_err)
}

pub(super) fn load_and_subscribe_thread(
    session: &mut Session,
    thread_id: &str,
    sink: &EventSink,
) {
    load_and_subscribe_thread_inner(session, thread_id, None, None, sink, false);
}

/// Builds the server-validated `workspaceStrategy` wire payload for `orchestration.launchThread`.
/// Server `ThreadLaunchService.resolveClientWorkspaceStrategy` requires a non-empty `baseRef`
/// whenever `type === "worktree"`.
pub(crate) fn build_launch_workspace_strategy(
    use_worktree: bool,
    worktree_base_ref: Option<&str>,
) -> Value {
    if !use_worktree {
        return json!({ "type": "root" });
    }
    let base_ref = worktree_base_ref
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .unwrap_or("HEAD");
    if base_ref.eq_ignore_ascii_case("HEAD") {
        json!({
            "type": "worktree",
            "baseRef": "HEAD",
        })
    } else {
        json!({
            "type": "worktree",
            "baseRef": base_ref,
            "startFromOrigin": true,
        })
    }
}

fn load_thread_diff(
    session: Option<&mut Session>,
    thread_id: &str,
    scope: &DiffScope,
    cwd: Option<String>,
    last_turn: u32,
) -> Result<(), String> {
    let cwd = cwd.filter(|c| !c.trim().is_empty());
    let scoped = || PendingRpc::ScopedDiff { thread_id: thread_id.to_owned(), scope: scope.clone() };
    let preview = ("rdiff", "review.getDiffPreview");
    let folder = || cwd.clone().ok_or_else(|| "This thread has no folder on the server.".to_owned());
    let (rpc, payload, pending) = match scope {
        DiffScope::Turn(turn) => (
            ("diff", "orchestration.getTurnDiff"),
            json!({
                "threadId": thread_id,
                "fromTurnCount": turn.saturating_sub(1),
                "toTurnCount": turn,
            }),
            scoped(),
        ),
        DiffScope::Uncommitted => {
            (preview, json!({ "cwd": folder()?, "sourceKind": "working-tree" }), scoped())
        }
        DiffScope::Commit(sha) => {
            (preview, json!({ "cwd": folder()?, "commitSha": sha }), scoped())
        }
        DiffScope::All => match &cwd {
            Some(cwd) => (
                preview,
                json!({ "cwd": cwd }),
                PendingRpc::ReviewDiffPreview {
                    thread_id: thread_id.to_owned(),
                    fallback_turn_count: last_turn,
                },
            ),
            None => (
                ("diff", "orchestration.getFullThreadDiff"),
                json!({ "threadId": thread_id, "toTurnCount": last_turn }),
                PendingRpc::GetThreadDiff { thread_id: thread_id.to_owned() },
            ),
        },
    };
    session
        .and_then(|s| s.call_rpc(rpc.0, rpc.1, payload, Some(pending)).ok())
        .map(|_| ())
        .ok_or_else(|| "Couldn’t reach the server to load the changes.".to_owned())
}

fn build_message_with_context_threads(
    text: String,
    context_threads: Vec<(String, String, String)>,
) -> (String, Vec<Value>) {
    let (mut final_text, mut context_records) = lift_line_notes(&text);
    let mut seen_ctx_ids: HashSet<String> = HashSet::new();
    for (env_id, ctx_tid, ctx_title) in context_threads {
        let clean_id: String = ctx_tid
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                    ch
                } else {
                    '-'
                }
            })
            .collect();
        let ctx_id = format!("thread_{clean_id}");
        if !seen_ctx_ids.insert(ctx_id.clone()) {
            continue;
        }
        let label = ctx_title
            .replace(['[', ']', '\\', '\r', '\n'], " ")
            .trim()
            .to_owned();
        let label = if label.is_empty() {
            "Side chat".to_owned()
        } else {
            label.chars().take(120).collect()
        };
        let href = format!("t3-context://v1/thread/{ctx_id}");
        if !final_text.contains(&href) {
            let chip = format!("[{label}]({href})");
            if final_text.is_empty() {
                final_text = chip;
            } else {
                final_text = format!("{chip}\n\n{final_text}");
            }
        }
        context_records.push(json!({
            "version": 1,
            "kind": "thread",
            "contextId": ctx_id,
            "label": label,
            "environmentId": env_id,
            "threadId": ctx_tid,
            "title": label,
        }));
    }
    (final_text, context_records)
}

fn load_and_subscribe_thread_inner(
    session: &mut Session,
    thread_id: &str,
    after_sequence: Option<u64>,
    connect_ctx: Option<RelayCtx<'_>>,
    sink: &EventSink,
    is_side_chat: bool,
) {
    // Always record the target thread before fetching so WS fallback and auto-reconnect
    // immediately restore this thread even if the initial snapshot hits a transient blip.
    if is_side_chat {
        session.desired_side_threads.insert(thread_id.to_owned());
    } else {
        session.subscribed_thread_id = Some(thread_id.to_owned());
    }
    if let Some(seq) = after_sequence {
        session.thread_sequences.insert(thread_id.to_owned(), seq);
    } else {
        session.thread_sequences.remove(thread_id);
    }
    let effective_after = after_sequence;

    // Fast path: when the persistent WebSocket is live, subscribe directly without blocking
    // `worker_loop` on a separate HTTP GET. `orchestration.subscribeThread` streams the same
    // bounded snapshot (or incremental catch-up when `after_sequence` is supplied from a saved
    // idle copy) + live deltas on the warm socket and never stalls `LaunchThread` / `SendMessage`.
    if session.ws.is_some() {
        let sub_res = if is_side_chat {
            session.subscribe_side_thread(thread_id, effective_after)
        } else {
            session.subscribe_thread(thread_id, effective_after)
        };
        if sub_res.is_ok() {
            return;
        }
    }

    match fetch_thread_with_recovery(session, thread_id, connect_ctx, sink) {
        Ok(detail) => {
            let seq = detail.snapshot_sequence;
            session.thread_sequences.insert(thread_id.to_owned(), seq);
            emit_thread_projection(
                &session.environment_id,
                thread_id,
                &detail.projection,
                detail.history_cursor,
                detail.has_more_history,
                Some(seq),
                sink,
            );
            if session.ws.is_some() {
                let _ = if is_side_chat {
                    session.subscribe_side_thread(thread_id, Some(seq))
                } else {
                    session.subscribe_thread(thread_id, Some(seq))
                };
            }
        }
        Err(err) => {
            if session.ws.is_none() && session.reconnect_at.is_none() {
                session.reconnect_at = Some(Instant::now());
            }
            let kind = if is_side_chat { "side chat" } else { "thread" };
            sink.emit(ClientEvent::Error(format!("Failed to load {kind}: {err}")));
        }
    }
}

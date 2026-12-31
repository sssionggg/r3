#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
#[cfg(unix)]
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::WebSocket;
use url::Url;

use crate::protocol::{
    ACCESS_TOKEN_TYPE, AuthSessionState, BOOTSTRAP_TOKEN_TYPE, DEFAULT_SOCKET_ACK_WINDOW,
    EnvironmentDescriptor, ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION,
    SOCKET_ACK_WINDOW_QUERY_PARAM, SOCKET_FRAME_PARTS_QUERY_PARAM, ShellSnapshot,
    SocketFrameAssembler, TOKEN_EXCHANGE_GRANT_TYPE, ThreadDetailSnapshot, ThreadHistoryPage,
    TimelineItem, TokenExchangeResponse, WebSocketTicketResponse, expand_shell_wire_ids_only,
    extract_history_page_items, is_loopback_host, pick_initial_thread, redact_sensitive_text,
    resolve_ack_window,
};
use crate::storage::{PersistedConnectHostSession, load_cached_server_config};
use crate::t3_connect::{
    CachedRelayDpopToken, DpopKeyPair, HostCloudLinkState, PersistedCloudAccount,
    RELAY_SCOPE_CONNECT, RELAY_SCOPE_STATUS, T3ConnectConfig, clerk_mint_relay_jwt,
    is_permanent_connect_auth_error, is_transient_connect_error, read_http_body_bounded,
    read_json_bounded, relay_connect_environment,
    relay_create_environment_link_challenge, relay_exchange_dpop_token, relay_link_environment,
};

use super::outbox::Outbox;
use super::worker::load_and_subscribe_thread;
use super::{
    AuthMode, ClientEvent, ConnectConfig, EventSink, Session, SessionAuth,
    T3ConnectSessionContext, emit_thread_projection,
};

/// Caps JSON response bodies read from HTTP endpoints so an untrusted server cannot exhaust memory.
const MAX_DESCRIPTOR_JSON_BYTES: u64 = 1024 * 1024;
const MAX_HTTP_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SNAPSHOT_JSON_BYTES: u64 = 64 * 1024 * 1024;

/// Reads a JSON response body, distinguishing retryable transport/IO read errors (`Err((true, ..))`)
/// from non-retryable payload-size or JSON decode errors (`Err((false, ..))`).
fn read_json_response<T: DeserializeOwned>(
    resp: ureq::Response,
    max_bytes: u64,
    label: &str,
) -> Result<T, (bool, String)> {
    let bytes = read_http_body_bounded(resp, max_bytes).map_err(|e| match e {
        crate::t3_connect::BoundedBodyError::TooLarge(_) => (false, format!("Invalid {label}: {e}")),
        crate::t3_connect::BoundedBodyError::Io(io_err) => {
            (true, format!("Network error reading {label}: {io_err}"))
        }
    })?;
    serde_json::from_slice(&bytes).map_err(|e| (false, format!("Invalid {label}: {e}")))
}

enum IdempotentHttpError {
    Status { code: u16, err: HttpCallError },
    Other(HttpCallError),
}

impl IdempotentHttpError {
    fn into_http_call_error(self) -> HttpCallError {
        match self {
            Self::Status { err, .. } | Self::Other(err) => err,
        }
    }

    fn into_message(self) -> String {
        self.into_http_call_error().message()
    }
}

/// Executes an idempotent HTTP request with stale-keepalive recovery.
///
/// `ureq` 2.x fails immediately without retrying when a pooled idle socket has been closed or
/// reset by the server (`ECONNRESET`/`BrokenPipe`/`UnexpectedEof`, e.g. after Node's 5s keep-alive
/// timeout or LAN/relay idle drops). Attempt 0 uses `agent`; attempt 1 immediately redials on a
/// fresh non-pooled agent (`max_idle_connections(0)`); attempt 2 retries once more after 250ms.
/// Auth headers (including single-use DPoP proofs) are freshly signed on every attempt.
fn call_idempotent_http<T>(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    auth: &SessionAuth,
    read_secs: u64,
    configure: impl Fn(ureq::Request) -> ureq::Request,
    read_body: impl Fn(ureq::Response) -> Result<T, (bool, String)>,
) -> Result<T, IdempotentHttpError> {
    const MAX_ATTEMPTS: usize = 3;
    const RETRY_BACKOFF_MS: u64 = 250;

    let mut last_err: Option<IdempotentHttpError> = None;
    for attempt in 0..MAX_ATTEMPTS {
        if attempt >= 2 {
            thread::sleep(Duration::from_millis(RETRY_BACKOFF_MS));
        }
        let fresh_agent;
        let active_agent = if attempt == 0 {
            agent
        } else {
            fresh_agent = build_fresh_http_agent(8, read_secs);
            &fresh_agent
        };
        let req = configure(active_agent.request(method, url).timeout(Duration::from_secs(read_secs)));
        let authed = apply_http_auth(req, method, url, auth).map_err(IdempotentHttpError::Other)?;
        match authed.call() {
            Ok(resp) => match read_body(resp) {
                Ok(val) => return Ok(val),
                Err((true, msg)) if attempt + 1 < MAX_ATTEMPTS => {
                    last_err = Some(IdempotentHttpError::Other(HttpCallError::Other(
                        redact_sensitive_text(&msg),
                    )));
                    continue;
                }
                Err((_, msg)) => {
                    return Err(IdempotentHttpError::Other(HttpCallError::Other(
                        redact_sensitive_text(&msg),
                    )));
                }
            },
            Err(err) => {
                let (retryable, status_code) = match &err {
                    ureq::Error::Transport(_) => (true, None),
                    ureq::Error::Status(code, _) => (
                        matches!(*code, 408 | 500 | 502 | 503 | 504),
                        Some(*code),
                    ),
                };
                let classified = classify_http_error(err);
                let wrapped = match status_code {
                    Some(code) => IdempotentHttpError::Status {
                        code,
                        err: classified,
                    },
                    None => IdempotentHttpError::Other(classified),
                };
                if retryable && attempt + 1 < MAX_ATTEMPTS {
                    last_err = Some(wrapped);
                    continue;
                }
                return Err(wrapped);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        IdempotentHttpError::Other(HttpCallError::Other("Network error".to_owned()))
    }))
}

/// Builds a non-redirecting HTTP agent so `Authorization` / `DPoP` headers cannot leak off-origin.
pub(super) fn build_http_agent(connect_secs: u64, read_secs: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(connect_secs))
        .timeout_read(Duration::from_secs(read_secs))
        .timeout_write(Duration::from_secs(10))
        .build()
}

/// Builds a non-redirecting, non-pooling HTTP agent for fresh connections (avoiding `ureq` 2.x's
/// stale pooled-socket `server_closed()?` failure after idle keep-alive timeouts or LAN resets).
pub(super) fn build_fresh_http_agent(connect_secs: u64, read_secs: u64) -> ureq::Agent {
    build_fresh_upload_agent(connect_secs, 10, read_secs)
}

/// Builds a non-redirecting, non-pooling HTTP agent with explicit write/read timeouts for
/// streaming uploads (where `ureq` 2.x never retries a non-empty `POST` on a recycled socket and
/// a slow remote/relay link can outlast the default 10s write / 30s read timeouts).
pub(super) fn build_fresh_upload_agent(
    connect_secs: u64,
    write_secs: u64,
    read_secs: u64,
) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .max_idle_connections(0)
        .timeout_connect(Duration::from_secs(connect_secs))
        .timeout_write(Duration::from_secs(write_secs))
        .timeout_read(Duration::from_secs(read_secs))
        .build()
}

fn oauth_token_exchange_form(subject_token: &str) -> [(&str, &str); 7] {
    [
        ("grant_type", TOKEN_EXCHANGE_GRANT_TYPE),
        ("subject_token", subject_token.trim()),
        ("subject_token_type", BOOTSTRAP_TOKEN_TYPE),
        ("requested_token_type", ACCESS_TOKEN_TYPE),
        ("client_label", "r3"),
        ("client_device_type", "desktop"),
        ("client_os", std::env::consts::OS),
    ]
}

pub(super) fn mint_clerk_jwt_with_rotation(
    relay_agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &mut PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    sink: &EventSink,
) -> Result<String, String> {
    if let Some(tok) = latest_client_token.as_ref() {
        account.client_token = tok.clone();
    }
    let (clerk_jwt, rotated) = clerk_mint_relay_jwt(relay_agent, cfg, account)?;
    if let Some(new_tok) = rotated {
        account.client_token = new_tok.clone();
        *latest_client_token = Some(new_tok.clone());
        sink.emit(ClientEvent::CloudAccountTokenRotated(new_tok));
    }
    Ok(clerk_jwt)
}

pub fn normalize_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Enter a T3 server URL (for example http://127.0.0.1:3773).".to_owned());
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        // Default non-loopback remote hosts to https:// so credentials never silently traverse
        // cleartext HTTP when the user omits a scheme; preserve http:// for local loopback hosts.
        let probe = Url::parse(&format!("https://{trimmed}"))
            .map_err(|e| format!("Invalid server URL: {e}"))?;
        let default_scheme = if probe.host_str().is_some_and(is_loopback_host) {
            "http"
        } else {
            "https"
        };
        format!("{default_scheme}://{trimmed}")
    };
    let parsed = Url::parse(&with_scheme).map_err(|e| format!("Invalid server URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Unsupported URL scheme `{}`: only http:// and https:// are allowed.",
            parsed.scheme()
        ));
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Server URL must include a host name or IP address.".to_owned());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Embedded username/password credentials in server URLs are not allowed.".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Server base URL must not contain query parameters or fragments.".to_owned());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

fn is_loopback_test_relay(url: &str) -> bool {
    cfg!(test) && url.starts_with("http://127.0.0.1:")
}

/// Check the supplied scheme before normalization can add one to a bare hostname.
pub(super) fn t3_connect_direct_url(raw: &str) -> Result<String, String> {
    if !raw.starts_with("https://") {
        return Err("T3 Connect direct routes require HTTPS.".to_owned());
    }
    normalize_base_url(raw)
}

/// Validates an explicit WebSocket endpoint URL returned by the T3 Connect relay (or cache)
/// against the verified HTTP origin so `wsTicket` / DPoP proofs can never be downgraded to
/// cleartext `ws://` or redirected off-origin.
pub(crate) fn normalize_ws_base_url(
    raw: &str,
    http_base_url: &str,
    allow_loopback_ws: bool,
) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("WebSocket URL is empty.".to_owned());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("Invalid WebSocket URL: {e}"))?;
    let http_parsed =
        Url::parse(http_base_url).map_err(|e| format!("Invalid HTTP base URL: {e}"))?;
    let ws_host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "WebSocket URL must include a host.".to_owned())?;
    let http_host = http_parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "HTTP base URL must include a host.".to_owned())?;
    let allowed_scheme = match parsed.scheme() {
        "wss" => true,
        "ws" => {
            allow_loopback_ws
                && http_parsed.scheme() == "http"
                && is_loopback_host(ws_host)
        }
        _ => false,
    };
    if !allowed_scheme {
        return Err(format!(
            "Security block: unsupported or insecure WebSocket scheme `{}`.",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Embedded credentials in WebSocket URLs are not allowed.".to_owned());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("WebSocket base URL must not contain query parameters or fragments.".to_owned());
    }
    if !ws_host.eq_ignore_ascii_case(http_host)
        || parsed.port_or_known_default() != http_parsed.port_or_known_default()
    {
        return Err(
            "Security block: WebSocket endpoint origin does not match the verified HTTP host."
                .to_owned(),
        );
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

/// Parses a full `t3 pair` URL (`https://host.t3.codes/pair#token=CODE` or `?token=CODE`)
/// or a `t3code://pair?pairingUrl=...` deep link into `(base_origin, pairing_code)`.
pub fn parse_pairing_url(raw: &str) -> Option<(String, String)> {
    parse_pairing_url_inner(raw, 0)
}

fn parse_pairing_url_inner(raw: &str, depth: usize) -> Option<(String, String)> {
    const MAX_NESTED_PAIRING_DEPTH: usize = 3;
    if depth > MAX_NESTED_PAIRING_DEPTH {
        return None;
    }
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed).ok()?;
    if parsed.scheme().eq_ignore_ascii_case("t3code") {
        let nested = parsed
            .query_pairs()
            .find(|(k, _)| k == "pairingUrl" || k == "url")
            .map(|(_, v)| v.into_owned())?;
        return parse_pairing_url_inner(&nested, depth + 1);
    }
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let host = parsed.host_str()?;
    let token_from_fragment = parsed.fragment().and_then(|frag| {
        url::form_urlencoded::parse(frag.as_bytes())
            .find(|(k, _)| k == "token" || k == "code")
            .map(|(_, v)| v.into_owned())
    });
    let token_from_query = parsed
        .query_pairs()
        .find(|(k, _)| k == "token" || k == "code")
        .map(|(_, v)| v.into_owned());
    let token = token_from_fragment
        .or(token_from_query)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())?;
    let origin = match parsed.port() {
        Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
        None => format!("{}://{host}", parsed.scheme()),
    };
    Some((origin, token))
}

pub(super) enum HttpCallError {
    Unauthorized(String),
    Other(String),
}

impl HttpCallError {
    pub(super) fn message(&self) -> String {
        match self {
            Self::Unauthorized(m) | Self::Other(m) => m.clone(),
        }
    }
}

pub(super) fn classify_http_error(resp: ureq::Error) -> HttpCallError {
    match resp {
        ureq::Error::Status(code, response) => {
            let body = read_http_body_bounded(response, MAX_DESCRIPTOR_JSON_BYTES).unwrap_or_default();
            let body = String::from_utf8_lossy(&body);
            let trimmed = body.trim();
            let trimmed_lower = trimmed.to_ascii_lowercase();
            let looks_html = trimmed.starts_with('<')
                || trimmed_lower.contains("<!doctype html")
                || trimmed_lower.contains("<html");
            let raw_msg = if trimmed.is_empty() {
                format!("HTTP {code}")
            } else if let Ok(v) = serde_json::from_str::<Value>(trimmed)
                && let Some(reason) = v
                    .get("reason")
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
            {
                format!("HTTP {code}: {reason}")
            } else if looks_html {
                match code {
                    530 => "Host tunnel unreachable (HTTP 530). Reconnecting…".to_owned(),
                    502..=504 | 520..=526 => {
                        format!("Host temporarily unavailable (HTTP {code}). Reconnecting…")
                    }
                    _ => format!("HTTP {code}"),
                }
            } else {
                format!(
                    "HTTP {code}: {}",
                    trimmed.chars().take(180).collect::<String>()
                )
            };
            let msg = redact_sensitive_text(&raw_msg);
            if code == 401 {
                HttpCallError::Unauthorized(msg)
            } else {
                HttpCallError::Other(msg)
            }
        }
        ureq::Error::Transport(t) => HttpCallError::Other(redact_sensitive_text(&format!(
            "Network error: {}",
            format_transport_error(&t)
        ))),
    }
}

/// Formats a `ureq::Transport` error without prefixing the full request URL (which can carry a
/// long signed `/api/assets/<token>` path that crowds out or leaks behind the actual reason) and
/// without duplicating `"Network Error"` after our outer `"Network error: "` prefix.
fn format_transport_error(t: &ureq::Transport) -> String {
    let kind = t.kind().to_string();
    let msg = t.message().map(str::trim).filter(|m| !m.is_empty());
    let src = std::error::Error::source(t).map(|e| e.to_string());
    let mut parts: Vec<&str> = Vec::new();
    if !kind.eq_ignore_ascii_case("network error") || (msg.is_none() && src.is_none()) {
        parts.push(&kind);
    }
    if let Some(m) = msg {
        parts.push(m);
    }
    if let Some(s) = src.as_deref() {
        parts.push(s);
    }
    parts.join(": ")
}

pub(super) fn read_http_error(resp: ureq::Error) -> String {
    classify_http_error(resp).message()
}

pub(super) fn apply_http_auth(
    req: ureq::Request,
    method: &str,
    url: &str,
    auth: &SessionAuth,
) -> Result<ureq::Request, HttpCallError> {
    match auth {
        SessionAuth::None => Ok(req),
        SessionAuth::Bearer(tok) => Ok(req.set("Authorization", &format!("Bearer {tok}"))),
        SessionAuth::Dpop {
            access_token,
            key_pair,
            ..
        } => {
            let proof = key_pair
                .create_proof(method, url, Some(access_token))
                .map_err(HttpCallError::Other)?;
            Ok(req
                .set("Authorization", &format!("DPoP {access_token}"))
                .set("DPoP", &proof))
        }
    }
}

pub(super) fn fetch_auth_session(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
) -> Result<AuthSessionState, String> {
    let url = format!("{base_url}/api/auth/session");
    call_idempotent_http(
        agent,
        "GET",
        &url,
        auth,
        15,
        |req| req,
        |resp| read_json_response(resp, MAX_DESCRIPTOR_JSON_BYTES, "auth session response"),
    )
    .map_err(IdempotentHttpError::into_message)
}

pub(super) fn post_auth_json(
    agent: &ureq::Agent,
    base_url: &str,
    path: &str,
    auth: &SessionAuth,
    body: Option<Value>,
) -> Result<Value, HttpCallError> {
    let url = format!("{base_url}{path}");
    let req = apply_http_auth(agent.post(&url), "POST", &url, auth)?;
    let resp = match body {
        Some(v) => req.send_json(v),
        None => req.call(),
    }
    .map_err(classify_http_error)?;
    let bytes = read_http_body_bounded(resp, MAX_HTTP_JSON_BYTES)
        .map_err(|e| HttpCallError::Other(e.to_string()))?;
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|e| HttpCallError::Other(format!("Invalid response: {e}")))
}

fn is_stale_keepalive_transport(t: &ureq::Transport) -> bool {
    t.kind() == ureq::ErrorKind::Io
        && std::error::Error::source(t)
            .and_then(|s| s.downcast_ref::<std::io::Error>())
            .is_none_or(|io_err| {
                matches!(
                    io_err.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionAborted
                )
            })
}

pub(super) fn fetch_descriptor(
    agent: &ureq::Agent,
    base_url: &str,
) -> Result<EnvironmentDescriptor, String> {
    let url = format!("{base_url}/.well-known/t3/environment");
    let resp = match agent.get(&url).call() {
        Ok(r) => r,
        Err(ureq::Error::Transport(ref t)) if is_stale_keepalive_transport(t) => {
            // Recover transparently from a dead pooled keep-alive socket without penalizing
            // genuinely unreachable LAN/host connect timeouts.
            let fresh = build_fresh_http_agent(4, 8);
            fresh.get(&url).call().map_err(read_http_error)?
        }
        Err(err) => return Err(read_http_error(err)),
    };
    read_json_bounded::<EnvironmentDescriptor>(resp, MAX_DESCRIPTOR_JSON_BYTES)
        .map_err(|e| format!("Invalid environment descriptor: {e}"))
}

/// Probes `/.well-known/t3/environment` on a fresh non-pooling socket with tight timeouts so
/// reconnect/failover checks never block on a stale pre-sleep keep-alive connection.
pub(super) fn fetch_descriptor_fresh(base_url: &str) -> Result<EnvironmentDescriptor, String> {
    let url = format!("{base_url}/.well-known/t3/environment");
    let fresh = build_fresh_http_agent(4, 8);
    let resp = fresh.get(&url).call().map_err(read_http_error)?;
    read_json_bounded::<EnvironmentDescriptor>(resp, MAX_DESCRIPTOR_JSON_BYTES)
        .map_err(|e| format!("Invalid environment descriptor: {e}"))
}

pub(super) fn exchange_pairing_code(
    agent: &ureq::Agent,
    base_url: &str,
    code: &str,
) -> Result<String, String> {
    let url = format!("{base_url}/oauth/token");
    let resp = agent
        .post(&url)
        .send_form(&oauth_token_exchange_form(code))
        .map_err(read_http_error)?;
    let parsed = read_json_bounded::<TokenExchangeResponse>(resp, MAX_DESCRIPTOR_JSON_BYTES)
        .map_err(|e| format!("Invalid token exchange response: {e}"))?;
    Ok(parsed.access_token)
}

pub(super) enum DpopExchangeError {
    ApprovalPending,
    /// Permanent authorization/configuration failure (revoked session, 401/403, unlinked host,
    /// identity mismatch). Never used for offline/DNS/transport/5xx failures.
    Revoked(String),
    /// Transient offline, DNS, socket, timeout, or 5xx/530 tunnel failure worth retrying.
    Transient(String),
}

impl DpopExchangeError {
    pub(super) fn from_error_message(msg: String) -> Self {
        if is_permanent_connect_auth_error(&msg) {
            Self::Revoked(msg)
        } else {
            Self::Transient(msg)
        }
    }
}

pub(super) enum ConnectOutcome {
    Connected(Box<Session>),
    Offline(String),
    Failed,
}

pub(super) enum RouteAttemptOutcome {
    Connected(Box<Session>),
    Unreachable(String),
    Refused(String),
    ApprovalPending {
        environment_id: String,
        label: String,
        verification_code: String,
    },
}

/// Exchanges a relay-issued T3 Connect bootstrap credential for a 1-hour DPoP-bound host session token.
pub(super) fn exchange_dpop_bootstrap(
    agent: &ureq::Agent,
    base_url: &str,
    credential: &str,
    key_pair: &DpopKeyPair,
) -> Result<(String, Duration), DpopExchangeError> {
    let url = format!("{base_url}/oauth/token");
    let proof = key_pair
        .create_proof("POST", &url, None)
        .map_err(DpopExchangeError::Revoked)?;
    let resp = agent
        .post(&url)
        .set("DPoP", &proof)
        .send_form(&oauth_token_exchange_form(credential));

    match resp {
        Ok(ok_resp) => {
            let parsed = read_json_bounded::<TokenExchangeResponse>(ok_resp, MAX_DESCRIPTOR_JSON_BYTES)
                .map_err(|e| DpopExchangeError::Transient(format!("Invalid token exchange response: {e}")))?;
            let ttl = Duration::from_secs(parsed.expires_in.unwrap_or(3600).max(60));
            Ok((parsed.access_token, ttl))
        }
        Err(ureq::Error::Status(code, response)) => {
            let body = read_json_bounded::<Value>(response, MAX_DESCRIPTOR_JSON_BYTES);
            let detail = body.ok().and_then(|v| {
                if v.get("code").and_then(Value::as_str) == Some("connect_approval_pending") {
                    return Some(Err(DpopExchangeError::ApprovalPending));
                }
                v.get("reason")
                    .or_else(|| v.get("message"))
                    .or_else(|| v.get("code"))
                    .and_then(Value::as_str)
                    .map(|r| Ok(format!(": {r}")))
            });
            let suffix = match detail {
                Some(Err(pending)) => return Err(pending),
                Some(Ok(s)) => s,
                None => String::new(),
            };
            let msg = redact_sensitive_text(&format!(
                "Host rejected T3 Connect session (HTTP {code}{suffix})"
            ));
            Err(if matches!(code, 400 | 401 | 403 | 404) {
                DpopExchangeError::Revoked(msg)
            } else {
                DpopExchangeError::Transient(msg)
            })
        }
        Err(ureq::Error::Transport(t)) => Err(DpopExchangeError::Transient(
            redact_sensitive_text(&format!("Network error contacting T3 Connect host: {t}")),
        )),
    }
}

/// Reads `GET /api/connect/link-state` on the active host.
pub(super) fn fetch_host_cloud_link_state(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
) -> Result<HostCloudLinkState, String> {
    let url = format!("{base_url}/api/connect/link-state");
    call_idempotent_http(
        agent,
        "GET",
        &url,
        auth,
        15,
        |req| req,
        |resp| read_json_response(resp, MAX_DESCRIPTOR_JSON_BYTES, "cloud link state response"),
    )
    .map_err(IdempotentHttpError::into_message)
}

/// Links the currently connected host directly to the signed-in T3 Connect account using the
/// upstream challenge → host proof → relay link → host relay-config protocol.
#[allow(clippy::too_many_arguments)]
pub(super) fn link_host_to_t3_connect(
    relay_agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &mut PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    host_agent: &ureq::Agent,
    host_base_url: &str,
    host_environment_id: &str,
    host_auth: &SessionAuth,
    publish_activity: bool,
    sink: &EventSink,
) -> Result<String, String> {
    let clerk_jwt =
        mint_clerk_jwt_with_rotation(relay_agent, cfg, account, latest_client_token, sink)?;

    let parsed = Url::parse(host_base_url).map_err(|e| format!("Invalid host URL: {e}"))?;
    let local_http_port = parsed
        .port_or_known_default()
        .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
    let ws_base_url = if let Some(rest) = host_base_url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = host_base_url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        host_base_url.to_owned()
    };

    let challenge = relay_create_environment_link_challenge(
        relay_agent,
        &cfg.relay_url,
        &clerk_jwt,
        true,
        publish_activity,
    )?;

    let proof_val = post_auth_json(
        host_agent,
        host_base_url,
        "/api/connect/link-proof",
        host_auth,
        Some(json!({
            "challenge": challenge.challenge,
            "relayIssuer": cfg.relay_url,
            "endpoint": {
                "httpBaseUrl": host_base_url,
                "wsBaseUrl": ws_base_url,
                "providerKind": "cloudflare_tunnel",
            },
            "origin": {
                "localHttpHost": "127.0.0.1",
                "localHttpPort": local_http_port,
            },
        })),
    )
    .map_err(|e| format!("Host could not sign T3 Connect link proof: {}", e.message()))?;

    let proof = proof_val
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "Host returned an empty T3 Connect link proof.".to_owned())?;

    let linked = relay_link_environment(
        relay_agent,
        &cfg.relay_url,
        &clerk_jwt,
        proof,
        true,
        publish_activity,
    )?;
    if linked.environment_id != host_environment_id {
        return Err(format!(
            "Relay returned link credentials for a different environment ({}).",
            linked.environment_id
        ));
    }
    if !linked.endpoint.provider_kind.is_empty()
        && linked.endpoint.provider_kind != "cloudflare_tunnel"
    {
        return Err(format!(
            "Relay returned unexpected endpoint provider ({}).",
            linked.endpoint.provider_kind
        ));
    }

    let link_agent = build_http_agent(8, 60);

    post_auth_json(
        &link_agent,
        host_base_url,
        "/api/connect/relay-config",
        host_auth,
        Some(json!({
            "relayUrl": cfg.relay_url,
            "relayIssuer": linked.relay_issuer,
            "cloudUserId": linked.cloud_user_id,
            "environmentCredential": linked.environment_credential,
            "cloudMintPublicKey": linked.cloud_mint_public_key,
            "endpointRuntime": linked.endpoint_runtime,
        })),
    )
    .map_err(|e| format!("Host could not configure T3 Connect relay: {}", e.message()))?;

    if let Err(err) = post_auth_json(
        host_agent,
        host_base_url,
        "/api/connect/preferences",
        host_auth,
        Some(json!({
            "publishAgentActivity": publish_activity,
        })),
    ) {
        sink.emit(ClientEvent::Notice(format!(
            "T3 Connect linked, but activity preference could not be updated: {}",
            err.message()
        )));
    }

    Ok(linked.environment_id)
}

pub(super) enum ShellHttpAnswer {
    /// Server confirmed the cursor is still replayable over WS; keep local rows and subscribe from it.
    Resumable,
    /// Server returned a full (optionally trimmed/compacted) shell snapshot.
    Snapshot(ShellSnapshot),
}

pub(super) fn fetch_shell_unless_resumable(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
    omit_older_settled: bool,
    resume_from: Option<(u64, Option<&str>)>,
) -> Result<ShellHttpAnswer, HttpCallError> {
    // Request wire-compacted shell with interned IDs omitting idle subagents (and older settled
    // threads when the server supports `shellOlderSettled`). When `resume_from` is provided on a
    // supporting server, the server answers `{ "resumable": true }` if WS deltas suffice or sends
    // the full trimmed gzipped snapshot directly in parallel with the WS handshake.
    let mut url = format!(
        "{base_url}/api/orchestration/shell?compactShell=1&compactIds=1&omitIdleSubagents=1"
    );
    if omit_older_settled {
        url.push_str("&omitOlderSettled=1");
    }
    if let Some((seq, event_log_id)) = resume_from {
        url.push_str(&format!("&resumeFrom={seq}"));
        if let Some(id) = event_log_id
            && !id.is_empty()
        {
            let encoded = crate::protocol::percent_encode_path_segment(id);
            url.push_str(&format!("&eventLogId={encoded}"));
        }
    }
    let mut raw = call_idempotent_http(
        agent,
        "GET",
        &url,
        auth,
        30,
        |req| req.set(ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION),
        |resp| read_json_response::<Value>(resp, MAX_SNAPSHOT_JSON_BYTES, "shell snapshot"),
    )
    .map_err(IdempotentHttpError::into_http_call_error)?;
    if resume_from.is_some() && raw.get("resumable").and_then(Value::as_bool) == Some(true) {
        return Ok(ShellHttpAnswer::Resumable);
    }
    expand_shell_wire_ids_only(&mut raw);
    let mut snap = serde_json::from_value::<ShellSnapshot>(raw)
        .map_err(|e| HttpCallError::Other(format!("Invalid shell snapshot: {e}")))?;
    snap.normalize_compact();
    Ok(ShellHttpAnswer::Snapshot(snap))
}

pub(super) fn fetch_shell(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
    omit_older_settled: bool,
) -> Result<ShellSnapshot, HttpCallError> {
    match fetch_shell_unless_resumable(agent, base_url, auth, omit_older_settled, None)? {
        ShellHttpAnswer::Snapshot(snap) => Ok(snap),
        ShellHttpAnswer::Resumable => Err(HttpCallError::Other(
            "Unexpected resumable response for full shell fetch".to_owned(),
        )),
    }
}

pub(super) fn fetch_thread_at(
    agent: &ureq::Agent,
    url: &str,
    auth: &SessionAuth,
) -> Result<ThreadDetailSnapshot, Result<u16, String>> {
    match call_idempotent_http(
        agent,
        "GET",
        url,
        auth,
        15,
        |req| req.set(ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION),
        |resp| {
            read_json_response::<ThreadDetailSnapshot>(resp, MAX_SNAPSHOT_JSON_BYTES, "thread snapshot").map(
                |mut detail| {
                    detail.projection.restore_deduped_bodies();
                    detail
                },
            )
        },
    ) {
        Ok(detail) => Ok(detail),
        Err(IdempotentHttpError::Status {
            code: code @ (400 | 404),
            ..
        }) => Err(Ok(code)),
        Err(err) => Err(Err(err.into_message())),
    }
}

pub(super) fn fetch_thread(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
    thread_id: &str,
) -> Result<ThreadDetailSnapshot, String> {
    let encoded_id = crate::protocol::percent_encode_path_segment(thread_id);
    let base = format!("{base_url}/api/orchestration/threads/{encoded_id}");
    // Match Electron's `boundedThreadSnapshotHttp.ts`: fetch gzip-compressed `/bounded` with
    // lossless wire compaction (`compactTurnItems=1&dedupeBodies=1&pruneOffWindowMessages=1`),
    // falling back to plain `/bounded` (400) or `/threads/{id}` (404) on older servers.
    let compact =
        format!("{base}/bounded?compactTurnItems=1&dedupeBodies=1&pruneOffWindowMessages=1");
    let plain = format!("{base}/bounded");
    let urls = [compact.as_str(), plain.as_str(), base.as_str()];
    let mut idx = 0;
    loop {
        match fetch_thread_at(agent, urls[idx], auth) {
            Ok(detail) => return Ok(detail),
            Err(Ok(400)) if idx == 0 => idx = 1,
            Err(Ok(404)) if idx < 2 => idx = 2,
            Err(Ok(code)) => return Err(format!("HTTP {code}")),
            Err(Err(err)) => return Err(err),
        }
    }
}

pub(super) fn fetch_thread_history_page_once(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
    thread_id: &str,
    cursor: &str,
) -> Result<ThreadHistoryPage, String> {
    let encoded_id = crate::protocol::percent_encode_path_segment(thread_id);
    let encoded_cursor = crate::protocol::percent_encode_path_segment(cursor);
    let url = format!("{base_url}/api/orchestration/threads/{encoded_id}/history?cursor={encoded_cursor}");
    // Match Electron's 60s history-page deadline and recover transparently from stale pooled
    // keep-alive sockets (`Connection reset by peer`) or mid-body resets via fresh non-pooled retries.
    call_idempotent_http(
        agent,
        "GET",
        &url,
        auth,
        60,
        |req| req.set(ORCHESTRATION_PROTOCOL_HEADER, ORCHESTRATION_PROTOCOL_VERSION),
        |resp| read_json_response::<ThreadHistoryPage>(resp, MAX_SNAPSHOT_JSON_BYTES, "thread history page"),
    )
    .map_err(IdempotentHttpError::into_message)
}

pub(super) type HistoryPageFetchResult =
    Result<(Vec<TimelineItem>, HashMap<String, String>, Option<String>, bool, crate::protocol::ThreadActivity), String>;

/// Fetches earlier thread history starting from `cursor`, chaining up to 4 pages if a page only
/// holds assistant/tool items so one load yields an earlier user turn when one exists.
pub(super) fn fetch_thread_history_page(
    agent: &ureq::Agent,
    base_url: &str,
    auth: &SessionAuth,
    thread_id: &str,
    initial_cursor: &str,
) -> HistoryPageFetchResult {
    let mut cursor = initial_cursor.to_owned();
    let mut pages_items: Vec<Vec<TimelineItem>> = Vec::new();
    let mut all_run_ids: HashMap<String, String> = HashMap::new();
    let mut next_cursor: Option<String> = None;
    let mut has_more = false;
    let mut found_user_msg = false;
    let mut activity = crate::protocol::ThreadActivity::default();

    for _ in 0..4 {
        let page = fetch_thread_history_page_once(agent, base_url, auth, thread_id, &cursor)?;
        for msg in &page.messages {
            activity.message(thread_id, msg);
        }
        let (items, run_ids) = extract_history_page_items(&page);
        if items
            .iter()
            .any(|it| matches!(it, TimelineItem::UserMessage { .. }))
        {
            found_user_msg = true;
        }
        all_run_ids.extend(run_ids);
        pages_items.push(items);
        next_cursor = page.next_cursor;
        has_more = page.has_more_history && next_cursor.is_some();
        if found_user_msg
            || !has_more
            || page.has_earlier_user_message == Some(false)
        {
            break;
        }
        let Some(next) = next_cursor.as_deref() else {
            break;
        };
        if next == cursor {
            has_more = false;
            next_cursor = None;
            break;
        }
        cursor = next.to_owned();
    }

    // Pages were fetched newest-to-oldest, so reverse them into chronological order.
    let mut combined = Vec::new();
    for page_items in pages_items.into_iter().rev() {
        combined.extend(page_items);
    }
    Ok((combined, all_run_ids, next_cursor, has_more, activity))
}

pub(super) fn mint_ws_ticket_at(
    agent: &ureq::Agent,
    url: &str,
    auth: &SessionAuth,
) -> Result<String, Result<u16, HttpCallError>> {
    match call_idempotent_http(
        agent,
        "POST",
        url,
        auth,
        15,
        |req| req,
        |resp| {
            read_json_response::<WebSocketTicketResponse>(
                resp,
                MAX_DESCRIPTOR_JSON_BYTES,
                "wsTicket response",
            )
            .map(|r| r.ticket)
        },
    ) {
        Ok(ticket) => Ok(ticket),
        Err(IdempotentHttpError::Status { code: 404, .. }) => Err(Ok(404)),
        Err(err) => Err(Err(err.into_http_call_error())),
    }
}

/// A ticket that opens one socket, for `purpose`: `rpc` or `media`.
pub(super) fn mint_ws_ticket(
    agent: &ureq::Agent,
    base_url: &str,
    purpose: &str,
    auth: &SessionAuth,
) -> Result<String, HttpCallError> {
    let url = format!("{base_url}/api/auth/websocket-ticket/{purpose}");
    match mint_ws_ticket_at(agent, &url, auth) {
        Ok(ticket) => Ok(ticket),
        Err(Ok(404)) => {
            // Older hosts lack `/:purpose` and serve the bare endpoint; DPoP proof must sign the fallback path.
            let bare_url = format!("{base_url}/api/auth/websocket-ticket");
            match mint_ws_ticket_at(agent, &bare_url, auth) {
                Ok(ticket) => Ok(ticket),
                Err(Ok(code)) => Err(HttpCallError::Other(format!("HTTP {code}"))),
                Err(Err(e)) => Err(e),
            }
        }
        Err(Ok(code)) => Err(HttpCallError::Other(format!("HTTP {code}"))),
        Err(Err(e)) => Err(e),
    }
}

pub(super) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn connect_tcp_with_timeout(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {host}:{port}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("No IP addresses resolved for {host}:{port}"));
    }
    // Prefer IPv4 first so networks with blackholed IPv6 routes don't stall WebSocket connects.
    let mut ordered = Vec::with_capacity(addrs.len());
    ordered.extend(addrs.iter().copied().filter(SocketAddr::is_ipv4));
    ordered.extend(addrs.iter().copied().filter(SocketAddr::is_ipv6));

    let mut last_err: Option<std::io::Error> = None;
    for addr in ordered {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(tcp) => {
                let _ = tcp.set_nodelay(true);
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
                return Ok(tcp);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(format!(
        "TCP connect to {host}:{port} failed: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "timed out".to_owned())
    ))
}

pub(super) type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// Why a socket did not open.
pub(super) enum SocketError {
    /// The server doesn't take this sign-in.
    Refused(String),
    Other(String),
}

impl From<HttpCallError> for SocketError {
    fn from(err: HttpCallError) -> Self {
        match err {
            HttpCallError::Unauthorized(why) => Self::Refused(why),
            HttpCallError::Other(why) => Self::Other(why),
        }
    }
}

/// Opens a socket whose reads give up after a few milliseconds.
pub(super) fn connect_socket(url: &Url) -> Result<Socket, SocketError> {
    let other = |why: &str| SocketError::Other(redact_sensitive_text(why));
    let config = WebSocketConfig::default()
        .max_message_size(Some(32 * 1024 * 1024))
        .max_frame_size(Some(16 * 1024 * 1024));
    let host = url.host_str().ok_or_else(|| other("WebSocket URL missing host"))?;
    // `ws` and `wss` have default ports as well.
    let port = url.port_or_known_default().unwrap_or(443);
    let tcp = connect_tcp_with_timeout(host, port, Duration::from_secs(5)).map_err(|e| other(&e))?;
    let (socket, _) = tungstenite::client_tls_with_config(url.as_str(), tcp, Some(config), None)
        .map_err(|e| {
            let why = format!("WebSocket connect failed: {e}");
            match e {
                tungstenite::HandshakeError::Failure(tungstenite::Error::Http(answer))
                    if matches!(answer.status().as_u16(), 401 | 403) =>
                {
                    SocketError::Refused(redact_sensitive_text(&why))
                }
                _ => other(&why),
            }
        })?;
    if let Some(tcp) = tcp_of(&socket) {
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
    }
    set_read_timeout(&socket, Duration::from_millis(5));
    Ok(socket)
}

fn tcp_of(socket: &Socket) -> Option<&TcpStream> {
    match socket.get_ref() {
        MaybeTlsStream::Plain(tcp) => Some(tcp),
        MaybeTlsStream::NativeTls(tls) => Some(tls.get_ref()),
        _ => None,
    }
}

/// How long a read of the socket waits for something to arrive.
#[allow(dead_code)]
pub(super) fn set_read_timeout(socket: &Socket, limit: Duration) {
    if let Some(tcp) = tcp_of(socket) {
        let _ = tcp.set_read_timeout(Some(limit));
    }
}

pub(super) fn set_nonblocking(socket: &Socket, nonblocking: bool) {
    if let Some(tcp) = tcp_of(socket) {
        let _ = tcp.set_nonblocking(nonblocking);
    }
}

/// Sender half of a coalescing pipe waker used to interrupt a `poll(2)` waiting on a WebSocket.
#[derive(Clone, Debug)]
pub struct SocketWakeSender {
    #[cfg(unix)]
    tx: Arc<UnixStream>,
    #[cfg(unix)]
    armed: Arc<AtomicBool>,
}

/// Receiver half of a coalescing pipe waker polled alongside a WebSocket file descriptor.
#[derive(Debug)]
pub struct SocketWakeReceiver {
    #[cfg(unix)]
    rx: UnixStream,
    #[cfg(unix)]
    armed: Arc<AtomicBool>,
}

impl SocketWakeSender {
    pub fn wake(&self) {
        #[cfg(unix)]
        if !self.armed.swap(true, Ordering::AcqRel) {
            let mut stream = &*self.tx;
            let _ = stream.write(&[1u8]);
        }
    }
}

impl SocketWakeReceiver {
    pub fn drain(&self) {
        #[cfg(unix)]
        {
            self.armed.store(false, Ordering::Release);
            let mut stream = &self.rx;
            let mut buf = [0u8; 64];
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        }
    }
}

pub fn socket_wake_pair() -> (SocketWakeSender, SocketWakeReceiver) {
    #[cfg(unix)]
    {
        let (rx, tx) = UnixStream::pair().expect("create socket wake pair");
        let _ = rx.set_nonblocking(true);
        let _ = tx.set_nonblocking(true);
        let armed = Arc::new(AtomicBool::new(false));
        (
            SocketWakeSender {
                tx: Arc::new(tx),
                armed: Arc::clone(&armed),
            },
            SocketWakeReceiver { rx, armed },
        )
    }
    #[cfg(not(unix))]
    {
        (SocketWakeSender {}, SocketWakeReceiver {})
    }
}

/// Sleeps until `socket` has readable data, `wake` is signalled, or `timeout` elapses.
/// Returns `true` when OS-level multiplexing is active (Unix).
pub(super) fn wait_socket_or_wake(
    socket: &Socket,
    wake: &SocketWakeReceiver,
    timeout: Duration,
) -> bool {
    #[cfg(unix)]
    {
        let Some(tcp) = tcp_of(socket) else {
            return false;
        };
        let mut fds = [
            rustix::event::PollFd::new(tcp, rustix::event::PollFlags::IN),
            rustix::event::PollFd::new(&wake.rx, rustix::event::PollFlags::IN),
        ];
        let ts = rustix::event::Timespec {
            tv_sec: timeout.as_secs() as _,
            tv_nsec: timeout.subsec_nanos() as _,
        };
        let _ = rustix::event::poll(&mut fds, Some(&ts));
        true
    }
    #[cfg(not(unix))]
    {
        let _ = (socket, wake, timeout);
        false
    }
}

pub(super) fn open_websocket(
    agent: &ureq::Agent,
    base_url: &str,
    ws_base_url: Option<&str>,
    connection_method: &str,
    auth: &SessionAuth,
) -> Result<Socket, HttpCallError> {
    let ticket = match auth {
        SessionAuth::None => None,
        SessionAuth::Bearer(_) | SessionAuth::Dpop { .. } => {
            Some(mint_ws_ticket(agent, base_url, "rpc", auth)?)
        }
    };

    let mut ws_url = if let Some(explicit_ws) = ws_base_url {
        let allow_loopback_ws = is_loopback_test_relay(base_url);
        let validated = normalize_ws_base_url(explicit_ws, base_url, allow_loopback_ws)
            .map_err(HttpCallError::Other)?;
        let mut parsed = Url::parse(&validated)
            .map_err(|e| HttpCallError::Other(format!("Invalid WS URL: {e}")))?;
        if parsed.path().is_empty() || parsed.path() == "/" {
            parsed.set_path("/ws");
        }
        parsed
    } else {
        let mut parsed = Url::parse(base_url)
            .map_err(|e| HttpCallError::Other(format!("Invalid URL: {e}")))?;
        let ws_scheme = match parsed.scheme() {
            "https" => "wss",
            _ => "ws",
        };
        parsed
            .set_scheme(ws_scheme)
            .map_err(|_| HttpCallError::Other("Failed to switch URL to ws/wss".to_owned()))?;
        parsed.set_path("/ws");
        parsed
    };

    let upgrade_dpop = match (auth, ticket.as_deref()) {
        (SessionAuth::Dpop { key_pair, .. }, Some(tok)) => {
            let http_scheme = if ws_url.scheme() == "wss" {
                "https"
            } else {
                "http"
            };
            let host = ws_url
                .host_str()
                .ok_or_else(|| HttpCallError::Other("WebSocket URL missing host".to_owned()))?;
            let authority = match ws_url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            };
            let upgrade_htu = format!("{http_scheme}://{authority}{}", ws_url.path());
            let proof = key_pair
                .create_proof("GET", &upgrade_htu, Some(tok))
                .map_err(HttpCallError::Other)?;
            Some(proof)
        }
        _ => None,
    };

    {
        let mut q = ws_url.query_pairs_mut();
        q.append_pair("orchestrationProtocol", ORCHESTRATION_PROTOCOL_VERSION);
        q.append_pair(SOCKET_FRAME_PARTS_QUERY_PARAM, "1");
        q.append_pair(
            SOCKET_ACK_WINDOW_QUERY_PARAM,
            &DEFAULT_SOCKET_ACK_WINDOW.to_string(),
        );
        if let Some(t) = ticket.as_deref() {
            q.append_pair("wsTicket", t);
        }
        if let Some(dpop_proof) = upgrade_dpop.as_deref() {
            q.append_pair("dpop", dpop_proof);
        }
        q.append_pair("connectionMethod", connection_method);
    }

    connect_socket(&ws_url).map_err(|err| match err {
        SocketError::Refused(why) => HttpCallError::Unauthorized(why),
        SocketError::Other(why) => HttpCallError::Other(why),
    })
}

pub(super) fn connect_session(
    cfg: ConnectConfig,
    allow_offline_retry: bool,
    sink: &EventSink,
) -> ConnectOutcome {
    connect_session_with_timeouts(cfg, allow_offline_retry, (8, 30), sink)
}

pub(super) fn connect_session_with_timeouts(
    cfg: ConnectConfig,
    allow_offline_retry: bool,
    timeouts_secs: (u64, u64),
    sink: &EventSink,
) -> ConnectOutcome {
    let base_url = match normalize_base_url(&cfg.base_url) {
        Ok(u) => u,
        Err(err) => {
            sink.emit(ClientEvent::Error(err));
            return ConnectOutcome::Failed;
        }
    };

    // Never send a token paired over HTTPS to a plain HTTP address (see SECURITY.md).
    let is_https = base_url.starts_with("https://");
    if cfg.require_https && !is_https {
        sink.emit(ClientEvent::Error(
            "Security block: refused to send a token paired over HTTPS over plain HTTP.".to_owned(),
        ));
        return ConnectOutcome::Failed;
    }

    sink.emit(ClientEvent::Connecting(base_url.clone()));

    let agent = build_http_agent(timeouts_secs.0, timeouts_secs.1);

    // Unauthenticated discovery FIRST: verify environment identity before transmitting any credential.
    let descriptor = match fetch_descriptor(&agent, &base_url) {
        Ok(d) => d,
        Err(err) => {
            let msg = format!("Could not reach server: {err}");
            if allow_offline_retry
                && cfg.auth_mode != AuthMode::PairingCode
                && is_transient_connect_error(&msg)
            {
                return ConnectOutcome::Offline(msg);
            }
            sink.emit(ClientEvent::Error(msg));
            return ConnectOutcome::Failed;
        }
    };

    if let Some(expected_id) = cfg.expected_environment_id.as_deref()
        && !expected_id.is_empty()
        && descriptor.environment_id != expected_id
    {
        sink.emit(ClientEvent::IdentityMismatch {
            base_url,
            expected_id: expected_id.to_owned(),
            actual_id: descriptor.environment_id,
            actual_label: descriptor.label,
        });
        return ConnectOutcome::Failed;
    }

    let trimmed_cred = cfg.credential.trim();
    let bearer_token = if trimmed_cred.is_empty() {
        None
    } else {
        match cfg.auth_mode {
            AuthMode::BearerToken => Some(trimmed_cred.to_owned()),
            AuthMode::PairingCode => match exchange_pairing_code(&agent, &base_url, trimmed_cred) {
                Ok(tok) => Some(tok),
                Err(err) => {
                    sink.emit(ClientEvent::Error(format!("Pairing code rejected: {err}")));
                    return ConnectOutcome::Failed;
                }
            },
        }
    };
    let auth = match bearer_token.as_ref() {
        Some(tok) => SessionAuth::Bearer(tok.clone()),
        None => SessionAuth::None,
    };

    finalize_connected_session(
        agent,
        base_url,
        None,
        descriptor,
        auth,
        bearer_token.unwrap_or_default(),
        is_https,
        false,
        allow_offline_retry && cfg.auth_mode != AuthMode::PairingCode,
        sink,
    )
}

/// Attempts a single direct route during multi-route failover without emitting terminal errors
/// while fallback routes remain.
pub(super) fn try_direct_route(
    cfg: ConnectConfig,
    is_nearby: bool,
    sink: &EventSink,
) -> RouteAttemptOutcome {
    let base_url = match normalize_base_url(&cfg.base_url) {
        Ok(u) => u,
        Err(err) => return RouteAttemptOutcome::Refused(err),
    };
    let is_https = base_url.starts_with("https://");
    if cfg.require_https && !is_https {
        return RouteAttemptOutcome::Refused(
            "Security block: refused to send an HTTPS token over plain HTTP.".to_owned(),
        );
    }
    let agent = if is_nearby {
        build_http_agent(2, 6)
    } else {
        build_http_agent(5, 15)
    };
    let descriptor = match fetch_descriptor(&agent, &base_url) {
        Ok(d) => d,
        Err(err) => return RouteAttemptOutcome::Unreachable(format!("Could not reach {base_url}: {err}")),
    };
    if let Some(expected_id) = cfg.expected_environment_id.as_deref()
        && !expected_id.is_empty()
        && descriptor.environment_id != expected_id
    {
        return RouteAttemptOutcome::Refused(format!(
            "{base_url} answered as {} instead of {expected_id}.",
            descriptor.environment_id
        ));
    }
    let trimmed_cred = cfg.credential.trim();
    let bearer_token = if trimmed_cred.is_empty() {
        None
    } else {
        match cfg.auth_mode {
            AuthMode::BearerToken => Some(trimmed_cred.to_owned()),
            AuthMode::PairingCode => match exchange_pairing_code(&agent, &base_url, trimmed_cred) {
                Ok(tok) => Some(tok),
                Err(err) => return RouteAttemptOutcome::Refused(format!("Pairing code rejected: {err}")),
            },
        }
    };
    let auth = match bearer_token.as_ref() {
        Some(tok) => SessionAuth::Bearer(tok.clone()),
        None => SessionAuth::None,
    };
    match bootstrap_session_streams(
        &agent,
        &base_url,
        None,
        "direct",
        &auth,
        sink.only_threads || sink.background,
        descriptor.capabilities.shell_older_settled == Some(true),
    ) {
        Ok(ready) => {
            if ready.ws.is_none() {
                return RouteAttemptOutcome::Unreachable(format!(
                    "WebSocket upgrade failed for {base_url}."
                ));
            }
            let session_agent = if is_nearby {
                build_http_agent(5, 30)
            } else {
                agent
            };
            RouteAttemptOutcome::Connected(Box::new(commit_connected_session(
                ready,
                session_agent,
                base_url,
                None,
                descriptor,
                auth,
                bearer_token.unwrap_or_default(),
                cfg.require_https || is_https,
                false,
                "direct",
                sink,
            )))
        }
        Err(SessionBootstrapError::Unauthorized(err)) => RouteAttemptOutcome::Refused(err),
        Err(SessionBootstrapError::Other(err)) => RouteAttemptOutcome::Unreachable(err),
    }
}

/// Verified transport ready for in-place route upgrade or failover on an existing `Session`
/// without emitting a cold `ClientEvent::Connected` or resetting user workspace state.
pub(super) struct UpgradedTransport {
    pub(super) agent: ureq::Agent,
    pub(super) base_url: String,
    pub(super) ws_base_url: Option<String>,
    pub(super) auth: SessionAuth,
    pub(super) ws: Socket,
    pub(super) connection_method: &'static str,
    pub(super) via_t3_connect: bool,
    pub(super) paired_over_https: bool,
}

pub(super) enum RouteUpgradeOutcome {
    Ready(Box<UpgradedTransport>),
    Unreachable,
    Refused,
    ApprovalPending {
        environment_id: String,
        label: String,
        verification_code: String,
    },
}

/// Silently opens and verifies a direct HTTP/HTTPS route for in-place upgrade/failover.
pub(super) fn try_direct_upgrade(
    cfg: ConnectConfig,
    is_nearby: bool,
    expected_env: &str,
) -> RouteUpgradeOutcome {
    let base_url = match normalize_base_url(&cfg.base_url) {
        Ok(u) => u,
        Err(_) => return RouteUpgradeOutcome::Refused,
    };
    let is_https = base_url.starts_with("https://");
    if cfg.require_https && !is_https {
        return RouteUpgradeOutcome::Refused;
    }
    let agent = if is_nearby {
        build_http_agent(2, 6)
    } else {
        build_http_agent(5, 15)
    };
    let Ok(descriptor) = fetch_descriptor(&agent, &base_url) else {
        return RouteUpgradeOutcome::Unreachable;
    };
    if descriptor.environment_id != expected_env {
        return RouteUpgradeOutcome::Refused;
    }
    let trimmed_cred = cfg.credential.trim();
    let auth = if trimmed_cred.is_empty() {
        SessionAuth::None
    } else {
        match cfg.auth_mode {
            AuthMode::BearerToken => SessionAuth::Bearer(trimmed_cred.to_owned()),
            AuthMode::PairingCode => match exchange_pairing_code(&agent, &base_url, trimmed_cred) {
                Ok(tok) => SessionAuth::Bearer(tok),
                Err(_) => return RouteUpgradeOutcome::Refused,
            },
        }
    };
    match open_websocket(&agent, &base_url, None, "direct", &auth) {
        Ok(ws) => RouteUpgradeOutcome::Ready(Box::new(UpgradedTransport {
            agent: if is_nearby {
                build_http_agent(5, 30)
            } else {
                agent
            },
            base_url,
            ws_base_url: None,
            auth,
            ws,
            connection_method: "direct",
            via_t3_connect: false,
            paired_over_https: cfg.require_https || is_https,
        })),
        Err(HttpCallError::Unauthorized(_)) => RouteUpgradeOutcome::Refused,
        Err(HttpCallError::Other(_)) => RouteUpgradeOutcome::Unreachable,
    }
}

/// Silently opens and verifies a T3 Connect direct-LAN or Relay route for in-place upgrade/failover.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_t3_connect_upgrade(
    relay_agent: &ureq::Agent,
    cfg: T3ConnectConfig,
    mut account: PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: Arc<DpopKeyPair>,
    environment_id: String,
    label: String,
    cached_session: Option<PersistedConnectHostSession>,
    direct_base_url: Option<String>,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    sink: &EventSink,
) -> RouteUpgradeOutcome {
    if let Some(tok) = latest_client_token.as_ref() {
        account.client_token = tok.clone();
    }

    if let Some(raw_direct) = direct_base_url {
        let Ok(direct_http) = t3_connect_direct_url(&raw_direct) else {
            return RouteUpgradeOutcome::Refused;
        };
        let direct_agent = build_http_agent(2, 6);
        let Ok(descriptor) = fetch_descriptor(&direct_agent, &direct_http) else {
            return RouteUpgradeOutcome::Unreachable;
        };
        if descriptor.environment_id != environment_id {
            return RouteUpgradeOutcome::Refused;
        }
        let is_https = direct_http.starts_with("https://");
        if let Some(cached) = cached_session.as_ref() {
            let now_ms = now_epoch_ms();
            let account_matches = !cached.account_id.is_empty()
                && !account.account_id.is_empty()
                && cached.account_id == account.account_id;
            let still_fresh = now_ms.saturating_add(90_000) < cached.expires_at_epoch_ms;
            if cached.environment_id == environment_id
                && cached.dpop_thumbprint == dpop_key.thumbprint()
                && account_matches
                && still_fresh
            {
                let remaining_ms = cached
                    .expires_at_epoch_ms
                    .saturating_sub(now_epoch_ms())
                    .max(60_000);
                let auth = SessionAuth::Dpop {
                    access_token: cached.access_token.clone(),
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg.clone(),
                        account: account.clone(),
                        environment_id: environment_id.clone(),
                        label: if descriptor.label.is_empty() {
                            label.clone()
                        } else {
                            descriptor.label.clone()
                        },
                        expires_at: Instant::now() + Duration::from_millis(remaining_ms),
                    }),
                };
                match open_websocket(&direct_agent, &direct_http, None, "direct", &auth) {
                    Ok(ws) => {
                        return RouteUpgradeOutcome::Ready(Box::new(UpgradedTransport {
                            agent: build_http_agent(5, 30),
                            base_url: direct_http,
                            ws_base_url: None,
                            auth,
                            ws,
                            connection_method: "direct",
                            via_t3_connect: true,
                            paired_over_https: is_https,
                        }));
                    }
                    Err(HttpCallError::Other(_)) => return RouteUpgradeOutcome::Unreachable,
                    Err(HttpCallError::Unauthorized(_)) => {}
                }
            }
        }
        return match mint_t3_connect_host_session_ex(
            relay_agent,
            &cfg,
            &mut account,
            latest_client_token,
            &dpop_key,
            &environment_id,
            &label,
            relay_cache,
            false,
            Some((&direct_agent, &direct_http)),
            sink,
        ) {
            Ok((_agent, relay_http, relay_ws, verified_desc, access_token, ttl)) => {
                let cached_to_store = build_cached_host_session(
                    &account,
                    &dpop_key,
                    &verified_desc,
                    &relay_http,
                    &relay_ws,
                    &access_token,
                    ttl,
                );
                let auth = SessionAuth::Dpop {
                    access_token,
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg,
                        account,
                        environment_id,
                        label: verified_desc.label.clone(),
                        expires_at: Instant::now() + ttl,
                    }),
                };
                match open_websocket(&direct_agent, &direct_http, None, "direct", &auth) {
                    Ok(ws) => {
                        sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(
                            cached_to_store,
                        )));
                        RouteUpgradeOutcome::Ready(Box::new(UpgradedTransport {
                            agent: build_http_agent(5, 30),
                            base_url: direct_http,
                            ws_base_url: None,
                            auth,
                            ws,
                            connection_method: "direct",
                            via_t3_connect: true,
                            paired_over_https: is_https,
                        }))
                    }
                    Err(HttpCallError::Unauthorized(_)) => RouteUpgradeOutcome::Refused,
                    Err(HttpCallError::Other(_)) => RouteUpgradeOutcome::Unreachable,
                }
            }
            Err(DpopExchangeError::ApprovalPending) => RouteUpgradeOutcome::ApprovalPending {
                environment_id,
                label,
                verification_code: dpop_key.verification_code(),
            },
            Err(DpopExchangeError::Transient(_)) => RouteUpgradeOutcome::Unreachable,
            Err(DpopExchangeError::Revoked(_)) => {
                sink.emit(ClientEvent::ConnectHostSessionCleared(environment_id));
                RouteUpgradeOutcome::Refused
            }
        };
    }

    // Relay route upgrade / failover
    let allow_loopback = is_loopback_test_relay(&cfg.relay_url);
    if let Some(cached) = cached_session {
        let now_ms = now_epoch_ms();
        let account_matches = !cached.account_id.is_empty()
            && !account.account_id.is_empty()
            && cached.account_id == account.account_id;
        let still_fresh = now_ms.saturating_add(90_000) < cached.expires_at_epoch_ms;
        if cached.environment_id == environment_id
            && cached.dpop_thumbprint == dpop_key.thumbprint()
            && account_matches
            && still_fresh
            && let Ok(http_base_url) = normalize_base_url(&cached.http_base_url)
            && (allow_loopback || http_base_url.starts_with("https://"))
            && let Ok(ws_base_url) = normalize_ws_base_url(
                &cached.ws_base_url,
                &http_base_url,
                allow_loopback,
            )
        {
            let fast_agent = build_http_agent(4, 20);
            if let Ok(descriptor) = fetch_descriptor(&fast_agent, &http_base_url)
                && descriptor.environment_id == environment_id
            {
                let remaining_ms = cached
                    .expires_at_epoch_ms
                    .saturating_sub(now_epoch_ms())
                    .max(60_000);
                let is_https = http_base_url.starts_with("https://");
                let auth = SessionAuth::Dpop {
                    access_token: cached.access_token.clone(),
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg.clone(),
                        account: account.clone(),
                        environment_id: environment_id.clone(),
                        label: if descriptor.label.is_empty() {
                            label.clone()
                        } else {
                            descriptor.label.clone()
                        },
                        expires_at: Instant::now() + Duration::from_millis(remaining_ms),
                    }),
                };
                if let Ok(ws) =
                    open_websocket(&fast_agent, &http_base_url, Some(&ws_base_url), "relay", &auth)
                {
                    return RouteUpgradeOutcome::Ready(Box::new(UpgradedTransport {
                        agent: fast_agent,
                        base_url: http_base_url,
                        ws_base_url: Some(ws_base_url),
                        auth,
                        ws,
                        connection_method: "relay",
                        via_t3_connect: true,
                        paired_over_https: is_https,
                    }));
                }
            }
        }
    }

    match mint_t3_connect_host_session_ex(
        relay_agent,
        &cfg,
        &mut account,
        latest_client_token,
        &dpop_key,
        &environment_id,
        &label,
        relay_cache,
        false,
        None,
        sink,
    ) {
        Ok((agent, http_base_url, ws_base_url, descriptor, access_token, ttl)) => {
            let is_https = http_base_url.starts_with("https://");
            let cached_to_store = build_cached_host_session(
                &account,
                &dpop_key,
                &descriptor,
                &http_base_url,
                &ws_base_url,
                &access_token,
                ttl,
            );
            let auth = SessionAuth::Dpop {
                access_token,
                key_pair: Arc::clone(&dpop_key),
                connect: Box::new(T3ConnectSessionContext {
                    config: cfg,
                    account,
                    environment_id,
                    label: descriptor.label.clone(),
                    expires_at: Instant::now() + ttl,
                }),
            };
            match open_websocket(&agent, &http_base_url, Some(&ws_base_url), "relay", &auth) {
                Ok(ws) => {
                    sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(cached_to_store)));
                    RouteUpgradeOutcome::Ready(Box::new(UpgradedTransport {
                        agent,
                        base_url: http_base_url,
                        ws_base_url: Some(ws_base_url),
                        auth,
                        ws,
                        connection_method: "relay",
                        via_t3_connect: true,
                        paired_over_https: is_https,
                    }))
                }
                Err(HttpCallError::Unauthorized(_)) => RouteUpgradeOutcome::Refused,
                Err(HttpCallError::Other(_)) => RouteUpgradeOutcome::Unreachable,
            }
        }
        Err(DpopExchangeError::ApprovalPending) => RouteUpgradeOutcome::ApprovalPending {
            environment_id,
            label,
            verification_code: dpop_key.verification_code(),
        },
        Err(DpopExchangeError::Transient(_)) => RouteUpgradeOutcome::Unreachable,
        Err(DpopExchangeError::Revoked(_)) => {
            sink.emit(ClientEvent::ConnectHostSessionCleared(environment_id));
            RouteUpgradeOutcome::Refused
        }
    }
}

/// Attempts a T3 Connect relay route (or a learned LAN/Tailscale direct route authorized via
/// T3 Connect DPoP when `direct_base_url` is `Some`) during multi-route failover without emitting
/// terminal errors while other routes remain.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_t3_connect_route(
    relay_agent: &ureq::Agent,
    cfg: T3ConnectConfig,
    mut account: PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: Arc<DpopKeyPair>,
    environment_id: String,
    label: String,
    cached_session: Option<PersistedConnectHostSession>,
    direct_base_url: Option<String>,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    sink: &EventSink,
) -> RouteAttemptOutcome {
    if let Some(tok) = latest_client_token.as_ref() {
        account.client_token = tok.clone();
    }

    // Learned LAN/Tailnet route authorized via T3 Connect DPoP (matches Electron `authorizeDpop`
    // with `directEndpoint`). Verify reachability locally first so an unreachable LAN IP fails over
    // quickly without burning a relay round trip.
    if let Some(raw_direct) = direct_base_url {
        let direct_http = match t3_connect_direct_url(&raw_direct) {
            Ok(u) => u,
            Err(err) => return RouteAttemptOutcome::Refused(err),
        };
        let direct_agent = build_http_agent(2, 6);
        let descriptor = match fetch_descriptor(&direct_agent, &direct_http) {
            Ok(d) => d,
            Err(err) => {
                return RouteAttemptOutcome::Unreachable(format!(
                    "Could not reach {direct_http}: {err}"
                ));
            }
        };
        if descriptor.environment_id != environment_id {
            return RouteAttemptOutcome::Refused(format!(
                "{direct_http} answered as {} instead of {environment_id}.",
                descriptor.environment_id
            ));
        }
        let is_https = direct_http.starts_with("https://");
        if let Some(cached) = cached_session.as_ref() {
            let now_ms = now_epoch_ms();
            let account_matches = !cached.account_id.is_empty()
                && !account.account_id.is_empty()
                && cached.account_id == account.account_id;
            let still_fresh = now_ms.saturating_add(90_000) < cached.expires_at_epoch_ms;
            if cached.environment_id == environment_id
                && cached.dpop_thumbprint == dpop_key.thumbprint()
                && account_matches
                && still_fresh
            {
                let remaining_ms = cached
                    .expires_at_epoch_ms
                    .saturating_sub(now_epoch_ms())
                    .max(60_000);
                let auth = SessionAuth::Dpop {
                    access_token: cached.access_token.clone(),
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg.clone(),
                        account: account.clone(),
                        environment_id: environment_id.clone(),
                        label: if descriptor.label.is_empty() {
                            label.clone()
                        } else {
                            descriptor.label.clone()
                        },
                        expires_at: Instant::now() + Duration::from_millis(remaining_ms),
                    }),
                };
                match bootstrap_session_streams(
                    &direct_agent,
                    &direct_http,
                    None,
                    "direct",
                    &auth,
                    sink.only_threads || sink.background,
                    descriptor.capabilities.shell_older_settled == Some(true),
                ) {
                    Ok(ready) if ready.ws.is_some() => {
                        return RouteAttemptOutcome::Connected(Box::new(commit_connected_session(
                            ready,
                            build_http_agent(5, 30),
                            direct_http,
                            None,
                            descriptor,
                            auth,
                            String::new(),
                            is_https,
                            true,
                            "direct",
                            sink,
                        )));
                    }
                    Ok(_) => {
                        return RouteAttemptOutcome::Unreachable(format!(
                            "WebSocket upgrade failed for {direct_http}."
                        ));
                    }
                    Err(SessionBootstrapError::Other(err)) => {
                        return RouteAttemptOutcome::Unreachable(err);
                    }
                    Err(SessionBootstrapError::Unauthorized(_)) => {
                        // Fall through to mint a fresh DPoP token via T3 Connect.
                    }
                }
            }
        }
        return match mint_t3_connect_host_session_ex(
            relay_agent,
            &cfg,
            &mut account,
            latest_client_token,
            &dpop_key,
            &environment_id,
            &label,
            relay_cache,
            false,
            Some((&direct_agent, &direct_http)),
            sink,
        ) {
            Ok((_direct_host_agent, relay_http, relay_ws, verified_desc, access_token, ttl)) => {
                let cached_to_store = build_cached_host_session(
                    &account,
                    &dpop_key,
                    &verified_desc,
                    &relay_http,
                    &relay_ws,
                    &access_token,
                    ttl,
                );
                let auth = SessionAuth::Dpop {
                    access_token,
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg,
                        account,
                        environment_id,
                        label: verified_desc.label.clone(),
                        expires_at: Instant::now() + ttl,
                    }),
                };
                match bootstrap_session_streams(
                    &direct_agent,
                    &direct_http,
                    None,
                    "direct",
                    &auth,
                    sink.only_threads || sink.background,
                    verified_desc.capabilities.shell_older_settled == Some(true),
                ) {
                    Ok(ready) if ready.ws.is_some() => {
                        sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(
                            cached_to_store,
                        )));
                        RouteAttemptOutcome::Connected(Box::new(commit_connected_session(
                            ready,
                            build_http_agent(5, 30),
                            direct_http,
                            None,
                            verified_desc,
                            auth,
                            String::new(),
                            is_https,
                            true,
                            "direct",
                            sink,
                        )))
                    }
                    Ok(_) => RouteAttemptOutcome::Unreachable(format!(
                        "WebSocket upgrade failed for {direct_http}."
                    )),
                    Err(SessionBootstrapError::Unauthorized(err)) => {
                        RouteAttemptOutcome::Refused(err)
                    }
                    Err(SessionBootstrapError::Other(err)) => {
                        RouteAttemptOutcome::Unreachable(err)
                    }
                }
            }
            Err(DpopExchangeError::ApprovalPending) => RouteAttemptOutcome::ApprovalPending {
                environment_id,
                label,
                verification_code: dpop_key.verification_code(),
            },
            Err(DpopExchangeError::Transient(err)) => RouteAttemptOutcome::Unreachable(err),
            Err(DpopExchangeError::Revoked(err)) => {
                sink.emit(ClientEvent::ConnectHostSessionCleared(environment_id));
                RouteAttemptOutcome::Refused(err)
            }
        };
    }

    let allow_loopback = is_loopback_test_relay(&cfg.relay_url);
    if let Some(cached) = cached_session {
        let now_ms = now_epoch_ms();
        let account_matches = !cached.account_id.is_empty()
            && !account.account_id.is_empty()
            && cached.account_id == account.account_id;
        let still_fresh = now_ms.saturating_add(90_000) < cached.expires_at_epoch_ms;
        if cached.environment_id == environment_id
            && cached.dpop_thumbprint == dpop_key.thumbprint()
            && account_matches
            && still_fresh
            && let Ok(http_base_url) = normalize_base_url(&cached.http_base_url)
            && (allow_loopback || http_base_url.starts_with("https://"))
            && let Ok(ws_base_url) = normalize_ws_base_url(
                &cached.ws_base_url,
                &http_base_url,
                allow_loopback,
            )
        {
            let fast_agent = build_http_agent(4, 20);
            if let Ok(descriptor) = fetch_descriptor(&fast_agent, &http_base_url)
                && descriptor.environment_id == environment_id
            {
                let remaining_ms = cached
                    .expires_at_epoch_ms
                    .saturating_sub(now_epoch_ms())
                    .max(60_000);
                let is_https = http_base_url.starts_with("https://");
                let auth = SessionAuth::Dpop {
                    access_token: cached.access_token.clone(),
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg.clone(),
                        account: account.clone(),
                        environment_id: environment_id.clone(),
                        label: if descriptor.label.is_empty() {
                            if cached.label.is_empty() { label.clone() } else { cached.label.clone() }
                        } else {
                            descriptor.label.clone()
                        },
                        expires_at: Instant::now() + Duration::from_millis(remaining_ms),
                    }),
                };
                if let Ok(ready) = bootstrap_session_streams(
                    &fast_agent,
                    &http_base_url,
                    Some(&ws_base_url),
                    "relay",
                    &auth,
                    sink.only_threads || sink.background,
                    descriptor.capabilities.shell_older_settled == Some(true),
                ) && ready.ws.is_some()
                {
                    return RouteAttemptOutcome::Connected(Box::new(commit_connected_session(
                        ready,
                        fast_agent,
                        http_base_url,
                        Some(ws_base_url),
                        descriptor,
                        auth,
                        String::new(),
                        is_https,
                        true,
                        "relay",
                        sink,
                    )));
                }
            }
        }
    }

    match mint_t3_connect_host_session(
        relay_agent,
        &cfg,
        &mut account,
        latest_client_token,
        &dpop_key,
        &environment_id,
        &label,
        relay_cache,
        false,
        sink,
    ) {
        Ok((agent, http_base_url, ws_base_url, descriptor, access_token, ttl)) => {
            let is_https = http_base_url.starts_with("https://");
            let cached_to_store = build_cached_host_session(
                &account,
                &dpop_key,
                &descriptor,
                &http_base_url,
                &ws_base_url,
                &access_token,
                ttl,
            );
            let auth = SessionAuth::Dpop {
                access_token,
                key_pair: Arc::clone(&dpop_key),
                connect: Box::new(T3ConnectSessionContext {
                    config: cfg,
                    account,
                    environment_id,
                    label: descriptor.label.clone(),
                    expires_at: Instant::now() + ttl,
                }),
            };
            match bootstrap_session_streams(
                &agent,
                &http_base_url,
                Some(&ws_base_url),
                "relay",
                &auth,
                sink.only_threads || sink.background,
                descriptor.capabilities.shell_older_settled == Some(true),
            ) {
                Ok(ready) if ready.ws.is_some() => {
                    sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(cached_to_store)));
                    RouteAttemptOutcome::Connected(Box::new(commit_connected_session(
                        ready,
                        agent,
                        http_base_url,
                        Some(ws_base_url),
                        descriptor,
                        auth,
                        String::new(),
                        is_https,
                        true,
                        "relay",
                        sink,
                    )))
                }
                Ok(_) => RouteAttemptOutcome::Unreachable(format!(
                    "WebSocket upgrade failed for {http_base_url}."
                )),
                Err(SessionBootstrapError::Unauthorized(err)) => RouteAttemptOutcome::Refused(err),
                Err(SessionBootstrapError::Other(err)) => RouteAttemptOutcome::Unreachable(err),
            }
        }
        Err(DpopExchangeError::ApprovalPending) => RouteAttemptOutcome::ApprovalPending {
            environment_id,
            label,
            verification_code: dpop_key.verification_code(),
        },
        Err(DpopExchangeError::Transient(err)) => RouteAttemptOutcome::Unreachable(err),
        Err(DpopExchangeError::Revoked(err)) => {
            sink.emit(ClientEvent::ConnectHostSessionCleared(environment_id));
            RouteAttemptOutcome::Refused(err)
        }
    }
}

pub(super) enum SessionBootstrapError {
    Unauthorized(String),
    Other(String),
}

pub(super) struct ReadySessionBootstrap {
    shell: ShellSnapshot,
    initial_thread: Option<(String, ThreadDetailSnapshot)>,
    auth_session: Option<AuthSessionState>,
    ws: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
}

/// Fetches the shell snapshot (and immediately pipelines the initial thread `/bounded` snapshot on
/// the same warm TLS socket), auth session, and live WebSocket concurrently after the caller has
/// already verified the host's unauthenticated environment descriptor.
pub(super) fn bootstrap_session_streams(
    agent: &ureq::Agent,
    base_url: &str,
    ws_base_url: Option<&str>,
    connection_method: &str,
    auth: &SessionAuth,
    only_threads: bool,
    omit_older_settled: bool,
) -> Result<ReadySessionBootstrap, SessionBootstrapError> {
    let (shell_and_thread_res, auth_res, ws_res) = thread::scope(|scope| {
        let shell_h = scope.spawn(|| {
            let shell = fetch_shell(agent, base_url, auth, omit_older_settled)?;
            let initial_thread = pick_initial_thread(&shell.threads)
                .filter(|_| !only_threads)
                .map(|t| t.id.clone())
                .and_then(|tid| {
                    fetch_thread(agent, base_url, auth, &tid)
                        .ok()
                        .map(|detail| (tid, detail))
                });
            Ok::<(ShellSnapshot, Option<(String, ThreadDetailSnapshot)>), HttpCallError>((
                shell,
                initial_thread,
            ))
        });
        let auth_h = scope.spawn(|| fetch_auth_session(agent, base_url, auth));
        let ws_h =
            scope.spawn(|| open_websocket(agent, base_url, ws_base_url, connection_method, auth));
        (
            shell_h.join().unwrap_or_else(|_| {
                Err(HttpCallError::Other("Shell fetch thread panicked".to_owned()))
            }),
            auth_h.join().unwrap_or_else(|_| {
                Err("Auth session fetch thread panicked".to_owned())
            }),
            ws_h.join().unwrap_or_else(|_| {
                Err(HttpCallError::Other(
                    "WebSocket connect thread panicked".to_owned(),
                ))
            }),
        )
    });

    let (shell, initial_thread) = match shell_and_thread_res {
        Ok(pair) => pair,
        Err(HttpCallError::Unauthorized(err)) => {
            return Err(SessionBootstrapError::Unauthorized(format!(
                "Authentication rejected ({err}). Re-authenticate or reconnect."
            )));
        }
        Err(HttpCallError::Other(err)) => {
            return Err(SessionBootstrapError::Other(format!(
                "Authenticated shell fetch failed: {err}"
            )));
        }
    };

    let ws = match ws_res {
        Ok(sock) => Some(sock),
        Err(HttpCallError::Unauthorized(err)) => {
            return Err(SessionBootstrapError::Unauthorized(format!(
                "WebSocket ticket rejected: {err}"
            )));
        }
        Err(_) => None,
    };

    Ok(ReadySessionBootstrap {
        shell,
        initial_thread,
        auth_session: auth_res.ok(),
        ws,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn commit_connected_session(
    ready: ReadySessionBootstrap,
    agent: ureq::Agent,
    base_url: String,
    ws_base_url: Option<String>,
    descriptor: EnvironmentDescriptor,
    auth: SessionAuth,
    persisted_bearer: String,
    paired_over_https: bool,
    via_t3_connect: bool,
    connection_method: &'static str,
    sink: &EventSink,
) -> Session {
    let ReadySessionBootstrap {
        shell,
        initial_thread: preloaded_initial_thread,
        auth_session,
        ws,
    } = ready;

    let initial_thread =
        pick_initial_thread(&shell.threads).filter(|_| !sink.only_threads && !sink.background);
    let initial_thread_id = initial_thread.map(|t| t.id.clone());
    let initial_project_cwd = initial_thread
        .and_then(|t| {
            t.worktree_path
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    shell
                        .projects
                        .iter()
                        .find(|p| p.id == t.project_id)
                        .map(|p| p.workspace_root.clone())
                })
        })
        .or_else(|| {
            shell
                .projects
                .iter()
                .find(|p| p.archived_at.is_none() && !p.workspace_root.is_empty())
                .map(|p| p.workspace_root.clone())
        });
    let shell_sequence = shell.snapshot_sequence;
    let shell_event_log_id = shell.event_log_id.clone();
    let shell_project_identities = shell
        .project_identities
        .clone()
        .map(|identities| (shell_sequence, identities));
    let ws_live = ws.is_some();

    let cached_cfg = (!sink.only_threads)
        .then(|| load_cached_server_config(&descriptor.environment_id))
        .flatten();
    let cached_shell_thread_families = descriptor.capabilities.shell_thread_families == Some(true)
        || cached_cfg
            .as_ref()
            .and_then(|c| c.get("shellThreadFamilies"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let shell_older_settled = descriptor.capabilities.shell_older_settled == Some(true)
        || cached_cfg
            .as_ref()
            .and_then(|c| c.get("shellOlderSettled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let effective_ack_window = resolve_ack_window(descriptor.capabilities.ws_ack_window);
    let has_browser = descriptor.capabilities.server_browser == Some(true);
    let peer_link_pairing_codes = descriptor.capabilities.peer_link_pairing_codes == Some(true);

    let mut next_session = Session {
        base_url: base_url.clone(),
        ws_base_url,
        environment_id: descriptor.environment_id.clone(),
        peer_link_pairing_codes,
        connection_method,
        routes: Vec::new(),
        active_route_id: None,
        refused_route_ids: Vec::new(),
        asset_download_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        auth,
        agent,
        ws,
        only_threads: sink.only_threads,
        background: sink.background,
        next_req_id: 0,
        config_sub_id: None,
        config_sub_can_fallback_deltas: true,
        config_received_initial: false,
        wire_config_json: cached_cfg,
        shell_thread_families: cached_shell_thread_families,
        shell_older_settled,
        effective_ack_window,
        byte_windowed_reqs: HashSet::new(),
        acked_chunks_by_req: HashMap::new(),
        frame_assembler: SocketFrameAssembler::default(),
        thread_sequences: HashMap::new(),
        shell_sub_id: None,
        thread_sub_id: None,
        subscribed_thread_id: None,
        side_thread_subs: HashMap::new(),
        watched_commands: HashMap::new(),
        desired_side_threads: HashSet::new(),
        terminal_sub_id: None,
        terminal_target: None,
        last_terminal_attach: None,
        terminals_sub_id: None,
        has_browser,
        browser_tabs_sub_id: None,
        local_sites_sub_id: None,
        watches_local_sites: false,
        browser_stream: None,
        auth_access_sub_id: None,
        workflows_sub_id: None,
        scheduled_tasks_sub_id: None,
        worktree_setup_sub_id: None,
        worktree_setup_thread_id: None,
        prompt_suggestion_sub_id: None,
        prompt_suggestion_thread_id: None,
        provider_auth_subs: HashMap::new(),
        watched_repo: None,
        pr_refresh_sub_id: None,
        last_pr_refresh: None,
        pending_rpcs: HashMap::new(),
        in_flight_read_keys: HashMap::new(),
        coalesced_reads: HashMap::new(),
        outbox: Outbox::new(sink.clone()),
        interrupted_req_ids: HashSet::new(),
        queued_run_ids: HashSet::new(),
        shell_sequence,
        shell_event_log_id,
        shell_project_identities,
        shell_received_initial: false,
        shell_resub_attempted: false,
        needs_shell_http_refresh: false,
        shell_http_in_flight: false,
        last_inbound_at: Instant::now(),
        last_activity_at: Instant::now(),
        ws_read_timeout: if sink.only_threads {
            Duration::from_millis(100)
        } else if sink.background {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(5)
        },
        ws_nonblocking: false,
        first_ping_sent_at: None,
        last_ping_sent_at: None,
        wake_probe_deadline: None,
        reconnect_at: None,
        reconnect_attempts: 0,
        renewal_retry_at: None,
        renewal_attempts: 0,
    };

    if ws_live {
        if let Err(err) = next_session.subscribe_server() {
            sink.emit(ClientEvent::Notice(format!(
                "Live shell stream degraded: {err}"
            )));
        }
    } else {
        next_session.schedule_reconnect();
    }

    sink.emit(ClientEvent::Connected {
        base_url,
        bearer_token: persisted_bearer,
        descriptor: Box::new(descriptor),
        ws_live,
        paired_over_https,
        via_t3_connect,
    });
    let resolved_auth_session = auth_session.unwrap_or_else(|| {
        if matches!(next_session.auth, SessionAuth::None) {
            AuthSessionState::default()
        } else {
            AuthSessionState::unknown()
        }
    });
    sink.emit(ClientEvent::SessionLoaded(resolved_auth_session));
    sink.emit(ClientEvent::ShellLoaded(shell));

    if let Some((tid, detail)) = preloaded_initial_thread {
        let seq = detail.snapshot_sequence;
        next_session.thread_sequences.insert(tid.clone(), seq);
        sink.emit(ClientEvent::ThreadSequenceUpdated {
            thread_id: tid.clone(),
            sequence: seq,
        });
        emit_thread_projection(
            &next_session.environment_id,
            &tid,
            &detail.projection,
            detail.history_cursor,
            detail.has_more_history,
            sink,
        );
        if next_session.ws.is_some() {
            let _ = next_session.subscribe_thread(&tid, Some(seq));
        }
    } else if let Some(tid) = initial_thread_id {
        load_and_subscribe_thread(&mut next_session, &tid, sink);
    }
    if ws_live
        && !sink.only_threads
        && !sink.background
        && let Some(cwd) = initial_project_cwd
        && !cwd.is_empty()
    {
        next_session.refresh_vcs(&cwd);
    }

    next_session
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_connected_session(
    agent: ureq::Agent,
    base_url: String,
    ws_base_url: Option<String>,
    descriptor: EnvironmentDescriptor,
    auth: SessionAuth,
    persisted_bearer: String,
    paired_over_https: bool,
    via_t3_connect: bool,
    allow_offline_retry: bool,
    sink: &EventSink,
) -> ConnectOutcome {
    match bootstrap_session_streams(
        &agent,
        &base_url,
        ws_base_url.as_deref(),
        if via_t3_connect { "relay" } else { "direct" },
        &auth,
        sink.only_threads || sink.background,
        descriptor.capabilities.shell_older_settled == Some(true),
    ) {
        Ok(ready) => ConnectOutcome::Connected(Box::new(commit_connected_session(
            ready,
            agent,
            base_url,
            ws_base_url,
            descriptor,
            auth,
            persisted_bearer,
            paired_over_https,
            via_t3_connect,
            if via_t3_connect { "relay" } else { "direct" },
            sink,
        ))),
        Err(SessionBootstrapError::Unauthorized(err)) => {
            sink.emit(ClientEvent::SessionRevoked(err));
            ConnectOutcome::Failed
        }
        Err(SessionBootstrapError::Other(err)) => {
            if allow_offline_retry && is_transient_connect_error(&err) {
                return ConnectOutcome::Offline(err);
            }
            sink.emit(ClientEvent::Error(err));
            ConnectOutcome::Failed
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn obtain_relay_dpop_token(
    relay_agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &mut PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: &DpopKeyPair,
    cache: &mut Option<CachedRelayDpopToken>,
    force_refresh: bool,
    existing_clerk_jwt: Option<&str>,
    sink: &EventSink,
) -> Result<String, String> {
    let required_scope = format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}");
    if !force_refresh
        && let Some(entry) = cache.as_ref()
        && entry.scope == required_scope
        && entry.expires_at > Instant::now() + Duration::from_secs(120)
    {
        return Ok(entry.access_token.clone());
    }

    let minted_jwt;
    let clerk_jwt = if let Some(jwt) = existing_clerk_jwt {
        jwt
    } else {
        minted_jwt =
            mint_clerk_jwt_with_rotation(relay_agent, cfg, account, latest_client_token, sink)?;
        minted_jwt.as_str()
    };

    let exchanged = relay_exchange_dpop_token(
        relay_agent,
        &cfg.relay_url,
        clerk_jwt,
        &required_scope,
        dpop_key,
    )?;
    let token = exchanged.access_token.clone();
    *cache = Some(exchanged);
    Ok(token)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mint_t3_connect_host_session(
    relay_agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &mut PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: &Arc<DpopKeyPair>,
    environment_id: &str,
    label: &str,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    force_refresh_relay_token: bool,
    sink: &EventSink,
) -> Result<(ureq::Agent, String, String, EnvironmentDescriptor, String, Duration), DpopExchangeError>
{
    mint_t3_connect_host_session_ex(
        relay_agent,
        cfg,
        account,
        latest_client_token,
        dpop_key,
        environment_id,
        label,
        relay_cache,
        force_refresh_relay_token,
        None,
        sink,
    )
}

/// Mints a T3 Connect DPoP host session. When `direct_endpoint` is `Some((direct_agent, direct_http))`,
/// re-verifies the direct host descriptor after cloud bootstrap confirms `environment_id` and
/// exchanges `/oauth/token` directly against `direct_http` (matching Electron `authorizeDpop`
/// with `directEndpoint`), never depending on the relay tunnel.
#[allow(clippy::too_many_arguments)]
pub(super) fn mint_t3_connect_host_session_ex(
    relay_agent: &ureq::Agent,
    cfg: &T3ConnectConfig,
    account: &mut PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: &Arc<DpopKeyPair>,
    environment_id: &str,
    label: &str,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    force_refresh_relay_token: bool,
    direct_endpoint: Option<(&ureq::Agent, &str)>,
    sink: &EventSink,
) -> Result<(ureq::Agent, String, String, EnvironmentDescriptor, String, Duration), DpopExchangeError>
{
    let direct_endpoint = direct_endpoint
        .map(|(agent, url)| t3_connect_direct_url(url).map(|url| (agent, url)))
        .transpose()
        .map_err(DpopExchangeError::Revoked)?;

    let relay_token = obtain_relay_dpop_token(
        relay_agent,
        cfg,
        account,
        latest_client_token,
        dpop_key,
        relay_cache,
        force_refresh_relay_token,
        None,
        sink,
    )
    .map_err(DpopExchangeError::from_error_message)?;

    let bootstrap = match relay_connect_environment(
        relay_agent,
        &cfg.relay_url,
        &relay_token,
        environment_id,
        dpop_key,
    ) {
        Ok(b) => b,
        Err(first_err) if !force_refresh_relay_token => {
            // Only re-mint the relay token on non-network failures (e.g. early token expiry).
            if is_transient_connect_error(&first_err) {
                return Err(DpopExchangeError::Transient(first_err));
            }
            *relay_cache = None;
            let fresh_token = obtain_relay_dpop_token(
                relay_agent,
                cfg,
                account,
                latest_client_token,
                dpop_key,
                relay_cache,
                true,
                None,
                sink,
            )
            .map_err(|_| DpopExchangeError::from_error_message(first_err))?;
            relay_connect_environment(
                relay_agent,
                &cfg.relay_url,
                &fresh_token,
                environment_id,
                dpop_key,
            )
            .map_err(DpopExchangeError::from_error_message)?
        }
        Err(err) => return Err(DpopExchangeError::from_error_message(err)),
    };

    if bootstrap.environment_id != environment_id {
        return Err(DpopExchangeError::Revoked(format!(
            "Relay returned mismatched environment ID (expected {environment_id}, got {}).",
            bootstrap.environment_id
        )));
    }

    let http_base_url = normalize_base_url(&bootstrap.endpoint.http_base_url)
        .map_err(DpopExchangeError::Revoked)?;
    let allow_loopback = is_loopback_test_relay(&cfg.relay_url);
    if !allow_loopback && !http_base_url.starts_with("https://") {
        return Err(DpopExchangeError::Revoked(
            "Security block: T3 Connect endpoint must use https://.".to_owned(),
        ));
    }
    let ws_base_url = normalize_ws_base_url(
        &bootstrap.endpoint.ws_base_url,
        &http_base_url,
        allow_loopback,
    )
    .map_err(DpopExchangeError::Revoked)?;

    if let Some((direct_agent, direct_http)) = direct_endpoint {
        // Post-cloud-bootstrap descriptor re-verification on the direct LAN/Tailnet endpoint
        // BEFORE exchanging the one-time bootstrap credential directly at `direct_http/oauth/token`!
        let descriptor = fetch_descriptor(direct_agent, &direct_http).map_err(|err| {
            DpopExchangeError::from_error_message(format!(
                "Could not reach direct endpoint {direct_http} for {label}: {err}"
            ))
        })?;
        if descriptor.environment_id != environment_id {
            return Err(DpopExchangeError::Revoked(format!(
                "Environment identity mismatch on {direct_http} (expected {environment_id}, got {}).",
                descriptor.environment_id
            )));
        }
        let (access_token, ttl) =
            exchange_dpop_bootstrap(direct_agent, &direct_http, &bootstrap.credential, dpop_key)?;
        return Ok((
            direct_agent.clone(),
            http_base_url,
            ws_base_url,
            descriptor,
            access_token,
            ttl,
        ));
    }

    let agent = build_http_agent(5, 30);

    // Verify environment identity BEFORE exchanging the DPoP bootstrap credential!
    let descriptor = fetch_descriptor(&agent, &http_base_url).map_err(|err| {
        DpopExchangeError::from_error_message(format!(
            "Could not reach T3 Connect host {label}: {err}"
        ))
    })?;
    if descriptor.environment_id != environment_id {
        return Err(DpopExchangeError::Revoked(format!(
            "Environment identity mismatch on T3 Connect tunnel (expected {environment_id}, got {}).",
            descriptor.environment_id
        )));
    }

    let (access_token, ttl) =
        exchange_dpop_bootstrap(&agent, &http_base_url, &bootstrap.credential, dpop_key)?;

    Ok((
        agent,
        http_base_url,
        ws_base_url,
        descriptor,
        access_token,
        ttl,
    ))
}

pub(super) fn build_cached_host_session(
    account: &PersistedCloudAccount,
    dpop_key: &DpopKeyPair,
    descriptor: &EnvironmentDescriptor,
    http_base_url: &str,
    ws_base_url: &str,
    access_token: &str,
    ttl: Duration,
) -> PersistedConnectHostSession {
    PersistedConnectHostSession {
        environment_id: descriptor.environment_id.clone(),
        account_id: account.account_id.clone(),
        label: descriptor.label.clone(),
        http_base_url: http_base_url.to_owned(),
        ws_base_url: ws_base_url.to_owned(),
        access_token: access_token.to_owned(),
        expires_at_epoch_ms: now_epoch_ms().saturating_add(ttl.as_millis() as u64),
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn connect_t3_connect_session(
    relay_agent: &ureq::Agent,
    cfg: T3ConnectConfig,
    mut account: PersistedCloudAccount,
    latest_client_token: &mut Option<String>,
    dpop_key: Arc<DpopKeyPair>,
    environment_id: String,
    label: String,
    cached_session: Option<PersistedConnectHostSession>,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    quiet_retry: bool,
    sink: &EventSink,
) -> ConnectOutcome {
    if let Some(tok) = latest_client_token.as_ref() {
        account.client_token = tok.clone();
    }

    if !quiet_retry {
        sink.emit(ClientEvent::Connecting(format!(
            "Connecting via T3 Connect to {label}…"
        )));
    }

    let allow_loopback = is_loopback_test_relay(&cfg.relay_url);

    // Fast path (mirrors Electron's cached `RemoteDpopAccessToken`): reuse an unexpired DPoP
    // session bound to this device's keypair to bypass Clerk + Relay on warm restarts.
    if let Some(cached) = cached_session {
        let now_ms = now_epoch_ms();
        let account_matches = !cached.account_id.is_empty()
            && !account.account_id.is_empty()
            && cached.account_id == account.account_id;
        let still_fresh = now_ms.saturating_add(90_000) < cached.expires_at_epoch_ms;
        let clear_cached = if cached.environment_id == environment_id
            && cached.dpop_thumbprint == dpop_key.thumbprint()
            && account_matches
            && still_fresh
            && let Ok(http_base_url) = normalize_base_url(&cached.http_base_url)
            && (allow_loopback || http_base_url.starts_with("https://"))
            && let Ok(ws_base_url) = normalize_ws_base_url(
                &cached.ws_base_url,
                &http_base_url,
                allow_loopback,
            )
        {
            // Reuse one persistent keep-alive agent and verify the host's unauthenticated
            // environment descriptor BEFORE sending any DPoP access token or WebSocket ticket.
            let fast_agent = build_http_agent(4, 20);
            match fetch_descriptor(&fast_agent, &http_base_url) {
                Ok(descriptor) if descriptor.environment_id == environment_id => {
                    let remaining_ms = cached
                        .expires_at_epoch_ms
                        .saturating_sub(now_epoch_ms())
                        .max(60_000);
                    let is_https = http_base_url.starts_with("https://");
                    let auth = SessionAuth::Dpop {
                        access_token: cached.access_token.clone(),
                        key_pair: Arc::clone(&dpop_key),
                        connect: Box::new(T3ConnectSessionContext {
                            config: cfg.clone(),
                            account: account.clone(),
                            environment_id: environment_id.clone(),
                            label: if descriptor.label.is_empty() {
                                if cached.label.is_empty() {
                                    label.clone()
                                } else {
                                    cached.label.clone()
                                }
                            } else {
                                descriptor.label.clone()
                            },
                            expires_at: Instant::now() + Duration::from_millis(remaining_ms),
                        }),
                    };
                    match bootstrap_session_streams(
                        &fast_agent,
                        &http_base_url,
                        Some(&ws_base_url),
                        "relay",
                        &auth,
                        sink.only_threads,
                        descriptor.capabilities.shell_older_settled == Some(true),
                    ) {
                        Ok(ready) => {
                            return ConnectOutcome::Connected(Box::new(commit_connected_session(
                                ready,
                                fast_agent,
                                http_base_url,
                                Some(ws_base_url),
                                descriptor,
                                auth,
                                String::new(),
                                is_https,
                                true,
                                "relay",
                                sink,
                            )));
                        }
                        Err(SessionBootstrapError::Unauthorized(_)) => {
                            // Cached token expired or revoked on host: clear and re-mint via relay.
                            true
                        }
                        Err(SessionBootstrapError::Other(err)) => {
                            // Never wipe cached host session on offline/network errors; still try
                            // relay once in case the host rotated its tunnel URL while we are online.
                            !is_transient_connect_error(&err)
                        }
                    }
                }
                Ok(_) => {
                    // Descriptor mismatched: clear cached session without sending credentials.
                    true
                }
                Err(err) => !is_transient_connect_error(&err),
            }
        } else {
            // Stale, expired, key-mismatched, or invalid cached endpoint: clear it.
            true
        };
        if clear_cached {
            sink.emit(ClientEvent::ConnectHostSessionCleared(
                environment_id.clone(),
            ));
        }
    }

    // Full Clerk -> Relay -> Host DPoP bootstrap with automatic retries on transient tunnel/edge blips.
    let max_attempts: usize = if quiet_retry { 1 } else { 3 };
    const RETRY_DELAYS_MS: [u64; 2] = [500, 1400];

    for attempt in 1..=max_attempts {
        if attempt > 1 && !quiet_retry {
            sink.emit(ClientEvent::Connecting(format!(
                "Connecting via T3 Connect to {label} (attempt {attempt}/{max_attempts})…"
            )));
        }

        match mint_t3_connect_host_session(
            relay_agent,
            &cfg,
            &mut account,
            latest_client_token,
            &dpop_key,
            &environment_id,
            &label,
            relay_cache,
            attempt > 1,
            sink,
        ) {
            Ok((agent, http_base_url, ws_base_url, descriptor, access_token, ttl)) => {
                let is_https = http_base_url.starts_with("https://");
                let cached_to_store = build_cached_host_session(
                    &account,
                    &dpop_key,
                    &descriptor,
                    &http_base_url,
                    &ws_base_url,
                    &access_token,
                    ttl,
                );
                let auth = SessionAuth::Dpop {
                    access_token,
                    key_pair: Arc::clone(&dpop_key),
                    connect: Box::new(T3ConnectSessionContext {
                        config: cfg.clone(),
                        account: account.clone(),
                        environment_id: environment_id.clone(),
                        label: descriptor.label.clone(),
                        expires_at: Instant::now() + ttl,
                    }),
                };
                match bootstrap_session_streams(
                    &agent,
                    &http_base_url,
                    Some(&ws_base_url),
                    "relay",
                    &auth,
                    sink.only_threads,
                    descriptor.capabilities.shell_older_settled == Some(true),
                ) {
                    Ok(ready) => {
                        sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(cached_to_store)));
                        return ConnectOutcome::Connected(Box::new(commit_connected_session(
                            ready,
                            agent,
                            http_base_url,
                            Some(ws_base_url),
                            descriptor,
                            auth,
                            String::new(),
                            is_https,
                            true,
                            "relay",
                            sink,
                        )));
                    }
                    Err(SessionBootstrapError::Unauthorized(err)) => {
                        sink.emit(ClientEvent::SessionRevoked(err));
                        return ConnectOutcome::Failed;
                    }
                    Err(SessionBootstrapError::Other(err)) => {
                        if is_transient_connect_error(&err) {
                            if attempt < max_attempts {
                                thread::sleep(Duration::from_millis(RETRY_DELAYS_MS[attempt - 1]));
                                continue;
                            }
                            return ConnectOutcome::Offline(err);
                        }
                        sink.emit(ClientEvent::Error(err));
                        return ConnectOutcome::Failed;
                    }
                }
            }
            Err(DpopExchangeError::ApprovalPending) => {
                sink.emit(ClientEvent::ConnectApprovalPending {
                    environment_id,
                    label,
                    verification_code: dpop_key.verification_code(),
                });
                return ConnectOutcome::Failed;
            }
            Err(DpopExchangeError::Transient(err)) => {
                if attempt < max_attempts {
                    thread::sleep(Duration::from_millis(RETRY_DELAYS_MS[attempt - 1]));
                    continue;
                }
                return ConnectOutcome::Offline(err);
            }
            Err(DpopExchangeError::Revoked(err)) => {
                sink.emit(ClientEvent::ConnectHostSessionCleared(environment_id));
                sink.emit(ClientEvent::Error(err));
                return ConnectOutcome::Failed;
            }
        }
    }
    ConnectOutcome::Failed
}

/// Re-mints a fresh 1-hour DPoP environment session through the T3 Connect relay.
/// Per `06_t3-connect.md`, T3 Connect sessions never self-renew against the host.
pub(super) fn renew_t3_connect_session(
    relay_agent: &ureq::Agent,
    session: &mut Session,
    latest_client_token: &mut Option<String>,
    relay_cache: &mut Option<CachedRelayDpopToken>,
    sink: &EventSink,
) -> Result<(), DpopExchangeError> {
    let (cfg, mut account, dpop_key, env_id, label) = match &session.auth {
        SessionAuth::Dpop {
            key_pair, connect, ..
        } => (
            connect.config.clone(),
            connect.account.clone(),
            Arc::clone(key_pair),
            connect.environment_id.clone(),
            connect.label.clone(),
        ),
        _ => return Ok(()),
    };
    if let Some(tok) = latest_client_token.as_ref() {
        account.client_token = tok.clone();
    }

    let direct_target = session
        .ws_base_url
        .is_none()
        .then(|| (session.agent.clone(), session.base_url.clone()));
    let (agent, http_base_url, ws_base_url, descriptor, access_token, ttl) =
        mint_t3_connect_host_session_ex(
            relay_agent,
            &cfg,
            &mut account,
            latest_client_token,
            &dpop_key,
            &env_id,
            &label,
            relay_cache,
            false,
            direct_target.as_ref().map(|(a, u)| (a, u.as_str())),
            sink,
        )?;

    let cached_to_store = build_cached_host_session(
        &account,
        &dpop_key,
        &descriptor,
        &http_base_url,
        &ws_base_url,
        &access_token,
        ttl,
    );
    sink.emit(ClientEvent::ConnectHostSessionCached(Box::new(cached_to_store)));

    if session.ws_base_url.is_some() {
        session.agent = agent;
        session.base_url = http_base_url;
        session.ws_base_url = Some(ws_base_url);
    }
    session.auth = SessionAuth::Dpop {
        access_token,
        key_pair: dpop_key,
        connect: Box::new(T3ConnectSessionContext {
            config: cfg,
            account,
            environment_id: env_id,
            label,
            expires_at: Instant::now() + ttl,
        }),
    };
    if let Some(stream) = &session.browser_stream {
        stream.renew(session.login());
    }
    Ok(())
}

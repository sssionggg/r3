#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use ring::digest;
use url::Url;

use crate::protocol::{ACCESS_TOKEN_TYPE, TimelineItem};
use crate::storage::PersistedConnectHostSession;
use crate::t3_connect::{
    CachedRelayDpopToken, RELAY_SCOPE_CONNECT, RELAY_SCOPE_STATUS, TokenDeadline,
    make_relay_http_agent, relay_exchange_dpop_token,
};

use super::dispatch::extract_rpc_failure_detail;
use super::http::{
    ConnectOutcome, DpopExchangeError, connect_t3_connect_session, exchange_dpop_bootstrap,
    mint_t3_connect_host_session_ex, normalize_base_url, normalize_ws_base_url, now_epoch_ms,
};
use super::*;

mod awaited;
mod browser;
mod changes;
mod delivery;
mod following;
mod terminals;

fn respond_json(stream: &mut TcpStream, status: &str, body: &Value) {
    let bytes = serde_json::to_vec(body).unwrap();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(header.as_bytes()).unwrap();
    stream.write_all(&bytes).unwrap();
    stream.flush().unwrap();
}

fn respond_ok(stream: &mut TcpStream, body: &Value) {
    respond_json(stream, "200 OK", body);
}

struct MockHttpRequest {
    request_line: String,
    path: String,
    headers_raw: Vec<String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

impl MockHttpRequest {
    fn read(stream: &mut TcpStream) -> Option<Self> {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return None;
        }
        let mut headers_raw = Vec::new();
        let mut headers = HashMap::new();
        let mut content_len = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                let lk = k.trim().to_ascii_lowercase();
                let val = v.trim().to_owned();
                if lk == "content-length" {
                    content_len = val.parse().unwrap_or(0);
                }
                headers.insert(lk, val);
            }
            headers_raw.push(line);
        }
        let path = request_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let mut req = Self { request_line, path, headers_raw, headers, body: Vec::new() };
        if !req.is_ws_upgrade() && content_len > 0 {
            req.body.resize(content_len, 0);
            let _ = reader.read_exact(&mut req.body);
        }
        Some(req)
    }

    fn is_ws_upgrade(&self) -> bool {
        self.path.starts_with("/ws")
            || self
                .headers
                .get("upgrade")
                .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    fn raw_head(&self) -> Vec<u8> {
        let mut raw = self.request_line.as_bytes().to_vec();
        for h in &self.headers_raw {
            raw.extend_from_slice(h.as_bytes());
        }
        raw.extend_from_slice(b"\r\n");
        raw
    }

    fn prepend_stream(&self, stream: TcpStream) -> PrependReadStream {
        PrependReadStream {
            prefix: std::io::Cursor::new(self.raw_head()),
            inner: stream,
        }
    }

    fn try_accept_ws(&self, stream: TcpStream) -> Option<MockWs> {
        tungstenite::accept(self.prepend_stream(stream)).ok().map(MockWs)
    }

    fn accept_ws(&self, stream: TcpStream) -> MockWs {
        MockWs(tungstenite::accept(self.prepend_stream(stream)).expect("accept ws"))
    }
}

fn rpc_chunk(request_id: &str, values: Value) -> Value {
    json!({ "_tag": "Chunk", "requestId": request_id, "values": values })
}

struct MockWs(WebSocket<PrependReadStream>);

impl MockWs {
    fn next_json(&mut self) -> Option<Value> {
        loop {
            match self.0.read().ok()? {
                Message::Text(txt) => return Some(serde_json::from_str(txt.as_str()).unwrap()),
                Message::Close(_) => return None,
                _ => continue,
            }
        }
    }

    fn send_text(&mut self, text: String) {
        self.0.send(Message::Text(text.into())).unwrap();
    }

    fn send_json(&mut self, payload: &Value) {
        self.send_text(payload.to_string());
    }

    fn exit(&mut self, request_id: &str, exit: Value) {
        self.send_json(&json!({ "_tag": "Exit", "requestId": request_id, "exit": exit }));
    }

    fn exit_ok(&mut self, request_id: &str, value: Value) {
        self.exit(request_id, json!({ "_tag": "Success", "value": value }));
    }

    fn try_exit_ok(&mut self, request_id: &str, value: Value) {
        let msg = json!({
            "_tag": "Exit",
            "requestId": request_id,
            "exit": { "_tag": "Success", "value": value },
        });
        let _ = self.0.send(Message::Text(msg.to_string().into()));
    }

    fn exit_fail(&mut self, request_id: &str, error: Value) {
        self.exit(
            request_id,
            json!({ "_tag": "Failure", "cause": [{ "_tag": "Fail", "error": error }] }),
        );
    }

    fn chunk(&mut self, request_id: &str, values: Value) {
        self.send_json(&rpc_chunk(request_id, values));
    }
}

fn mock_environment_json(
    id: &str,
    label: &str,
    server_version: &str,
    capabilities: Option<Value>,
) -> Value {
    let mut env = json!({
        "environmentId": id,
        "label": label,
        "platform": { "os": "darwin", "arch": "arm64" },
        "serverVersion": server_version,
        "orchestrationProtocolVersion": 2,
    });
    if let Some(caps) = capabilities {
        env["capabilities"] = caps;
    }
    env
}

fn mock_oauth_token_json(
    access_token: &str,
    token_type: &str,
    expires_in: u64,
    scope: &str,
) -> Value {
    json!({
        "access_token": access_token,
        "token_type": token_type,
        "issued_token_type": ACCESS_TOKEN_TYPE,
        "expires_in": expires_in,
        "scope": scope,
    })
}

fn mock_project_json(id: &str, title: &str, workspace_root: &str, updated_at: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "workspaceRoot": workspace_root,
        "createdAt": "2026-12-18T00:00:00Z",
        "updatedAt": updated_at,
    })
}

fn mock_thread_json(
    id: &str,
    project_id: &str,
    title: &str,
    created_at: &str,
    updated_at: &str,
    extra: Value,
) -> Value {
    let mut obj = json!({
        "id": id,
        "projectId": project_id,
        "title": title,
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.4" },
        "status": "idle",
        "createdAt": created_at,
        "updatedAt": updated_at,
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    obj
}

fn respond_standard_bootstrap(
    stream: &mut TcpStream,
    path: &str,
    env_json: &Value,
    ws_ticket: &str,
    snapshot_sequence: u64,
) {
    let body = if path == "/.well-known/t3/environment" {
        env_json.clone()
    } else if path == "/api/auth/session" {
        json!({
            "authenticated": true,
            "auth": { "policy": "loopback-browser" },
            "role": "owner",
            "scopes": ["orchestration:read", "orchestration:operate"],
        })
    } else if path.starts_with("/api/auth/websocket-ticket") {
        json!({ "ticket": ws_ticket })
    } else if path.starts_with("/api/orchestration/shell") {
        json!({ "snapshotSequence": snapshot_sequence, "projects": [], "threads": [] })
    } else {
        respond_json(stream, "404 Not Found", &json!({}));
        return;
    };
    respond_ok(stream, &body);
}

fn spawn_mock_server(
    max_conns: usize,
    on_ws: impl Fn(u16, MockHttpRequest, TcpStream) + Send + Sync + 'static,
    mut on_http: impl FnMut(u16, MockHttpRequest, &mut TcpStream) + Send + 'static,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock t3 server");
    let port = listener.local_addr().unwrap().port();
    let on_ws = Arc::new(on_ws);
    let handle = thread::spawn(move || {
        let mut ws_handles = Vec::new();
        for _ in 0..max_conns {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let Some(req) = MockHttpRequest::read(&mut stream) else {
                continue;
            };
            if req.is_ws_upgrade() {
                let on_ws = Arc::clone(&on_ws);
                ws_handles.push(thread::spawn(move || on_ws(port, req, stream)));
                continue;
            }
            on_http(port, req, &mut stream);
        }
        for h in ws_handles {
            let _ = h.join();
        }
    });
    (port, handle)
}

fn spawn_bootstrap_server(
    env_json: Value,
    ws_ticket: &'static str,
    snapshot_sequence: u64,
    on_ws: impl Fn(String, MockWs) + Send + Sync + 'static,
) -> (String, thread::JoinHandle<()>) {
    let (port, handle) = spawn_mock_server(
        8,
        move |_, req, stream| on_ws(req.path.clone(), req.accept_ws(stream)),
        move |_, req, stream| {
            respond_standard_bootstrap(stream, &req.path, &env_json, ws_ticket, snapshot_sequence);
        },
    );
    (format!("http://127.0.0.1:{port}"), handle)
}

/// A lifetime too long to add to the clock used to take the worker down with it.
#[test]
fn a_token_said_to_last_forever_is_kept_for_a_day() {
    const DAY: Duration = Duration::from_secs(86_400);
    let (port, server) = spawn_mock_server(
        2,
        |_, _, _| {},
        |_, _, stream| {
            respond_ok(
                stream,
                &json!({
                    "access_token": "tok",
                    "token_type": "DPoP",
                    "issued_token_type": ACCESS_TOKEN_TYPE,
                    "expires_in": u64::MAX,
                    "scope": "environment:connect",
                }),
            );
        },
    );
    let url = format!("http://127.0.0.1:{port}");
    let agent = ureq::AgentBuilder::new().build();
    let key = DpopKeyPair::generate().expect("a key");

    let Ok((token, ttl)) = exchange_dpop_bootstrap(&agent, &url, "one-time", &key) else {
        panic!("the host's answer is taken");
    };
    assert_eq!((token.as_str(), ttl), ("tok", DAY));

    let relay = relay_exchange_dpop_token(&agent, &url, "jwt", "environment:connect", &key)
        .expect("the relay's answer is taken");
    assert!(relay.expires_at.monotonic > Instant::now());
    assert!(relay.expires_at.monotonic <= Instant::now() + DAY);
    assert!(relay.expires_at.wall > std::time::SystemTime::now());
    assert!(relay.expires_at.wall <= std::time::SystemTime::now() + DAY);
    server.join().expect("both were asked");
}

fn bearer_connect_config(base_url: String, credential: &str) -> ConnectConfig {
    ConnectConfig {
        base_url,
        credential: credential.to_owned(),
        auth_mode: AuthMode::BearerToken,
        expected_environment_id: None,
        require_https: false,
    }
}

fn connect_bridge(config: ConnectConfig) -> ServerBridge {
    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::Connect(config));
    bridge
}

fn poll_bridge_until(
    bridge: &ServerBridge,
    timeout: Duration,
    poll_interval: Duration,
    mut on_batch: impl FnMut(Vec<ClientEvent>) -> bool,
) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if on_batch(bridge.drain()) {
            break;
        }
        thread::sleep(poll_interval);
    }
}

fn decode_jwt_payload(jwt: &str) -> Value {
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    serde_json::from_slice(&B64_URL.decode(parts[1]).unwrap()).unwrap()
}

struct T3ConnectHarness {
    relay_agent: ureq::Agent,
    cfg: T3ConnectConfig,
    account: PersistedCloudAccount,
    latest_client_token: Option<String>,
    dpop_key: Arc<DpopKeyPair>,
    relay_cache: Option<CachedRelayDpopToken>,
    sink: EventSink,
    rx: mpsc::Receiver<ClientEvent>,
}

impl T3ConnectHarness {
    fn new(
        base_url: String,
        timeout_secs: u64,
        account: PersistedCloudAccount,
        dpop_key: Arc<DpopKeyPair>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            relay_agent: make_relay_http_agent(timeout_secs),
            cfg: T3ConnectConfig {
                relay_url: base_url.clone(),
                clerk_frontend_api: base_url,
                clerk_jwt_template: "t3-relay".to_owned(),
            },
            account,
            latest_client_token: None,
            dpop_key,
            relay_cache: None,
            sink: EventSink::new(tx, Arc::default()),
            rx,
        }
    }

    fn connect(
        &mut self,
        environment_id: &str,
        label: &str,
        cached_session: Option<PersistedConnectHostSession>,
        quiet_retry: bool,
    ) -> ConnectOutcome {
        connect_t3_connect_session(
            &self.relay_agent,
            self.cfg.clone(),
            self.account.clone(),
            &mut self.latest_client_token,
            Arc::clone(&self.dpop_key),
            environment_id.to_owned(),
            label.to_owned(),
            cached_session,
            &mut self.relay_cache,
            quiet_retry,
            &self.sink,
        )
    }

    fn drain_events(&self) -> Vec<ClientEvent> {
        self.rx.try_iter().collect()
    }
}

#[test]
fn connects_over_http_and_streams_effect_rpc_over_websocket() {
    let ws_result: Arc<Mutex<(bool, Option<String>)>> = Arc::new(Mutex::new((false, None)));
    let ws_res_srv = Arc::clone(&ws_result);

    let (port, server_thread) = spawn_mock_server(
        8,
        move |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            let mut shell_req_id = None;
            let mut thread_req_id = None;

            for _ in 0..30 {
                let Some(env) = ws.next_json() else { break };
                match env.get("_tag").and_then(Value::as_str) {
                    Some("Request") => {
                        let id = env["id"].as_str().unwrap().to_owned();
                        match env["tag"].as_str().unwrap() {
                            "server.getConfig" => ws.exit_ok(
                                &id,
                                json!({
                                    "cwd": "/tmp/t3code",
                                    "scratchWorkspaceRoot": "/tmp/managed/scratch",
                                    "providers": [{
                                        "instanceId": "codex",
                                        "driver": "codex",
                                        "displayName": "Codex",
                                        "status": "ready",
                                        "enabled": true,
                                        "installed": true,
                                        "models": [{ "slug": "gpt-5.4", "name": "GPT-5.4", "isDefault": true }]
                                    }]
                                }),
                            ),
                            "server.getUsageSummary" => {
                                assert_eq!(
                                    env["payload"],
                                    json!({
                                        "sinceDay": "2026-12-14",
                                        "untilDay": "2026-12-20",
                                        "resolution": "day",
                                        "timeZone": "Asia/Kuala_Lumpur",
                                        "awaitRefresh": true
                                    })
                                );
                                ws.exit_ok(
                                    &id,
                                    json!({
                                        "sinceDay": "2026-12-14",
                                        "untilDay": "2026-12-20",
                                        "timeZone": "Asia/Kuala_Lumpur",
                                        "sources": [{ "distinctSessions": 3 }]
                                    }),
                                );
                            }
                            "projects.ensureScratch" => {
                                assert_eq!(env["payload"], json!({}));
                                ws.exit_ok(&id, json!({ "projectId": "p-scratch" }));
                            }
                            "orchestration.subscribeShell" => {
                                shell_req_id = Some(id.clone());
                                // First send the exact project-enrichment snapshot real servers emit
                                // on resume (`resolvedRepositoryIdentityRoots` + `threads: []`), followed
                                // by a live thread patch. Enrichment MUST NOT wipe threads or projects!
                                ws.chunk(
                                    &id,
                                    json!([
                                        {
                                            "kind": "snapshot",
                                            "snapshot": {
                                                "schemaVersion": 1,
                                                "snapshotSequence": 10,
                                                "projects": [mock_project_json(
                                                    "p-1",
                                                    "t3code",
                                                    "/tmp/t3code",
                                                    "2026-12-18T03:05:00Z",
                                                )],
                                                "threads": [],
                                                "archivedThreads": []
                                            },
                                            "resolvedRepositoryIdentityRoots": ["/tmp/t3code"]
                                        },
                                        {
                                            "kind": "thread.patched",
                                            "sequence": 11,
                                            "location": "active",
                                            "threadId": "thr-live",
                                            "patch": { "status": "running" }
                                        }
                                    ]),
                                );
                            }
                            "orchestration.getArchivedShellSnapshot" => ws.exit_ok(
                                &id,
                                json!({
                                    "snapshotSequence": 11,
                                    "projects": [],
                                    "threads": [mock_thread_json(
                                        "thr-arch",
                                        "p-1",
                                        "Archived thread",
                                        "2026-12-16T00:00:00Z",
                                        "2026-12-17T00:00:00Z",
                                        json!({ "archivedAt": "2026-12-17T00:00:00Z" }),
                                    )]
                                }),
                            ),
                            "orchestration.subscribeThread" => {
                                thread_req_id = Some(id.clone());
                                ws.chunk(
                                    &id,
                                    json!([{
                                        "kind": "event",
                                        "event": {"type": "message.updated", "payload": {
                                            "id":"msg-mobile", "role":"user", "createdBy":"user", "creationSource":"mobile",
                                            "text":"three words here", "createdAt":crate::protocol::now_iso8601_utc()
                                        }}
                                    }, {
                                        "kind": "event",
                                        "event": {"type":"run.updated", "payload":{
                                            "id":"run-hours", "status":"completed",
                                            "startedAt":crate::protocol::iso8601_utc_from_epoch_secs(crate::protocol::epoch_secs_now() - 120),
                                            "completedAt":crate::protocol::now_iso8601_utc()
                                        }}
                                    }, {
                                        "kind": "text-delta",
                                        "sequence": 12,
                                        "target": "message",
                                        "id": "m-stream",
                                        "mirrorItemId": "it-stream",
                                        "offset": 0,
                                        "chunk": "Hello from live WS!",
                                        "occurredAt": "2026-12-18T03:15:00Z",
                                        "done": true
                                    }]),
                                );
                            }
                            "orchestration.dispatchCommand" => {
                                let payload = &env["payload"];
                                if payload["type"] == "runtime-request.respond" {
                                    assert_eq!(payload["threadId"], "thr-live");
                                    match payload["requestId"].as_str() {
                                        Some("review") => {
                                            assert_eq!(payload["decision"], "accept");
                                            ws.exit_fail(&id, json!({ "detail": "No longer pending" }));
                                        }
                                        Some("answers") => {
                                            assert_eq!(
                                                payload["answers"],
                                                json!({"area":"ui", "scope":["chat","files"]})
                                            );
                                            ws.exit_ok(&id, json!({ "sequence": 13 }));
                                        }
                                        _ => panic!("unexpected request"),
                                    }
                                    continue;
                                }
                                let dispatched = env
                                    .pointer("/payload/text")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned);
                                ws_res_srv.lock().unwrap().1 = dispatched;
                                ws.exit_ok(&id, json!({ "sequence": 13 }));
                                break;
                            }
                            _ => ws.exit_ok(&id, json!({})),
                        }
                    }
                    Some("Ack") => {
                        let rid = env["requestId"].as_str().unwrap_or("");
                        if shell_req_id.as_deref() == Some(rid)
                            || thread_req_id.as_deref() == Some(rid)
                        {
                            ws_res_srv.lock().unwrap().0 = true;
                        }
                    }
                    _ => {}
                }
            }
        },
        |_, req, stream| match req.path.as_str() {
            "/.well-known/t3/environment" => respond_ok(
                stream,
                &mock_environment_json("env-mock", "Mock MacBook", "0.1.16", None),
            ),
            "/oauth/token" => respond_ok(
                stream,
                &mock_oauth_token_json(
                    "tok-live-123",
                    "Bearer",
                    3600,
                    "orchestration:read orchestration:operate",
                ),
            ),
            "/api/auth/session" => respond_ok(
                stream,
                &json!({
                    "authenticated": true,
                    "sessionId": "sess-mock-1",
                    "sessionMethod": "bearer-token",
                    "scopes": ["orchestration:read", "orchestration:operate", "terminal:operate"],
                    "permissions": ["orchestration:read", "orchestration:operate", "terminal:operate", "source-control:write", "filesystem:write"],
                    "expiresAt": "2026-12-19T00:00:00Z"
                }),
            ),
            path if path.starts_with("/api/orchestration/shell") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 10,
                    "projects": [
                        mock_project_json("p-1", "t3code", "/tmp/t3code", "2026-12-18T03:00:00Z"),
                        mock_project_json("p-2", "other-repo", "/tmp/other-repo", "2026-12-18T02:00:00Z"),
                    ],
                    "threads": [
                        mock_thread_json(
                            "thread:subagent:hidden",
                            "p-1",
                            "Subagent worker",
                            "2026-12-18T00:00:00Z",
                            "2026-12-18T04:00:00Z",
                            json!({
                                "lineage": {
                                    "parentThreadId": "thr-live",
                                    "relationshipToParent": "subagent",
                                    "rootThreadId": "thr-live"
                                }
                            }),
                        ),
                        mock_thread_json(
                            "thr-settled",
                            "p-1",
                            "Settled thread",
                            "2026-12-18T00:00:00Z",
                            "2026-12-18T02:00:00Z",
                            json!({
                                "settledOverride": "settled",
                                "settledAt": "2026-12-18T02:00:00Z"
                            }),
                        ),
                        mock_thread_json(
                            "thr-live",
                            "p-1",
                            "Live thread",
                            "2026-12-18T00:00:00Z",
                            "2026-12-18T03:00:00Z",
                            json!({}),
                        ),
                    ],
                    "archivedThreads": []
                }),
            ),
            "/api/auth/websocket-ticket/rpc" => respond_ok(
                stream,
                &json!({ "ticket": "ws-ticket-xyz", "expiresAt": "2026-12-18T04:00:00Z" }),
            ),
            "/api/orchestration/threads/thr-live" => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 10,
                    "projection": {
                        "messages": [],
                        "visibleTurnItems": [{
                            "sourceItemId": "u-1",
                            "item": {
                                "id": "u-1",
                                "type": "user_message",
                                "status": "completed",
                                "messageId": "m-1",
                                "text": "Ping from Rune",
                                "updatedAt": "2026-12-18T03:00:00Z"
                            }
                        }]
                    }
                }),
            ),
            path => respond_json(stream, "404 Not Found", &json!({ "error": path })),
        },
    );

    let bridge = connect_bridge(ConnectConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        credential: "PAIR-CODE-123".to_owned(),
        auth_mode: AuthMode::PairingCode,
        expected_environment_id: Some("env-mock".to_owned()),
        require_https: false,
    });

    let mut app = crate::app::AppState::new(false);
    let mut scratch_result = None;
    let recap_id = Uuid::new_v4();
    let mut recap_sessions = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ready = false;

    poll_bridge_until(
        &bridge,
        deadline.saturating_duration_since(Instant::now()),
        Duration::from_millis(20),
        |events| {
            for ev in events {
                app.apply_event(ev);
            }
            ready = app.connection.is_live()
                && app
                    .threads
                    .iter()
                    .any(|t| t.id == "thr-live" && t.status == "running")
                && !app.providers.is_empty()
                && app.active_timeline().iter().any(|it| {
                    matches!(it, TimelineItem::AssistantMessage { text, .. } if text == "Hello from live WS!")
                });
            ready
        },
    );

    if ready {
        bridge.send(ClientCommand::LoadArchivedThreads);
        bridge.send(ClientCommand::EnsureScratchProject { request_id: "scratch-test".into() });
        bridge.send(ClientCommand::LoadUsageSummary {
            bounds: Box::new(UsageWindowBounds {
                since_day: "2026-12-14".into(),
                until_day: "2026-12-20".into(),
                time_zone: "Asia/Kuala_Lumpur".into(),
                resolution: "day".into(),
                since_time: None,
                until_time: None,
            }),
            await_refresh: true,
            recap_id: Some(recap_id),
        });
        poll_bridge_until(
            &bridge,
            deadline.saturating_duration_since(Instant::now()),
            Duration::from_millis(5),
            |events| {
                for ev in events {
                    match ev {
                        ClientEvent::ScratchProjectResolved { request_id, result } => {
                            assert_eq!(request_id, "scratch-test");
                            scratch_result = Some(result.unwrap());
                        }
                        ClientEvent::RecapUsageLoaded { id, summary } => {
                            assert_eq!(id, recap_id);
                            recap_sessions = Some(summary.unwrap().sources[0].distinct_sessions);
                        }
                        other => app.apply_event(other),
                    }
                }
                scratch_result.is_some()
                    && !app.archived_threads.is_empty()
                    && recap_sessions.is_some()
            },
        );
        let key = |id: &str| RuntimeKey { thread_id: "thr-live".into(), request_id: id.into() };
        bridge.send(ClientCommand::RespondRuntime {
            key: key("review"),
            response: RuntimeResponse::Decision("accept".into()),
        });
        bridge.send(ClientCommand::RespondRuntime {
            key: key("answers"),
            response: RuntimeResponse::Answers {
                answers: HashMap::from([
                    ("area".into(), json!("ui")),
                    ("scope".into(), json!(["chat", "files"])),
                ]),
                model_selection: None,
            },
        });
        let mut replies = HashMap::new();
        poll_bridge_until(
            &bridge,
            deadline.saturating_duration_since(Instant::now()),
            Duration::from_millis(10),
            |events| {
                for event in events {
                    if let ClientEvent::RuntimeResponseFinished { key, result } = event {
                        replies.insert(key, result);
                    } else {
                        app.apply_event(event);
                    }
                }
                replies.len() >= 2
            },
        );
        assert_eq!(replies[&key("review")], Err("No longer pending".into()));
        assert_eq!(replies[&key("answers")], Ok(()));
        bridge.send(ClientCommand::SendMessage {
            thread_id: "thr-live".to_owned(),
            message_id: "msg-live-1".to_owned(),
            draft: Box::new(MessageDraft::text_only(ComposerKind::Main, "Ship it!".to_owned())),
            model_selection: None,
            title_seed: None,
            dispatch_mode: None,
            target_run_id: None,
        });
        thread::sleep(Duration::from_millis(80));
    }

    bridge.send(ClientCommand::Disconnect);
    server_thread.join().expect("mock server join");
    let (got_ack, dispatched) = ws_result.lock().unwrap().clone();

    assert!(app.connection.is_live(), "expected connected state");
    assert!(app.auth_session.authenticated, "expected auth session loaded");
    assert_eq!(app.environment.label, "Mock MacBook");
    assert_eq!(app.providers.len(), 1);
    assert_eq!(app.scratch_workspace_root.as_deref(), Some("/tmp/managed/scratch"));
    assert_eq!(scratch_result.as_deref(), Some("p-scratch"));
    assert_eq!(recap_sessions, Some(3));
    let history = &app.recent_activity.environments["env-mock"]["thr-live"];
    assert_eq!(history.prompts["msg-mobile"].words, 3);
    assert_eq!(history.prompts["msg-mobile"].mobile, Some(true));
    assert!(history.runs.contains_key("run-hours"));
    assert!(app.usage_cache.is_empty());
    // Enrichment snapshot with `resolvedRepositoryIdentityRoots` + `threads: []` MUST NOT wipe
    // threads or drop projects outside the enrichment subset!
    assert_eq!(app.projects.len(), 2, "unlisted project p-2 must survive enrichment");
    assert_eq!(app.threads.len(), 3, "enrichment snapshot must never wipe threads");
    assert_eq!(
        app.selected_thread.as_deref(),
        Some("thr-live"),
        "initial thread selection must skip subagent & settled rows"
    );
    let active_p1 = app.filtered_threads_for_project("p-1");
    assert_eq!(active_p1.len(), 1);
    assert_eq!(active_p1[0].id, "thr-live");
    assert_eq!(active_p1[0].status, "running");
    assert_eq!(app.archived_threads.len(), 1);
    assert_eq!(app.archived_threads[0].id, "thr-arch");
    assert!(got_ack, "client must send Effect RPC Ack for Chunk frames");
    assert_eq!(dispatched.as_deref(), Some("Ship it!"));
}

#[test]
fn rejects_invalid_url_schemes_and_embedded_credentials() {
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "https://user:pass@example.com",
        "https://example.com?token=abc",
    ] {
        assert!(normalize_base_url(bad).is_err(), "{bad}");
    }
    assert_eq!(
        normalize_base_url("https://t3.example.ts.net/").unwrap(),
        "https://t3.example.ts.net"
    );

    let (origin, code) =
        parse_pairing_url("https://mac.t3.codes/pair#token=TESTCODE0001").unwrap();
    assert_eq!(origin, "https://mac.t3.codes");
    assert_eq!(code, "TESTCODE0001");

    let (deep_origin, deep_code) = parse_pairing_url(
        "t3code://pair?pairingUrl=http%3A%2F%2F127.0.0.1%3A51012%2Fpair%23token%3DPAIR99",
    )
    .unwrap();
    assert_eq!(deep_origin, "http://127.0.0.1:51012");
    assert_eq!(deep_code, "PAIR99");

    assert!(parse_pairing_url("https://user:pass@mac.t3.codes/pair#token=NOPE").is_none());
}

#[test]
fn rejects_https_to_http_downgrade_without_sending_token() {
    let bridge = connect_bridge(ConnectConfig {
        expected_environment_id: Some("env-https".to_owned()),
        require_https: true,
        ..bearer_connect_config("http://127.0.0.1:9".to_owned(), "secret-https-token")
    });

    let mut got_block = false;
    poll_bridge_until(&bridge, Duration::from_secs(2), Duration::from_millis(10), |events| {
        for ev in events {
            if let ClientEvent::Error(msg) = ev
                && msg.contains("HTTPS")
            {
                assert!(!msg.contains("secret-https-token"));
                got_block = true;
            }
        }
        got_block
    });
    assert!(got_block, "must refuse HTTPS->HTTP token downgrade");
}

#[test]
fn rejects_environment_identity_mismatch_without_sending_token() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let port = listener.local_addr().unwrap().port();
    let leaked_token = Arc::new(AtomicBool::new(false));
    let leaked_flag = Arc::clone(&leaked_token);

    let server_thread = thread::spawn(move || {
        listener.set_nonblocking(false).ok();
        if let Ok((mut stream, _)) = listener.accept()
            && let Some(req) = MockHttpRequest::read(&mut stream)
        {
            let raw_head = req.raw_head();
            let raw = String::from_utf8_lossy(&raw_head);
            if req.header("authorization").is_some()
                || raw.contains("Authorization:")
                || raw.contains("super-secret-bearer")
            {
                leaked_flag.store(true, Ordering::SeqCst);
            }
            respond_ok(
                &mut stream,
                &json!({
                    "environmentId": "env-imposter-999",
                    "label": "Different Host",
                    "platform": { "os": "darwin", "arch": "arm64" }
                }),
            );
        }
    });

    let bridge = connect_bridge(ConnectConfig {
        expected_environment_id: Some("env-expected-123".to_owned()),
        ..bearer_connect_config(format!("http://127.0.0.1:{port}"), "super-secret-bearer")
    });

    let mut got_mismatch = false;
    poll_bridge_until(&bridge, Duration::from_secs(3), Duration::from_millis(15), |events| {
        for ev in events {
            if let ClientEvent::IdentityMismatch { expected_id, actual_id, .. } = ev {
                assert_eq!(expected_id, "env-expected-123");
                assert_eq!(actual_id, "env-imposter-999");
                got_mismatch = true;
            }
        }
        got_mismatch
    });

    drop(bridge);
    let _ = server_thread.join();
    assert!(got_mismatch, "expected IdentityMismatch event");
    assert!(
        !leaked_token.load(Ordering::SeqCst),
        "bearer token must NEVER be sent before environment identity matches"
    );
}

#[test]
fn t3_connect_dpop_flow_handles_approval_pending_ws_fallback_and_upgrade_proof() {
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate key"));
    let expected_jkt = dpop_key.thumbprint().to_owned();
    let expected_code = dpop_key.verification_code();
    let mut oauth_attempts = 0usize;
    let verified_ws_upgrade = Arc::new(AtomicBool::new(false));
    let verified_fallback = Arc::new(AtomicBool::new(false));

    let ws_ok_srv = Arc::clone(&verified_ws_upgrade);
    let fb_ok_srv = Arc::clone(&verified_fallback);

    let (port, server_thread) = spawn_mock_server(
        15,
        move |port, req, stream| {
            let full_ws_url = Url::parse(&format!("http://127.0.0.1:{port}{}", req.path)).unwrap();
            let params: HashMap<String, String> = full_ws_url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            assert_eq!(params.get("wsTicket").map(String::as_str), Some("dpop-ws-ticket"));
            assert_eq!(params.get("connectionMethod").map(String::as_str), Some("relay"));
            let payload = decode_jwt_payload(params.get("dpop").expect("dpop query param on WS upgrade"));
            assert_eq!(payload["htm"], "GET");
            assert_eq!(payload["htu"], format!("http://127.0.0.1:{port}/ws"));
            let expected_ath =
                B64_URL.encode(digest::digest(&digest::SHA256, b"dpop-ws-ticket").as_ref());
            assert_eq!(payload["ath"], expected_ath);
            ws_ok_srv.store(true, Ordering::SeqCst);

            let mut ws = req.accept_ws(stream);
            for _ in 0..5 {
                let Some(env) = ws.next_json() else { break };
                if env.get("_tag").and_then(Value::as_str) == Some("Request") {
                    ws.try_exit_ok(env["id"].as_str().unwrap_or("1"), json!({}));
                }
            }
        },
        move |port, req, stream| {
            let assert_dpop_auth = |req: &MockHttpRequest, token: &str| {
                let expected = format!("DPoP {token}");
                assert_eq!(req.header("authorization"), Some(expected.as_str()));
                assert!(req.header("dpop").is_some());
            };
            match req.path.as_str() {
                "/v1/client/sessions/sess-cloud/tokens/t3-relay?_is_native=true" => {
                    assert_eq!(req.header("authorization"), Some("clerk-client-tok"));
                    respond_ok(stream, &json!({ "jwt": "clerk-relay-jwt" }));
                }
                "/v1/client/dpop-token" => {
                    assert!(req.header("dpop").is_some(), "DPoP proof required on dpop-token");
                    respond_ok(
                        stream,
                        &mock_oauth_token_json(
                            "relay-dpop-tok",
                            "DPoP",
                            1800,
                            "environment:status environment:connect",
                        ),
                    );
                }
                "/v1/environments/env-cloud-1/connect" => {
                    assert_dpop_auth(&req, "relay-dpop-tok");
                    let req_json: Value = serde_json::from_slice(&req.body).unwrap();
                    assert_eq!(req_json["clientProofKeyThumbprint"], expected_jkt);
                    respond_ok(
                        stream,
                        &json!({
                            "environmentId": "env-cloud-1",
                            "endpoint": {
                                "httpBaseUrl": format!("http://127.0.0.1:{port}"),
                                "wsBaseUrl": format!("ws://127.0.0.1:{port}/ws"),
                                "providerKind": "cloudflare"
                            },
                            "credential": "relay-bootstrap-1",
                            "expiresAt": "2026-12-19T00:00:00Z"
                        }),
                    );
                }
                "/.well-known/t3/environment" => respond_ok(
                    stream,
                    &mock_environment_json("env-cloud-1", "Remote Mac Studio", "0.1.16", None),
                ),
                "/oauth/token" => {
                    assert!(req.header("dpop").is_some(), "DPoP proof required on host /oauth/token");
                    let attempt = oauth_attempts;
                    oauth_attempts += 1;
                    if attempt == 0 {
                        respond_json(
                            stream,
                            "403 Forbidden",
                            &json!({ "code": "connect_approval_pending", "traceId": "tr-1" }),
                        );
                    } else {
                        respond_ok(
                            stream,
                            &mock_oauth_token_json(
                                "host-dpop-tok",
                                "DPoP",
                                3600,
                                "orchestration:read orchestration:operate",
                            ),
                        );
                    }
                }
                path if path.starts_with("/api/orchestration/shell") => {
                    assert_dpop_auth(&req, "host-dpop-tok");
                    respond_ok(
                        stream,
                        &json!({
                            "snapshotSequence": 1,
                            "projects": [],
                            "threads": [],
                            "archivedThreads": []
                        }),
                    );
                }
                "/api/auth/session" => {
                    assert_dpop_auth(&req, "host-dpop-tok");
                    respond_ok(
                        stream,
                        &json!({
                            "authenticated": true,
                            "sessionId": "sess-dpop-1",
                            "sessionMethod": "connect-dpop",
                            "scopes": ["orchestration:read", "orchestration:operate"],
                            "permissions": ["orchestration:read", "orchestration:operate"],
                            "expiresAt": "2026-12-19T00:00:00Z"
                        }),
                    );
                }
                "/api/auth/websocket-ticket/rpc" => {
                    // Return 404 to test fallback to bare `/api/auth/websocket-ticket` with a fresh DPoP proof!
                    respond_json(stream, "404 Not Found", &json!({ "error": "not found" }));
                }
                "/api/auth/websocket-ticket" => {
                    assert_eq!(req.header("authorization"), Some("DPoP host-dpop-tok"));
                    let payload = decode_jwt_payload(req.header("dpop").expect("fallback proof"));
                    assert_eq!(
                        payload["htu"],
                        format!("http://127.0.0.1:{port}/api/auth/websocket-ticket")
                    );
                    fb_ok_srv.store(true, Ordering::SeqCst);
                    respond_ok(
                        stream,
                        &json!({ "ticket": "dpop-ws-ticket", "expiresAt": "2026-12-19T00:00:00Z" }),
                    );
                }
                path => respond_json(stream, "404 Not Found", &json!({ "error": path })),
            }
        },
    );

    let mut harness = T3ConnectHarness::new(
        format!("http://127.0.0.1:{port}"),
        12,
        PersistedCloudAccount {
            client_token: "clerk-client-tok".to_owned(),
            session_id: "sess-cloud".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_1".to_owned(),
        },
        dpop_key,
    );

    // Attempt 1: host returns `connect_approval_pending` -> must emit ConnectApprovalPending with XXXX-XXXX code.
    let first = harness.connect("env-cloud-1", "Remote Mac Studio", None, false);
    assert!(matches!(first, ConnectOutcome::Failed));
    let evs1 = harness.drain_events();
    assert!(evs1.iter().any(|e| matches!(
        e,
        ClientEvent::ConnectApprovalPending { verification_code, .. } if *verification_code == expected_code
    )));

    // Attempt 2: host approves -> full DPoP session + WS fallback + WS upgrade proof succeeds and caches 1-hour session!
    let second = harness.connect("env-cloud-1", "Remote Mac Studio", None, false);
    assert!(
        matches!(second, ConnectOutcome::Connected(_)),
        "expected live DPoP T3 Connect session"
    );
    drop(second);
    let evs2 = harness.drain_events();
    assert!(evs2.iter().any(|e| matches!(
        e,
        ClientEvent::Connected { ws_live: true, via_t3_connect: true, .. }
    )));
    let cached = evs2
        .iter()
        .find_map(|e| match e {
            ClientEvent::ConnectHostSessionCached(sess) => Some((**sess).clone()),
            _ => None,
        })
        .expect("expected 1-hour DPoP host session to be cached for fast cold starts");
    assert_eq!(cached.environment_id, "env-cloud-1");
    assert!(
        verified_fallback.load(Ordering::SeqCst),
        "expected WS ticket 404 fallback with fresh DPoP proof"
    );
    assert!(
        verified_ws_upgrade.load(Ordering::SeqCst),
        "expected verified DPoP WS upgrade proof"
    );
    drop(server_thread);
}

#[test]
fn offline_t3_connect_preserves_cached_session_and_returns_offline_outcome() {
    // Bind and immediately drop a loopback listener so the port refuses connections (simulates offline).
    let dead_port = {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        l.local_addr().unwrap().port()
    };
    let dead_base = format!("http://127.0.0.1:{dead_port}");
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate DPoP key"));
    let cached = PersistedConnectHostSession {
        environment_id: "env-offline-1".to_owned(),
        account_id: "user_offline".to_owned(),
        label: "Demo Workstation".to_owned(),
        http_base_url: dead_base.clone(),
        ws_base_url: format!("ws://127.0.0.1:{dead_port}"),
        access_token: "dpop-access-1".to_owned(),
        expires_at_epoch_ms: now_epoch_ms() + 3_600_000,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
    };
    let mut harness = T3ConnectHarness::new(
        dead_base,
        2,
        PersistedCloudAccount {
            client_token: "ctok-offline".to_owned(),
            session_id: "sess-offline".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_offline".to_owned(),
        },
        dpop_key,
    );

    let outcome = harness.connect("env-offline-1", "Demo Workstation", Some(cached), true);
    assert!(
        matches!(outcome, ConnectOutcome::Offline(_)),
        "unreachable network must return Offline instead of Failed"
    );
    let evs = harness.drain_events();
    assert!(
        !evs.iter().any(|e| matches!(e, ClientEvent::ConnectHostSessionCleared(_))),
        "transient offline error must NEVER clear cached DPoP host session"
    );
    assert!(
        !evs.iter().any(|e| matches!(e, ClientEvent::SessionRevoked(_) | ClientEvent::Error(_))),
        "transient offline error must NEVER revoke session or emit fatal Error"
    );
}

#[test]
fn dpop_exchange_error_classifies_offline_vs_revoked_cleanly() {
    for msg in [
        "Network error contacting Clerk: failed to lookup address information: nodename nor servname provided",
        "Network error during relay DPoP token exchange: Network is unreachable",
        "Host tunnel unreachable (HTTP 530)",
        "T3 Connect environment bootstrap failed (HTTP 403: managed_endpoint_allocation_not_ready)",
        "Clerk auth failed (HTTP 429: Too many requests)",
    ] {
        assert!(
            matches!(
                DpopExchangeError::from_error_message(msg.to_owned()),
                DpopExchangeError::Transient(_)
            ),
            "{msg}"
        );
    }
    for msg in [
        "Clerk auth failed (HTTP 401)",
        "Clerk auth failed (HTTP 401: Unable to authenticate)",
        "T3 Connect environment bootstrap failed (HTTP 404: environment not found)",
    ] {
        assert!(
            matches!(
                DpopExchangeError::from_error_message(msg.to_owned()),
                DpopExchangeError::Revoked(_)
            ),
            "{msg}"
        );
    }
}

#[test]
fn stale_relay_token_invalid_bearer_with_transient_refresh_failure_stays_transient() {
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate DPoP key"));
    let (port, server) = spawn_mock_server(2, |_, _, _| {}, move |_, req, stream| {
        if req.path == "/v1/environments/env-1/connect" {
            assert_eq!(req.header("authorization"), Some("DPoP stale-relay-tok"));
            respond_json(
                stream,
                "401 Unauthorized",
                &json!({
                    "_tag": "RelayAuthInvalidError",
                    "code": "auth_invalid",
                    "reason": "invalid_bearer",
                    "traceId": "trace-stale",
                }),
            );
        } else if req.path.starts_with("/v1/client/sessions/sess-1/tokens/t3-relay") {
            respond_json(
                stream,
                "503 Service Unavailable",
                &json!({
                    "errors": [{ "message": "Clerk temporarily unavailable" }]
                }),
            );
        } else {
            panic!("unexpected request: {}", req.path);
        }
    });

    let base = format!("http://127.0.0.1:{port}");
    let mut h = T3ConnectHarness::new(
        base.clone(),
        5,
        PersistedCloudAccount {
            client_token: "clerk-client-tok".to_owned(),
            session_id: "sess-1".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_1".to_owned(),
        },
        Arc::clone(&dpop_key),
    );
    h.relay_cache = Some(CachedRelayDpopToken {
        access_token: "stale-relay-tok".to_owned(),
        expires_at: TokenDeadline::after(Duration::from_secs(1800)),
        scope: format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
        relay_url: base,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
        account_id: "user_1".to_owned(),
    });

    let res = mint_t3_connect_host_session_ex(
        &h.relay_agent,
        &h.cfg,
        &mut h.account,
        &mut h.latest_client_token,
        &h.dpop_key,
        "env-1",
        "Mac Studio",
        &mut h.relay_cache,
        false,
        None,
        &h.sink,
    );
    match res {
        Err(DpopExchangeError::Transient(msg)) => {
            assert!(
                msg.contains("HTTP 503"),
                "expected Clerk 503 to surface as transient error, got: {msg}"
            );
        }
        Err(DpopExchangeError::Revoked(msg)) => {
            panic!("transient refresh error after stale invalid_bearer must NOT revoke session: {msg}");
        }
        Err(DpopExchangeError::ApprovalPending) => panic!("unexpected approval pending"),
        Ok(_) => panic!("expected transient error"),
    }
    assert!(
        h.relay_cache.is_none(),
        "rejected cached relay token must remain cleared after failed refresh"
    );
    server.join().expect("server thread finished");
}

#[test]
fn stale_relay_token_invalid_bearer_with_permanent_clerk_error_surfaces_clerk_error() {
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate DPoP key"));
    let (port, server) = spawn_mock_server(2, |_, _, _| {}, move |_, req, stream| {
        if req.path == "/v1/environments/env-1/connect" {
            respond_json(
                stream,
                "401 Unauthorized",
                &json!({
                    "_tag": "RelayAuthInvalidError",
                    "code": "auth_invalid",
                    "reason": "invalid_bearer",
                }),
            );
        } else if req.path.starts_with("/v1/client/sessions/sess-1/tokens/t3-relay") {
            respond_json(
                stream,
                "401 Unauthorized",
                &json!({
                    "errors": [{ "long_message": "Session revoked remotely" }]
                }),
            );
        } else {
            panic!("unexpected request: {}", req.path);
        }
    });

    let base = format!("http://127.0.0.1:{port}");
    let mut h = T3ConnectHarness::new(
        base.clone(),
        5,
        PersistedCloudAccount {
            client_token: "clerk-client-tok".to_owned(),
            session_id: "sess-1".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_1".to_owned(),
        },
        Arc::clone(&dpop_key),
    );
    h.relay_cache = Some(CachedRelayDpopToken {
        access_token: "stale-relay-tok".to_owned(),
        expires_at: TokenDeadline::after(Duration::from_secs(1800)),
        scope: format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
        relay_url: base,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
        account_id: "user_1".to_owned(),
    });

    let res = mint_t3_connect_host_session_ex(
        &h.relay_agent,
        &h.cfg,
        &mut h.account,
        &mut h.latest_client_token,
        &h.dpop_key,
        "env-1",
        "Mac Studio",
        &mut h.relay_cache,
        false,
        None,
        &h.sink,
    );
    match res {
        Err(DpopExchangeError::Revoked(msg)) => {
            assert!(
                msg.contains("Clerk auth failed (HTTP 401: Session revoked remotely)"),
                "expected true Clerk 401 reason instead of masked invalid_bearer, got: {msg}"
            );
        }
        other => panic!("expected Revoked with Clerk error, got: {}", other.is_ok()),
    }
    server.join().expect("server thread finished");
}

#[test]
fn sleep_expired_cached_relay_token_is_refreshed_before_calling_connect() {
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate DPoP key"));
    let connect_calls = Arc::new(AtomicUsize::new(0));
    let connect_calls_srv = Arc::clone(&connect_calls);
    let (port, server) = spawn_mock_server(5, |_, _, _| {}, move |port, req, stream| {
        let base = format!("http://127.0.0.1:{port}");
        let ws_base = format!("ws://127.0.0.1:{port}");
        if req.path.starts_with("/v1/client/sessions/sess-1/tokens/t3-relay") {
            respond_ok(stream, &json!({ "jwt": "fresh-clerk-jwt" }));
        } else if req.path == "/v1/client/dpop-token" {
            respond_ok(
                stream,
                &json!({
                    "access_token": "fresh-relay-tok",
                    "issued_token_type": ACCESS_TOKEN_TYPE,
                    "token_type": "DPoP",
                    "expires_in": 1800,
                    "scope": format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
                }),
            );
        } else if req.path == "/v1/environments/env-1/connect" {
            connect_calls_srv.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                req.header("authorization"),
                Some("DPoP fresh-relay-tok"),
                "must NOT send wall-clock-expired cached relay token after sleep"
            );
            respond_ok(
                stream,
                &json!({
                    "environmentId": "env-1",
                    "endpoint": {
                        "httpBaseUrl": base,
                        "wsBaseUrl": format!("{ws_base}/ws"),
                        "providerKind": "cloudflare_tunnel"
                    },
                    "credential": "boot-cred-after-sleep"
                }),
            );
        } else if req.path == "/.well-known/t3/environment" {
            respond_ok(
                stream,
                &json!({
                    "environmentId": "env-1",
                    "label": "Mac Studio",
                    "platform": { "os": "darwin", "arch": "arm64" },
                    "serverVersion": "1.0.0",
                    "capabilities": {}
                }),
            );
        } else if req.path == "/oauth/token" {
            respond_ok(
                stream,
                &json!({
                    "access_token": "host-dpop-tok",
                    "token_type": "DPoP",
                    "expires_in": 3600
                }),
            );
        } else {
            panic!("unexpected request: {}", req.path);
        }
    });

    let base = format!("http://127.0.0.1:{port}");
    let mut h = T3ConnectHarness::new(
        base.clone(),
        5,
        PersistedCloudAccount {
            client_token: "clerk-client-tok".to_owned(),
            session_id: "sess-1".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_1".to_owned(),
        },
        Arc::clone(&dpop_key),
    );
    // Monotonic Instant is still 25m ahead (simulating macOS sleep pause), while wall clock expired.
    h.relay_cache = Some(CachedRelayDpopToken {
        access_token: "pre-sleep-relay-tok".to_owned(),
        expires_at: TokenDeadline {
            monotonic: Instant::now() + Duration::from_secs(1500),
            wall: std::time::SystemTime::now() - Duration::from_secs(300),
        },
        scope: format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
        relay_url: base,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
        account_id: "user_1".to_owned(),
    });

    let (_, _, _, descriptor, access_token, _) = mint_t3_connect_host_session_ex(
        &h.relay_agent,
        &h.cfg,
        &mut h.account,
        &mut h.latest_client_token,
        &h.dpop_key,
        "env-1",
        "Mac Studio",
        &mut h.relay_cache,
        false,
        None,
        &h.sink,
    )
    .expect("sleep-expired cached relay token should refresh cleanly");
    assert_eq!(descriptor.environment_id, "env-1");
    assert_eq!(access_token, "host-dpop-tok");
    assert_eq!(connect_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        h.relay_cache.as_ref().map(|c| c.access_token.as_str()),
        Some("fresh-relay-tok")
    );
    server.join().expect("server thread finished");
}

#[test]
fn stale_relay_token_invalid_bearer_refreshes_and_recovers_on_retry() {
    let dpop_key = Arc::new(DpopKeyPair::generate().expect("generate DPoP key"));
    let connect_calls = Arc::new(AtomicUsize::new(0));
    let connect_calls_srv = Arc::clone(&connect_calls);
    let (port, server) = spawn_mock_server(6, |_, _, _| {}, move |port, req, stream| {
        let base = format!("http://127.0.0.1:{port}");
        let ws_base = format!("ws://127.0.0.1:{port}");
        if req.path == "/v1/environments/env-1/connect" {
            let n = connect_calls_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                assert_eq!(req.header("authorization"), Some("DPoP rotated-relay-tok"));
                respond_json(
                    stream,
                    "401 Unauthorized",
                    &json!({
                        "_tag": "RelayAuthInvalidError",
                        "code": "auth_invalid",
                        "reason": "invalid_bearer",
                    }),
                );
            } else {
                assert_eq!(req.header("authorization"), Some("DPoP fresh-relay-tok"));
                respond_ok(
                    stream,
                    &json!({
                        "environmentId": "env-1",
                        "endpoint": {
                            "httpBaseUrl": base,
                            "wsBaseUrl": format!("{ws_base}/ws"),
                            "providerKind": "cloudflare_tunnel"
                        },
                        "credential": "boot-cred-retry"
                    }),
                );
            }
        } else if req.path.starts_with("/v1/client/sessions/sess-1/tokens/t3-relay") {
            respond_ok(stream, &json!({ "jwt": "fresh-clerk-jwt" }));
        } else if req.path == "/v1/client/dpop-token" {
            respond_ok(
                stream,
                &json!({
                    "access_token": "fresh-relay-tok",
                    "issued_token_type": ACCESS_TOKEN_TYPE,
                    "token_type": "DPoP",
                    "expires_in": 1800,
                    "scope": format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
                }),
            );
        } else if req.path == "/.well-known/t3/environment" {
            respond_ok(
                stream,
                &json!({
                    "environmentId": "env-1",
                    "label": "Mac Studio",
                    "platform": { "os": "darwin", "arch": "arm64" },
                    "serverVersion": "1.0.0",
                    "capabilities": {}
                }),
            );
        } else if req.path == "/oauth/token" {
            respond_ok(
                stream,
                &json!({
                    "access_token": "host-dpop-tok-2",
                    "token_type": "DPoP",
                    "expires_in": 3600
                }),
            );
        } else {
            panic!("unexpected request: {}", req.path);
        }
    });

    let base = format!("http://127.0.0.1:{port}");
    let mut h = T3ConnectHarness::new(
        base.clone(),
        5,
        PersistedCloudAccount {
            client_token: "clerk-client-tok".to_owned(),
            session_id: "sess-1".to_owned(),
            email: "dev@example.com".to_owned(),
            account_id: "user_1".to_owned(),
        },
        Arc::clone(&dpop_key),
    );
    h.relay_cache = Some(CachedRelayDpopToken {
        access_token: "rotated-relay-tok".to_owned(),
        expires_at: TokenDeadline::after(Duration::from_secs(1800)),
        scope: format!("{RELAY_SCOPE_STATUS} {RELAY_SCOPE_CONNECT}"),
        relay_url: base,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
        account_id: "user_1".to_owned(),
    });

    let (_, _, _, _, access_token, _) = mint_t3_connect_host_session_ex(
        &h.relay_agent,
        &h.cfg,
        &mut h.account,
        &mut h.latest_client_token,
        &h.dpop_key,
        "env-1",
        "Mac Studio",
        &mut h.relay_cache,
        false,
        None,
        &h.sink,
    )
    .expect("invalid_bearer on rotated relay token should refresh and succeed");
    assert_eq!(access_token, "host-dpop-tok-2");
    assert_eq!(connect_calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        h.relay_cache.as_ref().map(|c| c.access_token.as_str()),
        Some("fresh-relay-tok")
    );
    server.join().expect("server thread finished");
}

#[test]
fn ignores_interrupt_exits_and_extracts_real_rpc_failure_details() {
    let failure = |cause: Value| json!({ "_tag": "Failure", "cause": cause });

    // Switching threads sends RpcInterruptEnvelope; Effect RPC replies with Exit.Failure(Interrupt).
    assert_eq!(
        extract_rpc_failure_detail(&failure(json!([{ "_tag": "Interrupt", "fiberId": 42 }]))),
        None
    );
    assert_eq!(
        extract_rpc_failure_detail(&failure(json!({ "reasons": [{ "_tag": "Interrupt" }] }))),
        None
    );

    // GitCommandError carries `detail` rather than `message`.
    let git_fail = failure(json!([{
        "_tag": "Fail",
        "error": { "_tag": "GitCommandError", "detail": "not a git repository" }
    }]));
    assert_eq!(extract_rpc_failure_detail(&git_fail).as_deref(), Some("not a git repository"));

    let defect_fail = failure(json!([{
        "_tag": "Die",
        "defect": { "message": "unexpected schema defect" }
    }]));
    assert_eq!(
        extract_rpc_failure_detail(&defect_fail).as_deref(),
        Some("unexpected schema defect")
    );
}

#[test]
fn ws_frame_parts_ack_window_and_live_server_config_deltas_stream() {
    let ws_query_seen: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let ws_query_srv = Arc::clone(&ws_query_seen);
    let config_ack_count = Arc::new(AtomicUsize::new(0));
    let config_ack_srv = Arc::clone(&config_ack_count);

    let (base_url, server_thread) = spawn_bootstrap_server(
        mock_environment_json(
            "env-perf-ws",
            "Perf Server",
            "0.1.20",
            Some(json!({ "wsAckWindow": 4 })),
        ),
        "ws-ticket-perf",
        5,
        move |path, mut ws| {
            *ws_query_srv.lock().unwrap() = path;
            let mut cfg_req_id: Option<String> = None;

            for _ in 0..24 {
                let Some(env) = ws.next_json() else { break };
                match env.get("_tag").and_then(Value::as_str) {
                    Some("Request") => {
                        let id = env["id"].as_str().unwrap().to_owned();
                        match env["tag"].as_str().unwrap() {
                            "subscribeServerConfig" => {
                                cfg_req_id = Some(id.clone());
                                for flag in [
                                    "modelCapabilityProfiles",
                                    "providerStatusDeltas",
                                    "checkStampDeltas",
                                    "hostPressure",
                                ] {
                                    assert_eq!(
                                        env.pointer(&format!("/payload/{flag}")),
                                        Some(&json!(true)),
                                        "missing {flag}"
                                    );
                                }

                                // 1. Send initial compact snapshot split across 2 `\u{001e}` frame parts.
                                let chunk1 = rpc_chunk(
                                    &id,
                                    json!([{
                                        "version": 1,
                                        "type": "compactSnapshot",
                                        "config": {
                                            "cwd": "/tmp/perf-ws",
                                            "modelCapabilityProfiles": {
                                                "p1": { "reasoningEffortLevels": [{ "value": "high", "label": "High" }] }
                                            },
                                            "providers": [{
                                                "instanceId": "codex",
                                                "driver": "codex",
                                                "displayName": "Codex",
                                                "status": "ready",
                                                "enabled": true,
                                                "installed": true,
                                                "models": [{
                                                    "slug": "gpt-5.4",
                                                    "name": "GPT-5.4",
                                                    "capabilitiesProfile": "p1"
                                                }],
                                                "slashCommands": [],
                                                "skills": []
                                            }]
                                        }
                                    }]),
                                )
                                .to_string();
                                let split = chunk1.len() / 2;
                                ws.send_text(format!("\u{001e}{}", &chunk1[..split]));
                                ws.send_text(chunk1[split..].to_owned());

                                // 2. checkStampsUpdated (must NOT emit redundant ServerConfigLoaded)
                                ws.chunk(
                                    &id,
                                    json!([{
                                        "version": 1,
                                        "type": "checkStampsUpdated",
                                        "payload": {
                                            "providers": [{
                                                "instanceId": "codex",
                                                "checkedAt": "2026-12-20T12:00:00Z"
                                            }]
                                        }
                                    }]),
                                );

                                // 3. providerStatusDeltas (omits models/slashCommands/skills -> rebuilt from baseline!)
                                ws.chunk(
                                    &id,
                                    json!([{
                                        "version": 1,
                                        "type": "providerStatusDeltas",
                                        "payload": {
                                            "providers": [{
                                                "instanceId": "codex",
                                                "driver": "codex",
                                                "displayName": "Codex",
                                                "status": "warning",
                                                "enabled": true,
                                                "installed": true,
                                                "message": "Rate limited"
                                            }]
                                        }
                                    }]),
                                );

                                // 4. hostPressureUpdated (4th chunk triggers the 1 batched Ack for ackWindow=4)
                                ws.chunk(
                                    &id,
                                    json!([{
                                        "version": 1,
                                        "type": "hostPressureUpdated",
                                        "payload": {
                                            "memory": "elevated",
                                            "cpu": "none",
                                            "io": "none",
                                            "disk": "none",
                                            "heaviestAgents": []
                                        }
                                    }]),
                                );
                            }
                            "server.probe" => {
                                ws.exit_ok(&id, json!({ "serverTime": "2026-12-20T12:00:00Z" }));
                            }
                            "orchestration.subscribeShell" => ws.chunk(
                                &id,
                                json!([{
                                    "kind": "snapshot",
                                    "snapshot": {
                                        "schemaVersion": 1,
                                        "snapshotSequence": 5,
                                        "projects": [],
                                        "threads": []
                                    }
                                }]),
                            ),
                            _ => ws.exit_ok(&id, json!({})),
                        }
                    }
                    Some("Ack")
                        if cfg_req_id.as_deref() == env.get("requestId").and_then(Value::as_str) =>
                    {
                        config_ack_srv.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        },
    );

    let bridge = connect_bridge(bearer_connect_config(base_url, "tok-perf"));

    let mut config_events = Vec::new();
    let mut got_pressure = false;
    let mut got_clock_offset = false;
    let mut sent_probe = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(20), |events| {
        for ev in events {
            match ev {
                ClientEvent::Connected { .. } => {
                    if !sent_probe {
                        sent_probe = true;
                        bridge.send(ClientCommand::WakeProbe);
                    }
                }
                ClientEvent::ServerConfigLoaded(cfg) => config_events.push(*cfg),
                ClientEvent::HostPressureUpdated(hp) => {
                    assert_eq!(hp.memory, "elevated");
                    got_pressure = true;
                }
                ClientEvent::ServerClockOffsetUpdated(_) => got_clock_offset = true,
                _ => {}
            }
        }
        config_events.len() >= 2 && got_pressure && got_clock_offset
    });

    // Give Ack frame a moment to arrive at mock server.
    thread::sleep(Duration::from_millis(60));
    bridge.send(ClientCommand::Disconnect);

    let ws_path = ws_query_seen.lock().unwrap().clone();
    assert!(
        ws_path.contains("frameParts=1") && ws_path.contains("ackWindow=4"),
        "WS path must negotiate frameParts=1&ackWindow=4, got: {ws_path}"
    );
    assert_eq!(
        config_events.len(),
        2,
        "expected exactly 2 ServerConfigLoaded events (snapshot + providerStatusDeltas; zero from checkStampsUpdated)"
    );
    assert_eq!(config_events[0].providers[0].status.as_deref(), Some("ready"));
    assert_eq!(config_events[1].providers[0].status.as_deref(), Some("warning"));
    assert!(got_pressure, "expected HostPressureUpdated event");
    assert!(got_clock_offset, "expected ServerClockOffsetUpdated from WakeProbe");
    assert_eq!(
        config_ack_count.load(Ordering::SeqCst),
        1,
        "expected exactly 1 batched Ack for 4 chunks under ackWindow=4"
    );
    drop(server_thread);
}

#[test]
fn refresh_provider_workspace_snapshot_fetches_on_demand_skills_and_handles_failure() {
    let (base_url, server_thread) = spawn_bootstrap_server(
        mock_environment_json(
            "env-ws-snap",
            "WS Snap Mock",
            "0.19.0",
            Some(json!({ "providerWorkspaceSnapshotsOnDemand": true })),
        ),
        "ws-ticket-snap",
        1,
        |_path, mut ws| {
            for _ in 0..16 {
                let Some(env) = ws.next_json() else { break };
                if env.get("_tag").and_then(Value::as_str) != Some("Request")
                    || env["tag"].as_str() != Some("server.refreshProviders")
                {
                    continue;
                }
                let id = env["id"].as_str().unwrap().to_owned();
                assert_eq!(
                    env.pointer("/payload/workspaceSnapshotsOnDemand"),
                    Some(&json!(true))
                );
                let cwd = env.pointer("/payload/cwd").and_then(Value::as_str).unwrap();
                if cwd == "/work/r3" {
                    assert_eq!(
                        env.pointer("/payload/instanceId"),
                        Some(&json!("antigravity-default"))
                    );
                    assert_eq!(env.pointer("/payload/fresh"), Some(&json!(true)));
                    ws.exit_ok(
                        &id,
                        json!({
                            "providers": [{
                                "instanceId": "antigravity-default",
                                "driver": "antigravity",
                                "displayName": "Antigravity",
                                "status": "ready",
                                "enabled": true,
                                "installed": true,
                                "models": [],
                                "slashCommands": [],
                                "skills": [],
                                "workspaceSnapshots": [{
                                    "cwd": "/work/r3",
                                    "checkedAt": "2026-12-22T17:30:00.000Z",
                                    "slashCommands": [{ "name": "plan", "description": "Plan mode" }],
                                    "skills": [{
                                        "name": "release-notes",
                                        "displayName": "Release Notes",
                                        "description": "Draft release notes from commits",
                                        "path": "/Users/demo/.agents/skills/release-notes/SKILL.md",
                                        "scope": "user",
                                        "enabled": true,
                                        "userInvocable": true
                                    }]
                                }]
                            }]
                        }),
                    );
                } else {
                    ws.exit(
                        &id,
                        json!({
                            "_tag": "Failure",
                            "cause": {
                                "_tag": "Fail",
                                "error": { "message": "scan failed" }
                            }
                        }),
                    );
                }
            }
        },
    );

    let bridge = connect_bridge(bearer_connect_config(base_url, "tok-ws-snap"));

    let mut sent_requests = false;
    let mut got_ok = None;
    let mut got_fail = false;
    let mut saw_error_banner = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(20), |events| {
        for ev in events {
            match ev {
                ClientEvent::Connected { descriptor, .. } => {
                    assert_eq!(
                        descriptor.capabilities.provider_workspace_snapshots_on_demand,
                        Some(true)
                    );
                    if !sent_requests {
                        sent_requests = true;
                        bridge.send(ClientCommand::RefreshProviderWorkspaceSnapshot {
                            instance_id: "antigravity-default".to_owned(),
                            cwd: "/work/r3".to_owned(),
                            fresh: true,
                            token: 11,
                        });
                        bridge.send(ClientCommand::RefreshProviderWorkspaceSnapshot {
                            instance_id: "antigravity-default".to_owned(),
                            cwd: "/work/broken".to_owned(),
                            fresh: false,
                            token: 12,
                        });
                    }
                }
                ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                    environment_id,
                    instance_id,
                    cwd,
                    fresh,
                    token,
                    snapshot,
                    failed,
                } => {
                    assert_eq!(environment_id, "env-ws-snap");
                    assert_eq!(instance_id, "antigravity-default");
                    if token == 11 {
                        assert_eq!(cwd, "/work/r3");
                        assert!(fresh);
                        assert!(!failed);
                        got_ok = snapshot.map(|s| *s);
                    } else if token == 12 {
                        assert_eq!(cwd, "/work/broken");
                        assert!(!fresh);
                        assert!(failed);
                        assert!(snapshot.is_none());
                        got_fail = true;
                    }
                }
                ClientEvent::Error(_) => saw_error_banner = true,
                _ => {}
            }
        }
        got_ok.is_some() && got_fail
    });

    bridge.send(ClientCommand::Disconnect);
    let snap = got_ok.expect("expected parsed workspace snapshot");
    assert_eq!(snap.cwd, "/work/r3");
    assert_eq!(snap.skills.len(), 1);
    assert_eq!(snap.skills[0].name, "release-notes");
    assert_eq!(snap.slash_commands.len(), 1);
    assert_eq!(snap.slash_commands[0].name, "plan");
    assert!(got_fail, "expected failed workspace snapshot event");
    assert!(
        !saw_error_banner,
        "workspace snapshot scan failure must be silent (no Error banner)"
    );
    drop(server_thread);
}

struct PrependReadStream {
    prefix: std::io::Cursor<Vec<u8>>,
    inner: TcpStream,
}

impl Read for PrependReadStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.prefix.read(buf)?;
        if n > 0 {
            return Ok(n);
        }
        self.inner.read(buf)
    }
}

impl Write for PrependReadStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[test]
fn normalize_base_url_defaults_remote_hosts_to_https_and_keeps_loopback_http() {
    assert_eq!(
        normalize_base_url("192.168.1.5:3773").unwrap(),
        "https://192.168.1.5:3773"
    );
    assert_eq!(
        normalize_base_url("studio.tailnet.ts.net:3773").unwrap(),
        "https://studio.tailnet.ts.net:3773"
    );
    assert_eq!(
        normalize_base_url("127.example.com:3773").unwrap(),
        "https://127.example.com:3773"
    );
    assert_eq!(
        normalize_base_url("127.0.0.1:3773").unwrap(),
        "http://127.0.0.1:3773"
    );
    assert_eq!(
        normalize_base_url("localhost:3773").unwrap(),
        "http://localhost:3773"
    );
    assert_eq!(
        normalize_base_url("[::1]:3773").unwrap(),
        "http://[::1]:3773"
    );
    // Explicit http:// remains parseable so the UI warning and HTTPS downgrade guard apply.
    assert_eq!(
        normalize_base_url("http://192.168.1.5:3773/").unwrap(),
        "http://192.168.1.5:3773"
    );
}

#[test]
fn t3_connect_rejects_plain_direct_routes_before_probing_or_minting() {
    use super::http::{
        RouteAttemptOutcome, RouteUpgradeOutcome, mint_t3_connect_host_session_ex,
        t3_connect_direct_url, try_t3_connect_route, try_t3_connect_upgrade,
    };

    let mut h = T3ConnectHarness::new(
        "http://127.0.0.1:1".to_owned(),
        1,
        PersistedCloudAccount::default(),
        Arc::new(DpopKeyPair::generate().unwrap()),
    );
    assert_eq!(
        t3_connect_direct_url("https://STUDIO.ts.net/").unwrap(),
        "https://studio.ts.net"
    );
    for url in [
        "http://192.168.1.50:3773",
        "http://studio.tailnet.ts.net",
        "http://127.0.0.1:3773",
        "studio.tailnet.ts.net",
    ] {
        assert!(t3_connect_direct_url(url).is_err());
        let upgrade = try_t3_connect_upgrade(
            &h.relay_agent,
            h.cfg.clone(),
            h.account.clone(),
            &mut h.latest_client_token,
            h.dpop_key.clone(),
            "env".to_owned(),
            "Studio".to_owned(),
            None,
            Some(url.to_owned()),
            &mut h.relay_cache,
            &h.sink,
        );
        assert!(matches!(upgrade, RouteUpgradeOutcome::Refused), "{url}");
        let attempt = try_t3_connect_route(
            &h.relay_agent,
            h.cfg.clone(),
            h.account.clone(),
            &mut h.latest_client_token,
            h.dpop_key.clone(),
            "env".to_owned(),
            "Studio".to_owned(),
            None,
            Some(url.to_owned()),
            &mut h.relay_cache,
            &h.sink,
        );
        assert!(matches!(attempt, RouteAttemptOutcome::Refused(e) if e.contains("HTTPS")));
        let mint = mint_t3_connect_host_session_ex(
            &h.relay_agent,
            &h.cfg,
            &mut h.account,
            &mut h.latest_client_token,
            &h.dpop_key,
            "env",
            "Studio",
            &mut h.relay_cache,
            false,
            Some((&h.relay_agent, url)),
            &h.sink,
        );
        assert!(matches!(mint, Err(DpopExchangeError::Revoked(e)) if e.contains("HTTPS")));
    }
}

#[test]
fn bounded_json_counts_decoded_bytes_and_accepts_an_exact_fit() {
    use crate::t3_connect::read_json_bounded;

    let response = |body| ureq::Response::new(200, "OK", body).unwrap();
    assert_eq!(read_json_bounded::<Value>(response("true"), 4).unwrap(), true);
    let err = read_json_bounded::<Value>(response("true "), 4).unwrap_err();
    assert!(err.contains("exceeded 4 bytes"), "{err}");

    // gzip of a JSON string containing 1024 Xs. The 30-byte wire body is below the limit.
    let (port, server) = spawn_mock_server(
        1,
        |_, _, _| unreachable!(),
        |_, _, stream| {
            let gzip = [
                31, 139, 8, 0, 0, 0, 0, 0, 0, 255, 83, 138, 24, 5, 163,
                96, 20, 140, 88, 160, 4, 0, 246, 227, 9, 212, 2, 4, 0, 0,
            ];
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", gzip.len()).unwrap();
            stream.write_all(&gzip).unwrap();
        },
    );
    let resp = super::http::build_http_agent(1, 2)
        .get(&format!("http://127.0.0.1:{port}"))
        .call()
        .unwrap();
    let err = read_json_bounded::<String>(resp, 64).unwrap_err();
    assert!(err.contains("exceeded 64 bytes"), "{err}");
    server.join().unwrap();
}

#[test]
fn auth_session_oversize_is_a_non_retryable_payload_error() {
    let (port, server) = spawn_mock_server(
        1,
        |_, _, _| unreachable!(),
        |_, _, stream| respond_ok(stream, &json!({ "padding": "x".repeat(1024 * 1024) })),
    );
    let err = super::http::fetch_auth_session(
        &super::http::build_http_agent(1, 2),
        &format!("http://127.0.0.1:{port}"),
        &SessionAuth::None,
    ).unwrap_err();
    assert!(err.contains("exceeded 1048576 bytes"), "{err}");
    server.join().unwrap();
}

#[test]
fn normalize_ws_base_url_enforces_wss_and_matching_origin() {
    assert_eq!(
        normalize_ws_base_url("wss://host.t3.codes/sub/", "https://host.t3.codes", false).unwrap(),
        "wss://host.t3.codes/sub"
    );
    assert!(
        normalize_ws_base_url("ws://host.t3.codes", "https://host.t3.codes", false).is_err(),
        "remote ws:// downgrade must be rejected"
    );
    assert!(
        normalize_ws_base_url("wss://evil.example", "https://host.t3.codes", false).is_err(),
        "mismatched WS host must be rejected"
    );
    assert!(
        normalize_ws_base_url("wss://host.t3.codes:8443", "https://host.t3.codes", false).is_err(),
        "mismatched WS port must be rejected"
    );
    assert!(
        normalize_ws_base_url("wss://user@host.t3.codes", "https://host.t3.codes", false).is_err(),
        "userinfo in WS URL must be rejected"
    );
    assert!(
        normalize_ws_base_url("wss://host.t3.codes?x=1", "https://host.t3.codes", false).is_err(),
        "query string in WS base URL must be rejected"
    );
    assert_eq!(
        normalize_ws_base_url("ws://127.0.0.1:3773", "http://127.0.0.1:3773", true).unwrap(),
        "ws://127.0.0.1:3773"
    );
}

#[test]
fn parse_pairing_url_bounds_nested_pairing_depth() {
    let inner = "https://host.example/pair#token=ABCD1234";
    assert_eq!(
        parse_pairing_url(inner),
        Some(("https://host.example".to_owned(), "ABCD1234".to_owned()))
    );
    let mut nested = inner.to_owned();
    for _ in 0..6 {
        let mut u = Url::parse("t3code://pair").unwrap();
        u.query_pairs_mut().append_pair("pairingUrl", &nested);
        nested = u.to_string();
    }
    assert!(
        parse_pairing_url(&nested).is_none(),
        "deeply nested pairingUrl chains must be rejected cleanly"
    );
}

#[test]
fn cached_t3_connect_warm_restart_verifies_descriptor_before_sending_dpop() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock host");
    let port = listener.local_addr().unwrap().port();
    let saw_auth = Arc::new(AtomicBool::new(false));
    let saw_auth_srv = Arc::clone(&saw_auth);
    let srv = thread::spawn(move || {
        listener.set_nonblocking(false).unwrap();
        if let Ok((mut stream, _)) = listener.accept()
            && let Some(req) = MockHttpRequest::read(&mut stream)
        {
            if req.headers.contains_key("authorization") || req.headers.contains_key("dpop") {
                saw_auth_srv.store(true, Ordering::SeqCst);
            }
            respond_ok(
                &mut stream,
                &mock_environment_json("env-impostor", "Impostor", "0.19.0", None),
            );
        }
    });

    let dpop_key = Arc::new(DpopKeyPair::generate().unwrap());
    let base_url = format!("http://127.0.0.1:{port}");
    let ws_url = format!("ws://127.0.0.1:{port}");
    let cached = PersistedConnectHostSession {
        environment_id: "env-real".to_owned(),
        account_id: "user_1".to_owned(),
        label: "Real".to_owned(),
        http_base_url: base_url.clone(),
        ws_base_url: ws_url,
        access_token: "secret-dpop-access-token".to_owned(),
        expires_at_epoch_ms: now_epoch_ms() + 600_000,
        dpop_thumbprint: dpop_key.thumbprint().to_owned(),
    };
    let account = PersistedCloudAccount {
        client_token: "clerk-tok".to_owned(),
        session_id: "sess_1".to_owned(),
        email: "dev@example.com".to_owned(),
        account_id: "user_1".to_owned(),
    };
    // Point relay at an unreachable closed port so if fast-path rejects descriptor mismatch
    // (as required), the relay fallback fails quickly rather than hitting any real host.
    let dead_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_port = dead_listener.local_addr().unwrap().port();
    drop(dead_listener);
    let cfg = T3ConnectConfig {
        relay_url: format!("http://127.0.0.1:{dead_port}"),
        clerk_frontend_api: format!("http://127.0.0.1:{dead_port}"),
        clerk_jwt_template: "t3-relay".to_owned(),
    };
    let (tx, _rx) = mpsc::channel();
    let sink = EventSink::new(tx, Arc::new(Mutex::new(None)));
    let relay_agent = make_relay_http_agent(5);
    let mut latest_token = None;
    let mut relay_cache = None;

    let outcome = connect_t3_connect_session(
        &relay_agent,
        cfg,
        account,
        &mut latest_token,
        dpop_key,
        "env-real".to_owned(),
        "Real".to_owned(),
        Some(cached),
        &mut relay_cache,
        true,
        &sink,
    );
    let _ = srv.join();
    assert!(
        !matches!(outcome, ConnectOutcome::Connected(_)),
        "mismatched cached descriptor must not connect"
    );
    assert!(
        !saw_auth.load(Ordering::SeqCst),
        "must verify /.well-known/t3/environment BEFORE sending Authorization/DPoP credentials"
    );
}

#[test]
fn size_of_hot_protocol_and_client_types() {
    use std::mem::size_of;
    assert!(
        size_of::<crate::protocol::TimelineItem>() <= 160,
        "TimelineItem grew to {} B",
        size_of::<crate::protocol::TimelineItem>()
    );
    assert!(
        size_of::<crate::protocol::ThreadShell>() <= 736,
        "ThreadShell grew to {} B",
        size_of::<crate::protocol::ThreadShell>()
    );
    assert!(
        size_of::<crate::protocol::ProjectShell>() <= 200,
        "ProjectShell grew to {} B",
        size_of::<crate::protocol::ProjectShell>()
    );
    assert!(
        size_of::<crate::protocol::ProjectEntry>() <= 32,
        "ProjectEntry grew to {} B",
        size_of::<crate::protocol::ProjectEntry>()
    );
    assert!(
        size_of::<crate::protocol::ThreadPullRequestLink>() <= 136,
        "ThreadPullRequestLink grew to {} B",
        size_of::<crate::protocol::ThreadPullRequestLink>()
    );
    assert!(
        size_of::<crate::protocol::PullRequestEntry>() <= 528,
        "PullRequestEntry grew to {} B",
        size_of::<crate::protocol::PullRequestEntry>()
    );
    assert!(
        size_of::<crate::protocol::UserMessageSegment>() <= 32,
        "UserMessageSegment grew to {} B",
        size_of::<crate::protocol::UserMessageSegment>()
    );
    assert!(
        size_of::<crate::protocol::PageControl>() <= 24,
        "PageControl grew to {} B",
        size_of::<crate::protocol::PageControl>()
    );
    assert!(
        size_of::<crate::protocol::PageInput>() <= 96,
        "PageInput grew to {} B",
        size_of::<crate::protocol::PageInput>()
    );
    assert!(
        size_of::<PendingRpc>() <= 144,
        "PendingRpc grew to {} B",
        size_of::<PendingRpc>()
    );
    assert!(
        size_of::<ClientCommand>() <= 200,
        "ClientCommand grew to {} B",
        size_of::<ClientCommand>()
    );
    assert!(
        size_of::<ClientEvent>() <= 200,
        "ClientEvent grew to {} B",
        size_of::<ClientEvent>()
    );
    assert!(
        size_of::<FileSave>() <= 96,
        "FileSave grew to {} B",
        size_of::<FileSave>()
    );
}

#[test]
fn evicted_thread_and_side_thread_reload_fetch_full_snapshot_without_stale_after_sequence() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let turn2_added = Arc::new(AtomicBool::new(false));
    let turn2_ws = Arc::clone(&turn2_added);
    let turn2_http = Arc::clone(&turn2_added);
    let bounded_hits_a = Arc::new(AtomicUsize::new(0));
    let bounded_hits_a_http = Arc::clone(&bounded_hits_a);
    let bounded_hits_b = Arc::new(AtomicUsize::new(0));
    let bounded_hits_b_http = Arc::clone(&bounded_hits_b);
    let stale_after_seq_seen = Arc::new(Mutex::new(Vec::<(String, Option<u64>)>::new()));
    let stale_after_seq_ws = Arc::clone(&stale_after_seq_seen);

    let (port, _handle) = spawn_mock_server(
        32,
        move |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(env) = ws.next_json() {
                if env["_tag"].as_str() != Some("Request") {
                    continue;
                }
                let id = env["id"].as_str().unwrap_or("").to_owned();
                let tag = env["tag"].as_str().unwrap_or("");
                match tag {
                    "orchestration.subscribeShell" => {
                        ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                    }
                    "orchestration.subscribeThread" => {
                        let tid = env["payload"]["threadId"].as_str().unwrap_or("").to_owned();
                        let after = env["payload"]["afterSequence"].as_u64();
                        stale_after_seq_ws.lock().unwrap().push((tid.clone(), after));
                        match tid.as_str() {
                            "thr-a" => {
                                if after == Some(10) && turn2_ws.load(Ordering::SeqCst) {
                                    // Mirror t3code `decideThreadResume` replay mode: only the new
                                    // turn's events arrive with NO snapshot and NO historyCursor.
                                    ws.chunk(
                                        &id,
                                        json!([{
                                            "kind": "event",
                                            "sequence": 11,
                                            "event": {
                                                "type": "turn-item.updated",
                                                "payload": {
                                                    "id": "u-a-2",
                                                    "type": "user_message",
                                                    "status": "completed",
                                                    "messageId": "m-a-2",
                                                    "text": "Follow-up question",
                                                    "updatedAt": "2026-12-26T05:39:39Z"
                                                }
                                            }
                                        }]),
                                    );
                                } else if after.is_none() {
                                    ws.chunk(
                                        &id,
                                        json!([{
                                            "kind": "snapshot",
                                            "snapshotSequence": 11,
                                            "historyCursor": "cur-a-prev",
                                            "hasMoreHistory": true,
                                            "projection": {
                                                "messages": [],
                                                "visibleTurnItems": [
                                                    {
                                                        "sourceItemId": "u-a-1",
                                                        "item": {
                                                            "id": "u-a-1",
                                                            "type": "user_message",
                                                            "status": "completed",
                                                            "messageId": "m-a-1",
                                                            "text": "Earlier turn in A",
                                                            "updatedAt": "2026-12-25T08:00:00Z"
                                                        }
                                                    },
                                                    {
                                                        "sourceItemId": "u-a-2",
                                                        "item": {
                                                            "id": "u-a-2",
                                                            "type": "user_message",
                                                            "status": "completed",
                                                            "messageId": "m-a-2",
                                                            "text": "Follow-up question",
                                                            "updatedAt": "2026-12-26T05:39:39Z"
                                                        }
                                                    }
                                                ]
                                            }
                                        }]),
                                    );
                                } else {
                                    ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                                }
                            }
                            "thr-b" => {
                                // When `afterSequence == Some(20)` matches high-water, 0 events and
                                // NO snapshot are emitted (reproducing infinite "Loading conversation...").
                                if after.is_none() {
                                    ws.chunk(
                                        &id,
                                        json!([{
                                            "kind": "snapshot",
                                            "snapshotSequence": 20,
                                            "historyCursor": null,
                                            "hasMoreHistory": false,
                                            "projection": {
                                                "messages": [],
                                                "visibleTurnItems": [{
                                                    "sourceItemId": "u-b-1",
                                                    "item": {
                                                        "id": "u-b-1",
                                                        "type": "user_message",
                                                        "status": "completed",
                                                        "messageId": "m-b-1",
                                                        "text": "Thread B prompt",
                                                        "updatedAt": "2026-12-25T06:45:00Z"
                                                    }
                                                }]
                                            }
                                        }]),
                                    );
                                } else {
                                    ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                                }
                            }
                            "thr-side" => {
                                if after.is_none() {
                                    ws.chunk(
                                        &id,
                                        json!([{
                                            "kind": "snapshot",
                                            "snapshotSequence": 30,
                                            "historyCursor": null,
                                            "hasMoreHistory": false,
                                            "projection": {
                                                "messages": [],
                                                "visibleTurnItems": [{
                                                    "sourceItemId": "u-s-1",
                                                    "item": {
                                                        "id": "u-s-1",
                                                        "type": "user_message",
                                                        "status": "completed",
                                                        "messageId": "m-s-1",
                                                        "text": "Side chat prompt",
                                                        "updatedAt": "2026-12-25T07:00:00Z"
                                                    }
                                                }]
                                            }
                                        }]),
                                    );
                                } else {
                                    ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                                }
                            }
                            _ => ws.chunk(&id, json!([{ "kind": "synchronized" }])),
                        }
                    }
                    _ => ws.exit_ok(&id, json!({})),
                }
            }
        },
        move |_, req, stream| match req.path.as_str() {
            "/.well-known/t3/environment" => respond_ok(
                stream,
                &mock_environment_json("env-evict", "Mock Evict", "0.1.16", None),
            ),
            "/oauth/token" => respond_ok(
                stream,
                &mock_oauth_token_json(
                    "tok-evict",
                    "Bearer",
                    3600,
                    "orchestration:read orchestration:operate",
                ),
            ),
            "/api/auth/session" => respond_ok(
                stream,
                &json!({
                    "authenticated": true,
                    "sessionId": "sess-evict",
                    "sessionMethod": "bearer-token",
                    "scopes": ["orchestration:read", "orchestration:operate"],
                    "permissions": ["orchestration:read", "orchestration:operate"],
                    "expiresAt": "2026-12-29T00:00:00Z"
                }),
            ),
            "/api/auth/websocket-ticket/rpc" => respond_ok(
                stream,
                &json!({ "ticket": "ws-ticket-evict", "expiresAt": "2026-12-29T00:00:00Z" }),
            ),
            path if path.starts_with("/api/orchestration/shell") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 30,
                    "projects": [mock_project_json("p-1", "r3", "/tmp/r3", "2026-12-25T00:00:00Z")],
                    "threads": [
                        mock_thread_json("thr-a", "p-1", "Thread A", "2026-12-24T00:00:00Z", "2026-12-25T08:00:00Z", json!({})),
                        mock_thread_json("thr-b", "p-1", "Thread B", "2026-12-24T00:00:00Z", "2026-12-25T06:45:00Z", json!({})),
                        mock_thread_json("thr-side", "p-1", "Side chat", "2026-12-24T00:00:00Z", "2026-12-25T07:00:00Z", json!({
                            "lineage": {
                                "parentThreadId": "thr-a",
                                "relationshipToParent": "side_chat",
                                "rootThreadId": "thr-a"
                            }
                        }))
                    ],
                    "archivedThreads": []
                }),
            ),
            path if path.starts_with("/api/orchestration/threads/thr-a/bounded") => {
                bounded_hits_a_http.fetch_add(1, Ordering::SeqCst);
                let has_turn2 = turn2_http.load(Ordering::SeqCst);
                let mut items = vec![json!({
                    "sourceItemId": "u-a-1",
                    "item": {
                        "id": "u-a-1",
                        "type": "user_message",
                        "status": "completed",
                        "messageId": "m-a-1",
                        "text": "Earlier turn in A",
                        "updatedAt": "2026-12-25T08:00:00Z"
                    }
                })];
                if has_turn2 {
                    items.push(json!({
                        "sourceItemId": "u-a-2",
                        "item": {
                            "id": "u-a-2",
                            "type": "user_message",
                            "status": "completed",
                            "messageId": "m-a-2",
                            "text": "Follow-up question",
                            "updatedAt": "2026-12-26T05:39:39Z"
                        }
                    }));
                }
                respond_ok(
                    stream,
                    &json!({
                        "snapshotSequence": if has_turn2 { 11 } else { 10 },
                        "historyCursor": "cur-a-prev",
                        "hasMoreHistory": true,
                        "projection": {
                            "messages": [],
                            "visibleTurnItems": items
                        }
                    }),
                );
            }
            path if path.starts_with("/api/orchestration/threads/thr-b/bounded") => {
                bounded_hits_b_http.fetch_add(1, Ordering::SeqCst);
                respond_ok(
                    stream,
                    &json!({
                        "snapshotSequence": 20,
                        "historyCursor": null,
                        "hasMoreHistory": false,
                        "projection": {
                            "messages": [],
                            "visibleTurnItems": [{
                                "sourceItemId": "u-b-1",
                                "item": {
                                    "id": "u-b-1",
                                    "type": "user_message",
                                    "status": "completed",
                                    "messageId": "m-b-1",
                                    "text": "Thread B prompt",
                                    "updatedAt": "2026-12-25T06:45:00Z"
                                }
                            }]
                        }
                    }),
                );
            }
            path => respond_json(stream, "404 Not Found", &json!({ "error": path })),
        },
    );

    let bridge = connect_bridge(ConnectConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        credential: "PAIR-EVICT".to_owned(),
        auth_mode: AuthMode::PairingCode,
        expected_environment_id: Some("env-evict".to_owned()),
        require_https: false,
    });

    let mut app = crate::app::AppState::new(false);
    // 1. Wait for initial connect + thr-a initial load (records worker sequence 10 for thr-a).
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.connection.is_live()
            && app.timelines.get("thr-a").is_some_and(|tl| !tl.is_empty())
            && app.thread_sequences.get("thr-a") == Some(&10);
        ok
    });
    assert!(ok, "initial thread thr-a should hydrate");

    // 2. Open thr-b so worker records sequence 20 for thr-b too.
    app.selected_thread = Some("thr-b".to_owned());
    app.loading_threads.insert("thr-b".to_owned());
    bridge.send(ClientCommand::SelectThread("thr-b".to_owned()));
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.timelines.get("thr-b").is_some_and(|tl| !tl.is_empty())
            && !app.loading_threads.contains("thr-b");
        ok
    });
    assert!(ok, "thr-b should hydrate on cold open");

    // 3. Open side thread thr-side so worker records sequence 30 for thr-side.
    app.loading_threads.insert("thr-side".to_owned());
    bridge.send(ClientCommand::SubscribeSideThread {
        thread_id: "thr-side".to_owned(),
        after_sequence: None,
    });
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.timelines.get("thr-side").is_some_and(|tl| !tl.is_empty())
            && !app.loading_threads.contains("thr-side");
        ok
    });
    assert!(ok, "thr-side should hydrate initially");
    bridge.send(ClientCommand::UnsubscribeSideThread("thr-side".to_owned()));

    // 4. Simulate AppState evicting thr-a (memory warning / LRU prune) while worker still holds
    //    `s.thread_sequences["thr-a"] = 10`, and add a new turn (seq 11) on the server.
    let mut tx = rune::Tx::default();
    let _ = app.handle_memory_warning(&mut tx);
    assert!(!app.timelines.contains_key("thr-a"));
    assert!(!app.timelines.contains_key("thr-side"));
    assert!(!app.thread_history.contains_key("thr-a"));
    turn2_added.store(true, Ordering::SeqCst);

    // Re-selecting evicted thr-a sends `SelectThread("thr-a")` (no cursor) and MUST fetch a full
    // bounded snapshot (both earlier turn + follow-up + historyCursor), NOT replay only turn 2.
    let hits_before_a = bounded_hits_a.load(Ordering::SeqCst);
    app.selected_thread = Some("thr-a".to_owned());
    app.loading_threads.insert("thr-a".to_owned());
    bridge.send(ClientCommand::SelectThread("thr-a".to_owned()));
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.timelines.get("thr-a").is_some_and(|tl| tl.len() == 2)
            && !app.loading_threads.contains("thr-a")
            && app.thread_history.get("thr-a").is_some_and(|h| {
                h.has_more && h.cursor.as_deref() == Some("cur-a-prev")
            });
        ok
    });
    assert!(
        ok,
        "re-selecting evicted thr-a must restore earlier messages and historyCursor; got timeline={:?}, history={:?}, loading={:?}",
        app.timelines.get("thr-a"),
        app.thread_history.get("thr-a"),
        app.loading_threads,
    );
    assert!(
        bounded_hits_a.load(Ordering::SeqCst) > hits_before_a,
        "evicted thr-a must fetch fresh /bounded snapshot"
    );

    // 5. Evict thr-b (which has 0 new events since seq 20) and re-select it. Must NOT stay stuck
    //    on "Loading conversation..." from a 0-event incremental replay.
    let _ = app.handle_memory_warning(&mut tx);
    assert!(!app.timelines.contains_key("thr-b"));
    let hits_before_b = bounded_hits_b.load(Ordering::SeqCst);
    app.selected_thread = Some("thr-b".to_owned());
    app.loading_threads.insert("thr-b".to_owned());
    bridge.send(ClientCommand::SelectThread("thr-b".to_owned()));
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.timelines.get("thr-b").is_some_and(|tl| tl.len() == 1)
            && !app.loading_threads.contains("thr-b");
        ok
    });
    assert!(
        ok,
        "re-selecting evicted thr-b with 0 new events must load instead of spinning forever"
    );
    assert!(bounded_hits_b.load(Ordering::SeqCst) > hits_before_b);

    // 6. Re-subscribing evicted side thread thr-side with `after_sequence: None` must request a
    //    full snapshot (not reuse stale worker sequence 30).
    app.loading_threads.insert("thr-side".to_owned());
    bridge.send(ClientCommand::SubscribeSideThread {
        thread_id: "thr-side".to_owned(),
        after_sequence: None,
    });
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.timelines.get("thr-side").is_some_and(|tl| tl.len() == 1)
            && !app.loading_threads.contains("thr-side");
        ok
    });
    assert!(ok, "reopening evicted side thread must hydrate cleanly");

    // 7. Hover-prefetching an evicted thread (thr-a after another memory warning) must fetch
    //    instead of failing because worker previously saw thr-a's sequence.
    let _ = app.handle_memory_warning(&mut tx);
    assert!(!app.timelines.contains_key("thr-a"));
    assert!(!app.cached_thread_pages.contains_key("thr-a"));
    let hits_before_prefetch = bounded_hits_a.load(Ordering::SeqCst);
    app.in_flight_idle_prefetches.insert("thr-a".to_owned());
    bridge.send(ClientCommand::PrefetchThreadSnapshot("thr-a".to_owned()));
    let mut ok = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        ok = app.cached_thread_pages.contains_key("thr-a")
            && !app.in_flight_idle_prefetches.contains("thr-a");
        ok
    });
    assert!(ok, "hover prefetch after eviction must succeed and repopulate cached_thread_pages");
    assert!(bounded_hits_a.load(Ordering::SeqCst) > hits_before_prefetch);

    let side_afters: Vec<Option<u64>> = stale_after_seq_seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(tid, _)| tid == "thr-side")
        .map(|(_, after)| *after)
        .collect();
    assert_eq!(
        side_afters,
        vec![None, None],
        "both initial and post-eviction side thread subscribes must request full snapshots"
    );

    drop(bridge);
}

// ---------------------------------------------------------------------------
// Regression Suite 3: Real-worker multi-route failover, ProbeBetterRoute -> RouteUpgraded,
// directEndpoints: [] pruning, and MintPeerLinkPairingCode capability/purpose/access guards
// ---------------------------------------------------------------------------

#[test]
fn multi_route_runtime_failover_switches_from_dead_primary_to_standby_and_sends_connection_method() {
    let env_json = mock_environment_json("env-failover", "Failover Host", "0.3.0", None);
    let env_primary = env_json.clone();
    let env_standby = env_json.clone();

    let kill_primary = Arc::new(AtomicBool::new(false));
    let kill_primary_ws = Arc::clone(&kill_primary);
    let kill_primary_http = Arc::clone(&kill_primary);
    let seen_ws_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_ws_paths_primary = Arc::clone(&seen_ws_paths);

    let (primary_port, _h1) = spawn_mock_server(
        16,
        move |_, req, stream| {
            seen_ws_paths_primary.lock().unwrap().push(req.path.clone());
            if kill_primary_ws.load(Ordering::SeqCst) {
                drop(stream);
                return;
            }
            let mut ws = req.accept_ws(stream);
            let _ = ws.0.get_mut().inner.set_read_timeout(Some(Duration::from_millis(50)));
            loop {
                if kill_primary_ws.load(Ordering::SeqCst) {
                    let _ = ws.0.close(None);
                    break;
                }
                match ws.0.read() {
                    Ok(Message::Text(txt)) => {
                        let msg: Value = serde_json::from_str(txt.as_str()).unwrap();
                        let rid = msg["id"].as_str().unwrap_or("").to_owned();
                        match msg["tag"].as_str().unwrap_or("") {
                            "server.getConfig" => {
                                ws.try_exit_ok(&rid, json!({ "providers": [] }));
                            }
                            "orchestration.subscribeShell" => {
                                ws.chunk(&rid, json!([]));
                            }
                            _ => ws.try_exit_ok(&rid, json!({})),
                        }
                    }
                    Ok(Message::Close(_)) => break,
                    Err(tungstenite::Error::Io(ref e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    _ => break,
                }
            }
        },
        move |_, req, stream| {
            if kill_primary_http.load(Ordering::SeqCst) {
                respond_json(stream, "503 Service Unavailable", &json!({ "error": "gone" }));
                return;
            }
            respond_standard_bootstrap(stream, &req.path, &env_primary, "ticket-primary", 1);
        },
    );

    let standby_ws_hits = Arc::new(AtomicUsize::new(0));
    let standby_ws_hits_ws = Arc::clone(&standby_ws_hits);
    let (standby_port, _h2) = spawn_mock_server(
        16,
        move |_, req, stream| {
            standby_ws_hits_ws.fetch_add(1, Ordering::SeqCst);
            let mut ws = req.accept_ws(stream);
            while let Some(msg) = ws.next_json() {
                let rid = msg["id"].as_str().unwrap_or("").to_owned();
                match msg["tag"].as_str().unwrap_or("") {
                    "server.getConfig" => ws.try_exit_ok(&rid, json!({ "providers": [] })),
                    "orchestration.subscribeShell" => ws.chunk(&rid, json!([])),
                    _ => ws.try_exit_ok(&rid, json!({})),
                }
            }
        },
        move |_, req, stream| {
            respond_standard_bootstrap(stream, &req.path, &env_standby, "ticket-standby", 1);
        },
    );

    let primary_url = format!("http://127.0.0.1:{primary_port}");
    let standby_url = format!("http://127.0.0.1:{standby_port}");
    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::ConnectMultiRoute {
        label: "Failover Host".to_owned(),
        routes: vec![
            ConnectRouteTarget::Direct {
                route_id: "route-lan".to_owned(),
                cfg: ConnectConfig {
                    base_url: primary_url,
                    credential: "tok-primary".to_owned(),
                    auth_mode: AuthMode::BearerToken,
                    expected_environment_id: Some("env-failover".to_owned()),
                    require_https: false,
                },
                is_nearby: true,
            },
            ConnectRouteTarget::Direct {
                route_id: "route-standby".to_owned(),
                cfg: ConnectConfig {
                    base_url: standby_url.clone(),
                    credential: "tok-standby".to_owned(),
                    auth_mode: AuthMode::BearerToken,
                    expected_environment_id: Some("env-failover".to_owned()),
                    require_https: false,
                },
                is_nearby: false,
            },
        ],
        background: false,
    });

    let mut connected_count = 0usize;
    let mut active_route = None::<String>;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            match ev {
                ClientEvent::Connected { .. } => connected_count += 1,
                ClientEvent::RouteStatusUpdated { active_route_id, .. } => {
                    active_route = active_route_id;
                }
                _ => {}
            }
        }
        connected_count == 1 && active_route.as_deref() == Some("route-lan")
    });
    assert_eq!(connected_count, 1);
    assert_eq!(active_route.as_deref(), Some("route-lan"));
    assert!(
        seen_ws_paths
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("connectionMethod=direct")),
        "WS upgrade must send connectionMethod=direct query param: {:?}",
        seen_ws_paths.lock().unwrap()
    );

    // Drop the primary route -> worker MUST automatically fail over to route-standby in place!
    kill_primary.store(true, Ordering::SeqCst);

    let mut upgraded_to = None::<(String, String)>;
    poll_bridge_until(&bridge, Duration::from_secs(10), Duration::from_millis(25), |evs| {
        for ev in evs {
            match ev {
                ClientEvent::Connected { .. } => connected_count += 1,
                ClientEvent::RouteUpgraded {
                    route_id, base_url, ..
                } => {
                    upgraded_to = Some((route_id, base_url));
                }
                ClientEvent::RouteStatusUpdated { active_route_id, .. } => {
                    active_route = active_route_id;
                }
                _ => {}
            }
        }
        upgraded_to.as_ref().is_some_and(|(id, _)| id == "route-standby")
    });
    assert_eq!(
        upgraded_to,
        Some(("route-standby".to_owned(), standby_url)),
        "post-connect route drop must fail over to standby route and emit RouteUpgraded"
    );
    assert_eq!(
        connected_count, 1,
        "runtime failover must NOT emit a second cold ClientEvent::Connected"
    );
    assert!(standby_ws_hits.load(Ordering::SeqCst) >= 1);
    drop(bridge);
}

#[test]
fn probe_better_route_emits_route_upgraded_and_preserves_open_files_drafts_and_subscriptions() {
    let env_json = mock_environment_json("env-upgrade", "Upgrade Host", "0.3.0", None);
    let env_slow = env_json.clone();
    let env_fast = env_json.clone();

    let (slow_port, _h1) = spawn_mock_server(
        16,
        move |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(msg) = ws.next_json() {
                let rid = msg["id"].as_str().unwrap_or("").to_owned();
                match msg["tag"].as_str().unwrap_or("") {
                    "server.getConfig" => ws.try_exit_ok(&rid, json!({ "providers": [] })),
                    "orchestration.subscribeShell" | "orchestration.subscribeThread" => {
                        ws.chunk(&rid, json!([]));
                    }
                    _ => ws.try_exit_ok(&rid, json!({})),
                }
            }
        },
        move |_, req, stream| match req.path.as_str() {
            path if path.starts_with("/api/orchestration/shell") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 1,
                    "projects": [mock_project_json("p-1", "r3", "/repo/r3", "2026-12-27T00:00:00Z")],
                    "threads": [mock_thread_json("thr-u1", "p-1", "Upgrade thread", "2026-12-27T00:00:00Z", "2026-12-27T01:00:00Z", json!({}))],
                    "archivedThreads": []
                }),
            ),
            path if path.starts_with("/api/orchestration/threads/thr-u1/bounded") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 5,
                    "historyCursor": null,
                    "hasMoreHistory": false,
                    "projection": {
                        "messages": [],
                        "visibleTurnItems": [{
                            "sourceItemId": "u-1",
                            "item": {
                                "id": "u-1",
                                "type": "user_message",
                                "status": "completed",
                                "messageId": "m-1",
                                "text": "Keep me across route upgrade",
                                "updatedAt": "2026-12-27T01:00:00Z"
                            }
                        }]
                    }
                }),
            ),
            path => respond_standard_bootstrap(stream, path, &env_slow, "ticket-slow", 1),
        },
    );

    let fast_resub_tags = Arc::new(Mutex::new(Vec::<String>::new()));
    let fast_resub_tags_ws = Arc::clone(&fast_resub_tags);
    let (fast_port, _h2) = spawn_mock_server(
        16,
        move |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(msg) = ws.next_json() {
                let rid = msg["id"].as_str().unwrap_or("").to_owned();
                let tag = msg["tag"].as_str().unwrap_or("").to_owned();
                fast_resub_tags_ws.lock().unwrap().push(tag.clone());
                match tag.as_str() {
                    "server.getConfig" => ws.try_exit_ok(&rid, json!({ "providers": [] })),
                    "orchestration.subscribeShell" | "orchestration.subscribeThread" => {
                        ws.chunk(&rid, json!([]));
                    }
                    _ => ws.try_exit_ok(&rid, json!({})),
                }
            }
        },
        move |_, req, stream| {
            respond_standard_bootstrap(stream, &req.path, &env_fast, "ticket-fast", 1);
        },
    );

    let slow_url = format!("http://127.0.0.1:{slow_port}");
    let fast_url = format!("http://127.0.0.1:{fast_port}");
    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::ConnectMultiRoute {
        label: "Upgrade Host".to_owned(),
        routes: vec![ConnectRouteTarget::Direct {
            route_id: "route-slow".to_owned(),
            cfg: ConnectConfig {
                base_url: slow_url,
                credential: "tok-u".to_owned(),
                auth_mode: AuthMode::BearerToken,
                expected_environment_id: Some("env-upgrade".to_owned()),
                require_https: false,
            },
            is_nearby: false,
        }],
        background: false,
    });

    let mut app = crate::app::AppState::new(false);
    let mut connected_events = 0usize;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            if matches!(ev, ClientEvent::Connected { .. }) {
                connected_events += 1;
            }
            app.apply_event(ev);
        }
        app.connection.is_live() && app.threads.iter().any(|t| t.id == "thr-u1")
    });
    assert_eq!(connected_events, 1);

    // Open thread & create unsaved file + composer draft before probing a faster route.
    app.selected_thread = Some("thr-u1".to_owned());
    bridge.send(ClientCommand::SelectThread("thr-u1".to_owned()));
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        app.timelines.get("thr-u1").is_some_and(|tl| !tl.is_empty())
    });
    app.composer = crate::composer_md::new_edit("Unsent draft during route upgrade");
    app.unsaved_files.insert(
        ("/repo/r3".to_owned(), "src/app/mod.rs".to_owned()),
        crate::app::UnsavedFile {
            text: "unsaved buffer".to_owned(),
            replaces: vec!["rev-1".to_owned()],
        },
    );

    // A stale HTTP T3 Connect candidate must be skipped even before the descriptor probe.
    // Reaching the next route establishes that the probe loop has passed this listener.
    let blocked = TcpListener::bind("127.0.0.1:0").unwrap();
    blocked.set_nonblocking(true).unwrap();
    bridge.send(ClientCommand::ProbeBetterRoute {
        routes: vec![
            ConnectRouteTarget::T3Connect {
                route_id: "insecure".to_owned(),
                environment_id: "env-upgrade".to_owned(),
                label: "Upgrade Host".to_owned(),
                account: Box::default(),
                dpop_key: Arc::new(DpopKeyPair::generate().unwrap()),
                cached_session: None,
                direct_base_url: Some(format!("http://{}", blocked.local_addr().unwrap())),
            },
            ConnectRouteTarget::Direct {
                route_id: "route-fast".to_owned(),
                cfg: ConnectConfig {
                    base_url: fast_url.clone(),
                    credential: "tok-u".to_owned(),
                    auth_mode: AuthMode::BearerToken,
                    expected_environment_id: Some("env-upgrade".to_owned()),
                    require_https: false,
                },
                is_nearby: true,
            },
        ],
    });

    let mut saw_route_upgraded = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            match &ev {
                ClientEvent::Connected { .. } => connected_events += 1,
                ClientEvent::RouteUpgraded { route_id, .. } if route_id == "route-fast" => {
                    saw_route_upgraded = true;
                }
                _ => {}
            }
            app.apply_event(ev);
        }
        saw_route_upgraded
            && fast_resub_tags
                .lock()
                .unwrap()
                .iter()
                .any(|t| t == "orchestration.subscribeThread")
    });

    assert!(saw_route_upgraded, "ProbeBetterRoute must emit RouteUpgraded");
    assert_eq!(blocked.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(
        connected_events, 1,
        "RouteUpgraded must NOT trigger a second cold Connected reset"
    );
    assert_eq!(app.active_route_id.as_deref(), Some("route-fast"));
    assert_eq!(
        crate::composer_md::to_markdown(&app.composer),
        "Unsent draft during route upgrade",
        "composer draft must survive RouteUpgraded"
    );
    assert_eq!(
        app.unsaved_files
            .get(&("/repo/r3".to_owned(), "src/app/mod.rs".to_owned()))
            .map(|u| u.text.as_str()),
        Some("unsaved buffer"),
        "unsaved file edit must survive RouteUpgraded"
    );
    assert!(
        app.timelines.get("thr-u1").is_some_and(|tl| !tl.is_empty()),
        "loaded timeline must survive RouteUpgraded"
    );
    let tags = fast_resub_tags.lock().unwrap().clone();
    assert!(
        tags.iter().any(|t| t == "orchestration.subscribeShell")
            && tags.iter().any(|t| t == "orchestration.subscribeThread"),
        "fast route must re-subscribe active shell & thread streams, got: {tags:?}"
    );
    drop(bridge);
}

#[test]
fn server_config_direct_endpoints_empty_array_prunes_withdrawn_learned_routes() {
    let omitted: crate::protocol::ServerConfigSnapshot =
        serde_json::from_value(json!({})).expect("omitted directEndpoints");
    assert!(omitted.direct_endpoints.is_none());

    let empty: crate::protocol::ServerConfigSnapshot =
        serde_json::from_value(json!({ "directEndpoints": [] })).expect("empty directEndpoints");
    assert_eq!(empty.direct_endpoints, Some(Vec::new()));

    let mut app = crate::app::AppState::new(false);
    app.environment.environment_id = "env-prune".to_owned();
    app.connected_via_t3_connect = true;
    app.persisted.environment_catalog = vec![crate::storage::CatalogEnvironment {
        environment_id: "env-prune".to_owned(),
        label: "Prune Host".to_owned(),
        machine_kind: None,
        is_local: false,
        enabled: true,
        pinned: false,
        routes: vec![
            crate::storage::CatalogRoute {
                id: "learned:env-prune:http://192.168.1.77:3773".to_owned(),
                kind: crate::storage::RouteKind::Lan,
                base_url: Some("http://192.168.1.77:3773".to_owned()),
                ssh_target: None,
                auth: crate::storage::RouteAuth::T3Connect,
                learned: true,
                tailscale_network: false,
                managed_local: false,
            },
            crate::storage::CatalogRoute {
                id: "relay".to_owned(),
                kind: crate::storage::RouteKind::Relay,
                auth: crate::storage::RouteAuth::T3Connect,
                ..Default::default()
            },
        ],
    }];

    // Omitted `directEndpoints` leaves learned routes untouched.
    app.apply_event(ClientEvent::ServerConfigLoaded(Box::new(omitted)));
    assert_eq!(app.persisted.environment_catalog[0].routes.len(), 2);

    // Explicit `directEndpoints: []` prunes withdrawn learned routes while keeping manual Relay.
    app.apply_event(ClientEvent::ServerConfigLoaded(Box::new(empty)));
    assert_eq!(app.persisted.environment_catalog[0].routes.len(), 1);
    assert_eq!(
        app.persisted.environment_catalog[0].routes[0].kind,
        crate::storage::RouteKind::Relay
    );
}

#[test]
fn mint_peer_link_pairing_code_enforces_capability_and_verifies_purpose_and_access() {
    // Case A: Server lacks `peerLinkPairingCodes: true` capability -> fail fast without HTTP call!
    let env_no_cap = mock_environment_json("env-nocap", "Old Host", "0.1.0", Some(json!({})));
    let mint_hits_a = Arc::new(AtomicUsize::new(0));
    let mint_hits_a_http = Arc::clone(&mint_hits_a);
    let (port_a, _ha) = spawn_mock_server(
        12,
        |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(msg) = ws.next_json() {
                let rid = msg["id"].as_str().unwrap_or("").to_owned();
                ws.try_exit_ok(&rid, json!({}));
            }
        },
        move |_, req, stream| {
            if req.path == "/api/auth/pairing-token" {
                mint_hits_a_http.fetch_add(1, Ordering::SeqCst);
                respond_ok(
                    stream,
                    &json!({
                        "id": "p-bad",
                        "credential": "SHOULD-NOT-MINT",
                        "expiresAt": "2026-12-28T00:00:00Z"
                    }),
                );
                return;
            }
            respond_standard_bootstrap(stream, &req.path, &env_no_cap, "ticket-a", 1);
        },
    );
    let bridge_a = connect_bridge(bearer_connect_config(
        format!("http://127.0.0.1:{port_a}"),
        "tok-a",
    ));
    let mut connected = false;
    poll_bridge_until(&bridge_a, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        connected |= evs.iter().any(|e| matches!(e, ClientEvent::Connected { .. }));
        connected
    });
    assert!(connected);
    bridge_a.send(ClientCommand::MintPeerLinkPairingCode {
        request_id: 1,
        access: "read-only".to_owned(),
    });
    let mut outcome_a = None;
    poll_bridge_until(&bridge_a, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            if let ClientEvent::PeerLinkPairingCodeMinted { request_id: 1, result } = ev {
                outcome_a = Some(result);
            }
        }
        outcome_a.is_some()
    });
    assert!(
        outcome_a.as_ref().is_some_and(Result::is_err),
        "must reject MintPeerLinkPairingCode when server lacks peerLinkPairingCodes capability: {outcome_a:?}"
    );
    assert_eq!(
        mint_hits_a.load(Ordering::SeqCst),
        0,
        "must fail fast without issuing HTTP POST when capability is absent"
    );
    drop(bridge_a);

    // Case B & C: Server advertises capability; first returns mismatched purpose/access (rejected),
    // then returns verified `purpose: "peer-link"` & `access: "read-only"` (accepted).
    let env_cap = mock_environment_json(
        "env-cap",
        "New Host",
        "0.3.0",
        Some(json!({ "peerLinkPairingCodes": true })),
    );
    let call_num = Arc::new(AtomicUsize::new(0));
    let call_num_http = Arc::clone(&call_num);
    let (port_b, _hb) = spawn_mock_server(
        16,
        |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(msg) = ws.next_json() {
                let rid = msg["id"].as_str().unwrap_or("").to_owned();
                ws.try_exit_ok(&rid, json!({}));
            }
        },
        move |_, req, stream| {
            if req.path == "/api/auth/pairing-token" {
                let n = call_num_http.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // Older/misbehaving server ignores requested access and mints full client code!
                    respond_ok(
                        stream,
                        &json!({
                            "id": "p-escalated",
                            "credential": "ESCALATED-CLIENT-TOKEN",
                            "expiresAt": "2026-12-28T00:00:00Z",
                            "purpose": "client",
                            "access": "full-access"
                        }),
                    );
                } else {
                    respond_ok(
                        stream,
                        &json!({
                            "id": "p-ok",
                            "credential": "PEER-RO-TOKEN",
                            "expiresAt": "2026-12-28T00:00:00Z",
                            "purpose": "peer-link",
                            "access": "read-only"
                        }),
                    );
                }
                return;
            }
            respond_standard_bootstrap(stream, &req.path, &env_cap, "ticket-b", 1);
        },
    );
    let bridge_b = connect_bridge(bearer_connect_config(
        format!("http://127.0.0.1:{port_b}"),
        "tok-b",
    ));
    let mut connected_b = false;
    poll_bridge_until(&bridge_b, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        connected_b |= evs.iter().any(|e| matches!(e, ClientEvent::Connected { .. }));
        connected_b
    });
    assert!(connected_b);

    bridge_b.send(ClientCommand::MintPeerLinkPairingCode {
        request_id: 2,
        access: "read-only".to_owned(),
    });
    let mut outcome_b = None;
    poll_bridge_until(&bridge_b, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            if let ClientEvent::PeerLinkPairingCodeMinted { request_id: 2, result } = ev {
                outcome_b = Some(result);
            }
        }
        outcome_b.is_some()
    });
    assert!(
        outcome_b
            .as_ref()
            .is_some_and(|r| r.as_ref().is_err_and(|e| e.contains("purpose/access"))),
        "must reject pairing code when server returns wrong purpose/access: {outcome_b:?}"
    );

    bridge_b.send(ClientCommand::MintPeerLinkPairingCode {
        request_id: 3,
        access: "read-only".to_owned(),
    });
    let mut outcome_c = None;
    poll_bridge_until(&bridge_b, Duration::from_secs(5), Duration::from_millis(15), |evs| {
        for ev in evs {
            if let ClientEvent::PeerLinkPairingCodeMinted { request_id: 3, result } = ev {
                outcome_c = Some(result);
            }
        }
        outcome_c.is_some()
    });
    assert_eq!(outcome_c, Some(Ok("PEER-RO-TOKEN".to_owned())));
    drop(bridge_b);
}

#[test]
fn fetch_asset_commands_emit_failure_when_worker_disconnected() {
    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::FetchAssetHtml {
        attachment_id: "att-offline-html".to_owned(),
        file_name: "report.html".to_owned(),
    });
    bridge.send(ClientCommand::FetchAssetImage {
        cache_key: "img-offline".to_owned(),
        resource: json!({ "_tag": "attachment", "attachmentId": "img-offline" }),
    });
    let mut saw_html_fail = false;
    let mut saw_img_fail = false;
    poll_bridge_until(&bridge, Duration::from_secs(3), Duration::from_millis(10), |evs| {
        for ev in evs {
            match ev {
                ClientEvent::AssetHtmlFailed { attachment_id, .. }
                    if attachment_id == "att-offline-html" =>
                {
                    saw_html_fail = true;
                }
                ClientEvent::AssetImageFailed { cache_key, .. } if cache_key == "img-offline" => {
                    saw_img_fail = true;
                }
                _ => {}
            }
        }
        saw_html_fail && saw_img_fail
    });
    assert!(
        saw_html_fail,
        "FetchAssetHtml while disconnected must emit AssetHtmlFailed instead of dropping silently"
    );
    assert!(
        saw_img_fail,
        "FetchAssetImage while disconnected must emit AssetImageFailed instead of dropping silently"
    );
}

#[test]
fn asset_download_retries_after_dropped_connection_and_formats_errors_without_leaking_tokens() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. First TCP connection closes immediately without a response (simulating a stale
    // keep-alive socket reset); the second attempt on a fresh non-pooled socket must succeed.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test asset listener");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = Arc::clone(&hits);
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = hits_server.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.read(&mut req_buf);
            if n == 0 {
                // Drop connection immediately with no HTTP response.
                drop(stream);
            } else {
                let body = b"<!doctype html><h1>Latency Report</h1>";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        }
    });

    let agent = super::http::build_http_agent(2, 5);
    let spec = super::dispatch::AssetDownloadSpec {
        timeout_secs: 5,
        max_bytes: 1024 * 1024,
        invalid_url_err: "bad url",
        empty_err: "empty",
        too_large_err: "too large",
        priority: true,
    };
    let url = format!("http://{addr}/api/assets/eyJ2ZXJzaW9uIjoxfQ.sig123/report.html");
    let bytes = super::dispatch::fetch_asset_bytes(&agent, &SessionAuth::None, &url, spec, &|| false)
        .expect("asset download must recover from first-attempt connection drop");
    assert_eq!(bytes, b"<!doctype html><h1>Latency Report</h1>");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let _ = server.join();

    // 2. Non-retryable HTTP 404 fails cleanly without echoing the signed `/api/assets/<token>` URL.
    let listener_404 = TcpListener::bind("127.0.0.1:0").expect("bind 404 listener");
    let addr_404 = listener_404.local_addr().expect("404 addr");
    let hits_404 = Arc::new(AtomicUsize::new(0));
    let hits_404_srv = Arc::clone(&hits_404);
    let server_404 = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener_404.accept() {
            hits_404_srv.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.read(&mut req_buf);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found",
            );
        }
    });
    let spec_404 = super::dispatch::AssetDownloadSpec {
        timeout_secs: 5,
        max_bytes: 1024 * 1024,
        invalid_url_err: "bad url",
        empty_err: "empty",
        too_large_err: "too large",
        priority: true,
    };
    let url_404 = format!("http://{addr_404}/api/assets/eyJ2ZXJzaW9uIjoxfQ.secretSig/report.html");
    let err = super::dispatch::fetch_asset_bytes(
        &agent,
        &SessionAuth::None,
        &url_404,
        spec_404,
        &|| false,
    )
    .expect_err("404 must return error");
    assert_eq!(hits_404.load(Ordering::SeqCst), 1, "404 must not be retried");
    assert!(err.contains("HTTP 404"), "expected concise HTTP status, got: {err}");
    assert!(!err.contains("eyJ2ZXJzaW9u"), "signed asset token leaked: {err}");
    assert!(!err.contains("secretSig"), "signed asset signature leaked: {err}");
    let _ = server_404.join();
}

#[test]
fn thread_history_page_retries_stale_socket_reset_and_mid_body_drop() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Attempt 0 drops immediately (stale keep-alive socket reset), attempt 1 drops mid-body,
    //    attempt 2 succeeds with valid JSON. All 3 attempts must run transparently.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test history listener");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = Arc::clone(&hits);
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = hits_server.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 1024];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.read(&mut req_buf);
            match n {
                0 => {
                    // Immediate drop with no HTTP response (stale keep-alive reset).
                    drop(stream);
                }
                1 => {
                    // Truncated HTTP 200 body (mid-body TCP drop).
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"items\":[",
                    );
                    drop(stream);
                }
                _ => {
                    let body = br#"{"snapshotSequence":7,"items":[],"nextCursor":"c-2","hasMoreHistory":false,"messages":[]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                }
            }
        }
    });

    let agent = super::http::build_http_agent(2, 5);
    let base_url = format!("http://{addr}");
    let page = super::http::fetch_thread_history_page_once(
        &agent,
        &base_url,
        &SessionAuth::None,
        "thr-1",
        "c-1",
    )
    .expect("thread history page must recover from stale socket and mid-body drop");
    assert_eq!(page.snapshot_sequence, 7);
    assert_eq!(page.next_cursor.as_deref(), Some("c-2"));
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let _ = server.join();

    // 2. Permanent socket drop surfaces a concise error without doubled "Network error: Network Error:".
    let listener_fail = TcpListener::bind("127.0.0.1:0").expect("bind failing listener");
    let addr_fail = listener_fail.local_addr().expect("fail addr");
    let server_fail = thread::spawn(move || {
        for _ in 0..3 {
            if let Ok((mut stream, _)) = listener_fail.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.read(&mut req_buf);
                drop(stream);
            }
        }
    });
    let err = super::http::fetch_thread_history_page_once(
        &agent,
        &format!("http://{addr_fail}"),
        &SessionAuth::None,
        "thr-1",
        "c-1",
    )
    .expect_err("all 3 dropped sockets must return error");
    assert!(
        !err.to_ascii_lowercase().contains("network error: network error"),
        "transport error must not duplicate 'Network error': {err}"
    );
    let _ = server_fail.join();
}

#[test]
fn attachment_upload_retries_dropped_and_5xx_connections_and_redacts_upload_token() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let payload = b"\x89PNG\r\n\x1a\nfake-screenshot-bytes".to_vec();
    let expected_payload = payload.clone();

    // 1. Attempt 0 drops the connection with no response, attempt 1 returns HTTP 503, and
    //    attempt 2 receives the full PNG body and returns 204 No Content.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test upload listener");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_server = Arc::clone(&hits);
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let n = hits_server.fetch_add(1, Ordering::SeqCst);
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req_buf = Vec::new();
            let mut chunk = [0u8; 2048];
            let header_end = loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break None,
                    Ok(k) => {
                        req_buf.extend_from_slice(&chunk[..k]);
                        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break Some(pos + 4);
                        }
                    }
                }
            };
            match n {
                0 => {
                    drop(stream);
                }
                1 => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 11\r\nConnection: close\r\n\r\nUnavailable",
                    );
                }
                _ => {
                    let start = header_end.expect("HTTP request headers");
                    let headers = String::from_utf8_lossy(&req_buf[..start]).to_ascii_lowercase();
                    assert!(headers.starts_with("post /api/attachments/upload/"), "{headers}");
                    assert!(headers.contains("content-type: image/png\r\n"), "{headers}");
                    let need = start + expected_payload.len();
                    while req_buf.len() < need {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(k) => req_buf.extend_from_slice(&chunk[..k]),
                        }
                    }
                    assert_eq!(&req_buf[start..], expected_payload.as_slice());
                    let _ = stream
                        .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                }
            }
        }
    });

    let url = format!("http://{addr}/api/attachments/upload/eyJ2ZXJzaW9uIjoxfQ.uploadSig123");
    super::dispatch::upload_attachment_bytes(&SessionAuth::None, &url, "image/png", &payload)
        .expect("attachment upload must recover from dropped socket and transient 503");
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    let _ = server.join();

    // 2. Non-retryable HTTP 400 fails immediately without retrying and never leaks the upload token.
    let listener_400 = TcpListener::bind("127.0.0.1:0").expect("bind 400 listener");
    let addr_400 = listener_400.local_addr().expect("400 addr");
    let hits_400 = Arc::new(AtomicUsize::new(0));
    let hits_400_srv = Arc::clone(&hits_400);
    let server_400 = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener_400.accept() {
            hits_400_srv.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 2048];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = stream.read(&mut req_buf);
            let body = b"Rejected /api/attachments/upload/eyJ2ZXJzaW9uIjoxfQ.secretUploadSig";
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(body);
        }
    });
    let url_400 =
        format!("http://{addr_400}/api/attachments/upload/eyJ2ZXJzaW9uIjoxfQ.secretUploadSig");
    let err = super::dispatch::upload_attachment_bytes(
        &SessionAuth::None,
        &url_400,
        "image/png",
        &payload,
    )
    .expect_err("400 must fail");
    assert_eq!(hits_400.load(Ordering::SeqCst), 1, "400 must not be retried");
    assert!(err.contains("HTTP 400"), "expected HTTP 400 status, got: {err}");
    assert!(!err.contains("eyJ2ZXJzaW9u"), "signed upload token leaked: {err}");
    assert!(!err.contains("secretUploadSig"), "signed upload signature leaked: {err}");
    let _ = server_400.join();
}

#[test]
fn reconnect_pipelines_shell_resume_tracks_through_sequence_and_handles_snapshot_required_nonblocking() {
    let env_json = mock_environment_json(
        "env-fast-rec",
        "Fast Reconnect Host",
        "0.22.0",
        Some(json!({
            "shellOlderSettled": true,
            "shellThreadFamilies": true
        })),
    );
    let at = "2026-12-30T12:00:00Z";
    let shell_http_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let shell_sub_payloads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let http_shell_phase = Arc::new(AtomicUsize::new(0));
    let ws_conn_count = Arc::new(AtomicUsize::new(0));

    let http_paths_srv = Arc::clone(&shell_http_paths);
    let http_phase_srv = Arc::clone(&http_shell_phase);
    let ws_payloads_srv = Arc::clone(&shell_sub_payloads);
    let ws_count_srv = Arc::clone(&ws_conn_count);

    let (port, _handle) = spawn_mock_server(
        60,
        move |_, req, stream| {
            let conn_idx = ws_count_srv.fetch_add(1, Ordering::SeqCst);
            let mut ws = req.accept_ws(stream);
            let mut sub_count_on_ws = 0usize;
            while let Some(msg) = ws.next_json() {
                let tag = msg.get("tag").and_then(Value::as_str).unwrap_or("");
                let rid = msg.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                if tag == "orchestration.subscribeShell" {
                    let payload = msg.get("payload").cloned().unwrap_or(Value::Null);
                    ws_payloads_srv.lock().unwrap().push(payload);
                    sub_count_on_ws += 1;
                    match (conn_idx, sub_count_on_ws) {
                        // WS #0: advance cursor via `throughSequence: 25`, then drop socket!
                        (0, 1) => {
                            ws.chunk(
                                &rid,
                                json!([{
                                    "kind": "synchronized",
                                    "throughSequence": 25,
                                    "eventLogId": "log-A"
                                }]),
                            );
                            thread::sleep(Duration::from_millis(40));
                            break;
                        }
                        // WS #1: resumable reconnect replays delta seq 26, then drops socket!
                        (1, 1) => {
                            let thr2 = mock_thread_json("thr-2", "p-1", "Delta thread", at, at, json!({}));
                            ws.chunk(
                                &rid,
                                json!([
                                    { "kind": "thread.updated", "sequence": 26, "thread": thr2 },
                                    { "kind": "synchronized", "throughSequence": 26, "eventLogId": "log-A" }
                                ]),
                            );
                            thread::sleep(Duration::from_millis(40));
                            break;
                        }
                        // WS #2, sub #1: after pipelined snapshot (seq 5, log-B), issue `snapshot-required`
                        // while the next HTTP shell reload returns 500 to test WS full-snapshot fallback!
                        (2, 1) => {
                            ws.chunk(&rid, json!([{ "kind": "synchronized", "throughSequence": 5 }]));
                            thread::sleep(Duration::from_millis(30));
                            ws.chunk(&rid, json!([{ "kind": "snapshot-required" }]));
                            ws.exit_ok(&rid, Value::Null);
                        }
                        // WS #2, sub #2: WS fallback after HTTP 500 failed -> deliver snapshot + then
                        // trigger a second `snapshot-required` whose HTTP reload succeeds (seq 9, log-C)!
                        (2, 2) => {
                            let thr_fb = mock_thread_json("thr-ws-fb", "p-1", "WS fallback", at, at, json!({}));
                            ws.chunk(
                                &rid,
                                json!([{
                                    "kind": "snapshot",
                                    "snapshot": {
                                        "schemaVersion": 1,
                                        "snapshotSequence": 7,
                                        "eventLogId": "log-B",
                                        "projects": [mock_project_json("p-1", "acme/app", "/w", at)],
                                        "threads": [thr_fb]
                                    }
                                }]),
                            );
                            thread::sleep(Duration::from_millis(30));
                            ws.chunk(&rid, json!([{ "kind": "snapshot-required" }]));
                            ws.exit_ok(&rid, Value::Null);
                        }
                        // WS #2, sub #3: after async HTTP reload succeeded with seq 9, log-C.
                        (2, 3) => {
                            ws.chunk(&rid, json!([{ "kind": "synchronized", "throughSequence": 9 }]));
                        }
                        _ => {}
                    }
                } else if !tag.is_empty() {
                    ws.try_exit_ok(&rid, json!({}));
                }
            }
        },
        move |_, req, stream| {
            if req.path.starts_with("/api/orchestration/shell") {
                http_paths_srv.lock().unwrap().push(req.path.clone());
                let phase = http_phase_srv.fetch_add(1, Ordering::SeqCst);
                match phase {
                    // 0: initial cold bootstrap
                    0 => {
                        let thr1 = mock_thread_json("thr-1", "p-1", "Initial", at, at, json!({}));
                        respond_ok(
                            stream,
                            &json!({
                                "snapshotSequence": 10,
                                "eventLogId": "log-A",
                                "projectIdentities": "pid-1",
                                "projects": [mock_project_json("p-1", "acme/app", "/w", at)],
                                "threads": [thr1],
                            }),
                        );
                    }
                    // 1: reconnect #1 parallel resumeFrom check -> resumable!
                    1 => respond_ok(stream, &json!({ "resumable": true })),
                    // 2: reconnect #2 parallel resumeFrom check -> non-resumable, rewound seq 5, log-B!
                    2 => {
                        let thr3 = mock_thread_json("thr-3", "p-1", "Rewound snapshot", at, at, json!({}));
                        respond_ok(
                            stream,
                            &json!({
                                "snapshotSequence": 5,
                                "eventLogId": "log-B",
                                "projectIdentities": "pid-2",
                                "projects": [mock_project_json("p-1", "acme/app", "/w", at)],
                                "threads": [thr3],
                            }),
                        );
                    }
                    // 3..=5: async HTTP reload fails 3x (all call_idempotent_http attempts) with 500
                    3..=5 => respond_json(stream, "500 Internal Server Error", &json!({ "error": "busy" })),
                    // 6+: async HTTP reload succeeds with seq 9, log-C!
                    _ => {
                        let thr4 = mock_thread_json("thr-4", "p-1", "Async HTTP recovery", at, at, json!({}));
                        respond_ok(
                            stream,
                            &json!({
                                "snapshotSequence": 9,
                                "eventLogId": "log-C",
                                "projectIdentities": "pid-3",
                                "projects": [mock_project_json("p-1", "acme/app", "/w", at)],
                                "threads": [thr4],
                            }),
                        );
                    }
                }
                return;
            }
            respond_standard_bootstrap(stream, &req.path, &env_json, "ws-fast-ticket", 10);
        },
    );

    let bridge = connect_bridge(bearer_connect_config(
        format!("http://127.0.0.1:{port}"),
        "tok-fast",
    ));

    let mut shell_thread_ids: Vec<Vec<String>> = Vec::new();
    let mut delta_thr2 = false;
    let mut sync_count = 0usize;
    poll_bridge_until(&bridge, Duration::from_secs(10), Duration::from_millis(15), |evs| {
        for ev in evs {
            match ev {
                ClientEvent::ShellLoaded(snap) => {
                    shell_thread_ids.push(snap.threads.iter().map(|t| t.id.clone()).collect());
                }
                ClientEvent::ThreadUpdated(thr) if thr.id == "thr-2" => delta_thr2 = true,
                ClientEvent::ShellSynchronized => sync_count += 1,
                _ => {}
            }
        }
        shell_thread_ids.iter().any(|ids| ids.iter().any(|id| id == "thr-4")) && sync_count >= 4
    });

    bridge.send(ClientCommand::Disconnect);

    let paths = shell_http_paths.lock().unwrap().clone();
    assert!(
        paths.len() >= 4,
        "expected cold + 2 reconnect resumeFrom + async snapshot-required HTTP calls, got: {paths:?}"
    );
    assert!(
        paths[0].contains("omitOlderSettled=1") && !paths[0].contains("resumeFrom="),
        "cold bootstrap must request omitOlderSettled=1 without resumeFrom: {}",
        paths[0]
    );
    assert!(
        paths[1].contains("omitOlderSettled=1")
            && paths[1].contains("resumeFrom=25")
            && paths[1].contains("eventLogId=log-A"),
        "reconnect #1 must pipeline resumeFrom=25 (from throughSequence) & eventLogId=log-A: {}",
        paths[1]
    );
    assert!(
        paths[2].contains("omitOlderSettled=1")
            && paths[2].contains("resumeFrom=26")
            && paths[2].contains("eventLogId=log-A"),
        "reconnect #2 must pipeline resumeFrom=26 & eventLogId=log-A: {}",
        paths[2]
    );
    assert!(delta_thr2, "resumable reconnect #1 must replay thr-2 delta over WS");
    assert_eq!(
        shell_thread_ids,
        vec![
            vec!["thr-1".to_owned()],
            vec!["thr-3".to_owned()],
            vec!["thr-ws-fb".to_owned()],
            vec!["thr-4".to_owned()],
        ],
        "expected exact sequence of ShellLoaded snapshots (none redundant on resumable reconnect)"
    );

    let subs = shell_sub_payloads.lock().unwrap().clone();
    assert!(subs.len() >= 5, "expected 5 subscribeShell calls, got: {subs:?}");
    // Sub 0 (initial): afterSequence 10, eventLogId log-A, knownProjectIdentities pid-1, omitOlderSettled true
    assert_eq!(subs[0]["afterSequence"], 10);
    assert_eq!(subs[0]["eventLogId"], "log-A");
    assert_eq!(subs[0]["knownProjectIdentities"], "pid-1");
    assert_eq!(subs[0]["omitOlderSettled"], true);
    assert_eq!(subs[0]["omitIdleSubagents"], true);
    // Sub 1 (after resumable reconnect): afterSequence 25, eventLogId log-A
    assert_eq!(subs[1]["afterSequence"], 25);
    assert_eq!(subs[1]["eventLogId"], "log-A");
    assert_eq!(subs[1]["httpSnapshotFallback"], true);
    // Sub 2 (after pipelined rewound snapshot seq 5, log-B): afterSequence 5, NO httpSnapshotFallback!
    assert_eq!(subs[2]["afterSequence"], 5);
    assert_eq!(subs[2]["eventLogId"], "log-B");
    assert_eq!(subs[2]["knownProjectIdentities"], "pid-2");
    assert!(
        subs[2].get("httpSnapshotFallback").is_none(),
        "post-snapshot subscribeShell must omit httpSnapshotFallback: {}",
        subs[2]
    );
    // Sub 3 (WS fallback after async HTTP 500): NO afterSequence, NO httpSnapshotFallback!
    assert!(
        subs[3].get("afterSequence").is_none() && subs[3].get("httpSnapshotFallback").is_none(),
        "HTTP-failure fallback must request full WS snapshot: {}",
        subs[3]
    );
    // Sub 4 (after async HTTP snapshot seq 9, log-C): afterSequence 9, log-C, pid-3, NO httpSnapshotFallback!
    assert_eq!(subs[4]["afterSequence"], 9);
    assert_eq!(subs[4]["eventLogId"], "log-C");
    assert_eq!(subs[4]["knownProjectIdentities"], "pid-3");
    assert!(
        subs[4].get("httpSnapshotFallback").is_none(),
        "post-async-HTTP subscribeShell must omit httpSnapshotFallback: {}",
        subs[4]
    );
}

#[test]
fn direct_preview_prefetch_is_not_starved_by_idle_batch_prewarm() {
    let env_id = "env-prefetch-iso";
    let env_json = Arc::new(mock_environment_json(env_id, "Prefetch Host", "0.3.0", None));
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let gate_rx = Arc::new(Mutex::new(gate_rx));
    let batch_started = Arc::new(AtomicBool::new(false));

    // Concurrent HTTP/WS listener so `idle-0` can stay blocked while `hub-1..4` are served in
    // parallel, verifying `PrefetchThreadSnapshot` is not starved by `PrefetchIdleThreadSnapshots`.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind concurrent prefetch test server");
    let port = listener.local_addr().unwrap().port();
    let _server = {
        let env_json = Arc::clone(&env_json);
        let gate_rx = Arc::clone(&gate_rx);
        let batch_started = Arc::clone(&batch_started);
        thread::spawn(move || {
            for _ in 0..32 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let env_json = Arc::clone(&env_json);
                let gate_rx = Arc::clone(&gate_rx);
                let batch_started = Arc::clone(&batch_started);
                thread::spawn(move || {
                    let Some(req) = MockHttpRequest::read(&mut stream) else {
                        return;
                    };
                    if req.is_ws_upgrade() {
                        let mut ws = req.accept_ws(stream);
                        while let Some(msg) = ws.next_json() {
                            let rid = msg["id"].as_str().unwrap_or("").to_owned();
                            match msg["tag"].as_str().unwrap_or("") {
                                "server.getConfig" => ws.try_exit_ok(&rid, json!({ "providers": [] })),
                                "orchestration.subscribeShell"
                                | "orchestration.subscribeThread" => {
                                    ws.chunk(&rid, json!([]));
                                }
                                _ => ws.try_exit_ok(&rid, json!({})),
                            }
                        }
                        return;
                    }
                    match req.path.as_str() {
                        path if path.starts_with("/api/orchestration/shell") => respond_ok(
                            &mut stream,
                            &json!({
                                "snapshotSequence": 1,
                                "projects": [mock_project_json("p-1", "r3", "/repo/r3", "2026-12-31T00:00:00Z")],
                                "threads": [],
                                "archivedThreads": []
                            }),
                        ),
                        path if path.starts_with("/api/orchestration/threads/")
                            && path.contains("/bounded") =>
                        {
                            let tid = path
                                .strip_prefix("/api/orchestration/threads/")
                                .and_then(|rest| rest.split('/').next())
                                .unwrap_or("unknown")
                                .to_owned();
                            if tid == "idle-0" {
                                batch_started.store(true, Ordering::SeqCst);
                                let _ = gate_rx
                                    .lock()
                                    .unwrap()
                                    .recv_timeout(Duration::from_secs(5));
                            }
                            respond_ok(
                                &mut stream,
                                &json!({
                                    "snapshotSequence": 5,
                                    "historyCursor": null,
                                    "hasMoreHistory": false,
                                    "projection": {
                                        "messages": [],
                                        "visibleTurnItems": [{
                                            "sourceItemId": format!("asst-{tid}"),
                                            "item": {
                                                "id": format!("asst-{tid}"),
                                                "type": "assistant_message",
                                                "status": "completed",
                                                "messageId": format!("msg-{tid}"),
                                                "text": format!("Takeaway for {tid}"),
                                                "updatedAt": "2026-12-31T01:00:00Z"
                                            }
                                        }]
                                    }
                                }),
                            );
                        }
                        path => respond_standard_bootstrap(&mut stream, path, &env_json, "ticket-iso", 1),
                    }
                });
            }
        })
    };

    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::Connect(ConnectConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        credential: "tok-iso".to_owned(),
        auth_mode: AuthMode::BearerToken,
        expected_environment_id: Some(env_id.to_owned()),
        require_https: false,
    }));

    let mut connected = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            if matches!(ev, ClientEvent::ShellLoaded(_)) {
                connected = true;
            }
        }
        connected
    });
    assert!(connected, "mock server must connect and deliver shell");

    // 1. Start a 5-thread idle prewarm batch (holds 5 entries in `in_flight_thread_http.all` while
    //    `idle-0` blocks on `gate_rx`), exceeding the old shared 4-slot cap.
    bridge.send(ClientCommand::PrefetchIdleThreadSnapshots(vec![
        "idle-0".to_owned(),
        "idle-1".to_owned(),
        "idle-2".to_owned(),
        "idle-3".to_owned(),
        "idle-4".to_owned(),
    ]));
    let wait_start = Instant::now();
    while !batch_started.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(batch_started.load(Ordering::SeqCst), "idle batch must be actively in flight");

    // 2. Simultaneously dispatch 4 direct Hub preview prefetches — NONE may be rejected with
    //    `ThreadPrefetchFailed`, and all 4 must complete even while `idle-0` is still blocked!
    let direct_ids = ["hub-1", "hub-2", "hub-3", "hub-4"];
    for tid in direct_ids {
        bridge.send(ClientCommand::PrefetchThreadSnapshot(tid.to_owned()));
    }

    let mut cached_direct: HashSet<String> = HashSet::new();
    let mut failed_direct: Vec<String> = Vec::new();
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            match ev {
                ClientEvent::IdleThreadSnapshotCached { thread_id, .. }
                    if direct_ids.contains(&thread_id.as_str()) =>
                {
                    cached_direct.insert(thread_id);
                }
                ClientEvent::ThreadPrefetchFailed(tid) if direct_ids.contains(&tid.as_str()) => {
                    failed_direct.push(tid);
                }
                _ => {}
            }
        }
        cached_direct.len() == direct_ids.len() || !failed_direct.is_empty()
    });
    let _ = gate_tx.send(());

    assert!(
        failed_direct.is_empty(),
        "direct Hub preview prefetches must not be rejected while idle batch prewarm is active: {failed_direct:?}"
    );
    assert_eq!(
        cached_direct.len(),
        direct_ids.len(),
        "all 4 direct Hub preview prefetches must complete while idle batch is blocked"
    );
    drop(bridge);
}

#[test]
fn background_launch_side_sub_closes_on_select_and_eviction_reloads_full_bounded_snapshot() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let side_sub_req_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let side_sub_req_ids_ws = Arc::clone(&side_sub_req_ids);
    let interrupted_req_ids = Arc::new(Mutex::new(Vec::<String>::new()));
    let interrupted_req_ids_ws = Arc::clone(&interrupted_req_ids);
    let bounded_hits_bg = Arc::new(AtomicUsize::new(0));
    let bounded_hits_bg_http = Arc::clone(&bounded_hits_bg);
    let subscribe_afters = Arc::new(Mutex::new(Vec::<(String, Option<u64>)>::new()));
    let subscribe_afters_ws = Arc::clone(&subscribe_afters);

    let (port, _handle) = spawn_mock_server(
        32,
        move |_, req, stream| {
            let mut ws = req.accept_ws(stream);
            while let Some(env) = ws.next_json() {
                match env["_tag"].as_str() {
                    Some("Interrupt") => {
                        if let Some(rid) = env["requestId"].as_str() {
                            interrupted_req_ids_ws.lock().unwrap().push(rid.to_owned());
                        }
                    }
                    Some("Request") => {
                        let id = env["id"].as_str().unwrap_or("").to_owned();
                        let tag = env["tag"].as_str().unwrap_or("");
                        match tag {
                            "orchestration.subscribeShell" => {
                                ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                            }
                            "orchestration.launchThread" => {
                                ws.exit_ok(
                                    &id,
                                    json!({
                                        "threadId": "thr-bg",
                                        "sequence": 10,
                                        "projection": {
                                            "messages": [],
                                            "visibleTurnItems": [{
                                                "sourceItemId": "u-bg-1",
                                                "item": {
                                                    "id": "u-bg-1",
                                                    "type": "user_message",
                                                    "status": "completed",
                                                    "messageId": "m-bg-1",
                                                    "text": "Inspect DoiT usage",
                                                    "updatedAt": "2027-01-01T19:51:10Z"
                                                }
                                            }]
                                        }
                                    }),
                                );
                            }
                            "orchestration.subscribeThread" => {
                                let tid = env["payload"]["threadId"].as_str().unwrap_or("").to_owned();
                                let after = env["payload"]["afterSequence"].as_u64();
                                subscribe_afters_ws.lock().unwrap().push((tid.clone(), after));
                                if tid == "thr-bg" && id.starts_with("sidethread-") {
                                    side_sub_req_ids_ws.lock().unwrap().push(id.clone());
                                    // Immediately emit a trailing empty checkpoint (seq 47) as if it
                                    // raced on the side stream.
                                    ws.chunk(
                                        &id,
                                        json!([{
                                            "kind": "event",
                                            "sequence": 47,
                                            "event": {
                                                "type": "turn-item.updated",
                                                "payload": {
                                                    "id": "chk-bg-1",
                                                    "type": "checkpoint",
                                                    "checkpointId": "cp-bg-1",
                                                    "scopeId": "root",
                                                    "turnCount": 1,
                                                    "files": []
                                                }
                                            }
                                        }]),
                                    );
                                } else {
                                    ws.chunk(&id, json!([{ "kind": "synchronized" }]));
                                }
                            }
                            _ => ws.exit_ok(&id, json!({})),
                        }
                    }
                    _ => {}
                }
            }
        },
        move |_, req, stream| match req.path.as_str() {
            "/.well-known/t3/environment" => respond_ok(
                stream,
                &mock_environment_json("env-bg", "Mock BG", "0.1.19", None),
            ),
            "/oauth/token" => respond_ok(
                stream,
                &mock_oauth_token_json(
                    "tok-bg",
                    "Bearer",
                    3600,
                    "orchestration:read orchestration:operate",
                ),
            ),
            "/api/auth/session" => respond_ok(
                stream,
                &json!({
                    "authenticated": true,
                    "sessionId": "sess-bg",
                    "sessionMethod": "bearer-token",
                    "scopes": ["orchestration:read", "orchestration:operate"],
                    "permissions": ["orchestration:read", "orchestration:operate"],
                    "expiresAt": "2027-01-03T00:00:00Z"
                }),
            ),
            "/api/auth/websocket-ticket/rpc" => respond_ok(
                stream,
                &json!({ "ticket": "ws-ticket-bg", "expiresAt": "2027-01-03T00:00:00Z" }),
            ),
            path if path.starts_with("/api/orchestration/shell") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 5,
                    "projects": [mock_project_json("p-1", "r3", "/tmp/r3", "2027-01-01T00:00:00Z")],
                    "threads": [
                        mock_thread_json("thr-main", "p-1", "Main", "2027-01-01T00:00:00Z", "2027-01-01T19:50:00Z", json!({}))
                    ],
                    "archivedThreads": []
                }),
            ),
            path if path.starts_with("/api/orchestration/threads/thr-main/bounded") => respond_ok(
                stream,
                &json!({
                    "snapshotSequence": 5,
                    "historyCursor": null,
                    "hasMoreHistory": false,
                    "projection": {
                        "messages": [],
                        "visibleTurnItems": [{
                            "sourceItemId": "u-main-1",
                            "item": {
                                "id": "u-main-1",
                                "type": "user_message",
                                "status": "completed",
                                "messageId": "m-main-1",
                                "text": "Main thread",
                                "updatedAt": "2027-01-01T19:50:00Z"
                            }
                        }]
                    }
                }),
            ),
            path if path.starts_with("/api/orchestration/threads/thr-bg/bounded") => {
                bounded_hits_bg_http.fetch_add(1, Ordering::SeqCst);
                respond_ok(
                    stream,
                    &json!({
                        "snapshotSequence": 47,
                        "historyCursor": null,
                        "hasMoreHistory": false,
                        "projection": {
                            "messages": [],
                            "visibleTurnItems": [
                                {
                                    "sourceItemId": "u-bg-1",
                                    "item": {
                                        "id": "u-bg-1",
                                        "type": "user_message",
                                        "status": "completed",
                                        "messageId": "m-bg-1",
                                        "text": "Inspect DoiT usage",
                                        "updatedAt": "2027-01-01T19:51:10Z"
                                    }
                                },
                                {
                                    "sourceItemId": "a-bg-1",
                                    "item": {
                                        "id": "a-bg-1",
                                        "type": "assistant_message",
                                        "status": "completed",
                                        "messageId": "ma-bg-1",
                                        "text": "Full DoiT analysis",
                                        "updatedAt": "2027-01-01T19:58:31Z"
                                    }
                                },
                                {
                                    "sourceItemId": "chk-bg-1",
                                    "item": {
                                        "id": "chk-bg-1",
                                        "type": "checkpoint",
                                        "checkpointId": "cp-bg-1",
                                        "scopeId": "root",
                                        "turnCount": 1,
                                        "files": []
                                    }
                                }
                            ]
                        }
                    }),
                )
            }
            path => respond_json(stream, "404 Not Found", &json!({ "error": path })),
        },
    );

    let bridge = connect_bridge(ConnectConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        credential: "PAIR-BG".to_owned(),
        auth_mode: AuthMode::PairingCode,
        expected_environment_id: Some("env-bg".to_owned()),
        require_https: false,
    });

    let mut app = crate::app::AppState::new(false);
    let mut connected = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        connected = app.connection.is_live() && app.timelines.contains_key("thr-main");
        connected
    });
    assert!(connected, "mock worker must connect and hydrate thr-main");

    // 1. Background launch opens a `sidethread-*` subscription and atomically records seq 10.
    app.threads.push(crate::protocol::ThreadShell {
        id: "thr-bg".to_owned(),
        project_id: "p-1".to_owned(),
        title: "DoiT usage inspection".to_owned(),
        status: "completed".to_owned(),
        ..crate::protocol::ThreadShell::default()
    });
    app.background_launched_threads.insert("thr-bg".to_owned());
    bridge.send(ClientCommand::LaunchThread(Box::new(LaunchThreadRequest {
        thread_id: Some("thr-bg".to_owned()),
        reuse_existing_thread: false,
        project_id: "p-1".to_owned(),
        title: "DoiT usage inspection".to_owned(),
        generate_title: false,
        model_selection: crate::protocol::ModelSelection::default(),
        runtime_mode: "full-access".to_owned(),
        interaction_mode: "default".to_owned(),
        use_worktree: false,
        worktree_base_ref: None,
        group: None,
        initial_prompt: Some("Inspect DoiT usage".to_owned()),
        initial_message_id: Some("m-bg-1".to_owned()),
        attachments: Vec::new(),
        context_threads: Vec::new(),
        link_pr: None,
        background: true,
    })));
    let mut side_opened = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        side_opened = !side_sub_req_ids.lock().unwrap().is_empty()
            && app.thread_sequences.get("thr-bg") == Some(&47)
            && app.background_side_sub_threads.contains("thr-bg");
        side_opened
    });
    assert!(side_opened, "background launch should open side sub and apply live event while hydrated");
    let bg_side_req_id = side_sub_req_ids.lock().unwrap()[0].clone();

    // 2. Selecting `thr-bg` promotes it to the primary thread stream and MUST interrupt the
    //    duplicate background `sidethread-*` subscription on the server.
    app.selected_thread = Some("thr-bg".to_owned());
    bridge.send(ClientCommand::SelectThreadWithCursor {
        thread_id: "thr-bg".to_owned(),
        after_sequence: Some(47),
    });
    let mut interrupted = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        interrupted = interrupted_req_ids
            .lock()
            .unwrap()
            .iter()
            .any(|rid| rid == &bg_side_req_id);
        interrupted
    });
    assert!(
        interrupted,
        "selecting a background-launched thread must interrupt its duplicate side stream {bg_side_req_id}; interrupted={:?}",
        interrupted_req_ids.lock().unwrap()
    );

    // 3. Switch back to `thr-main` and evict `thr-bg`. Even if a late empty checkpoint arrives
    //    before eviction settles, reopening `thr-bg` must fetch `/bounded` and restore all 3 items.
    app.selected_thread = Some("thr-main".to_owned());
    let mut tx = rune::Tx::default();
    let _ = app.handle_memory_warning(&mut tx);
    assert!(!app.timelines.contains_key("thr-bg"));
    assert!(!app.thread_sequences.contains_key("thr-bg"));

    app.apply_event(ClientEvent::ThreadSequenceUpdated {
        thread_id: "thr-bg".to_owned(),
        sequence: 48,
    });
    app.apply_event(ClientEvent::ThreadItemUpserted {
        thread_id: "thr-bg".to_owned(),
        item: Box::new(crate::protocol::TimelineItem::Checkpoint {
            id: "chk-bg-late".to_owned(),
            checkpoint_id: "cp-bg-late".to_owned(),
            scope_id: "root".to_owned(),
            turn_count: 1,
            files_count: 0,
        }),
        run_id: Some("run-1".to_owned()),
    });
    assert!(!app.timelines.contains_key("thr-bg"));
    assert!(!app.thread_sequences.contains_key("thr-bg"));

    let hits_before = bounded_hits_bg.load(Ordering::SeqCst);
    app.selected_thread = Some("thr-bg".to_owned());
    app.loading_threads.insert("thr-bg".to_owned());
    bridge.send(ClientCommand::SelectThread("thr-bg".to_owned()));
    let mut restored = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            app.apply_event(ev);
        }
        restored = app.timelines.get("thr-bg").is_some_and(|tl| tl.len() == 3)
            && !app.loading_threads.contains("thr-bg");
        restored
    });
    assert!(
        restored,
        "reopening evicted thr-bg must restore full 3-item timeline via /bounded, got {:?}",
        app.timelines.get("thr-bg")
    );
    assert!(bounded_hits_bg.load(Ordering::SeqCst) > hits_before);
    let bg_afters: Vec<Option<u64>> = subscribe_afters
        .lock()
        .unwrap()
        .iter()
        .filter(|(tid, _)| tid == "thr-bg")
        .map(|(_, after)| *after)
        .collect();
    assert!(
        !bg_afters.contains(&Some(48)),
        "evicted thread must never subscribe with late poisoned cursor 48: {bg_afters:?}"
    );
    drop(bridge);
}

#[test]
fn hover_and_click_promote_thread_queued_behind_slow_idle_batch() {
    let env_id = "env-prefetch-promote";
    let env_json = Arc::new(mock_environment_json(env_id, "Slow Host", "0.3.0", None));
    let (gate_tx, gate_rx) = mpsc::channel::<()>();
    let gate_rx = Arc::new(Mutex::new(gate_rx));
    let batch_started = Arc::new(AtomicBool::new(false));
    let hit_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind promote prefetch test server");
    let port = listener.local_addr().unwrap().port();
    let _server = {
        let env_json = Arc::clone(&env_json);
        let gate_rx = Arc::clone(&gate_rx);
        let batch_started = Arc::clone(&batch_started);
        let hit_counts = Arc::clone(&hit_counts);
        thread::spawn(move || {
            for _ in 0..32 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let env_json = Arc::clone(&env_json);
                let gate_rx = Arc::clone(&gate_rx);
                let batch_started = Arc::clone(&batch_started);
                let hit_counts = Arc::clone(&hit_counts);
                thread::spawn(move || {
                    let Some(req) = MockHttpRequest::read(&mut stream) else {
                        return;
                    };
                    if req.is_ws_upgrade() {
                        let mut ws = req.accept_ws(stream);
                        while let Some(msg) = ws.next_json() {
                            let rid = msg["id"].as_str().unwrap_or("").to_owned();
                            match msg["tag"].as_str().unwrap_or("") {
                                "server.getConfig" => ws.try_exit_ok(&rid, json!({ "providers": [] })),
                                "orchestration.subscribeShell"
                                | "orchestration.subscribeThread" => {
                                    ws.chunk(&rid, json!([]));
                                }
                                _ => ws.try_exit_ok(&rid, json!({})),
                            }
                        }
                        return;
                    }
                    match req.path.as_str() {
                        path if path.starts_with("/api/orchestration/shell") => respond_ok(
                            &mut stream,
                            &json!({
                                "snapshotSequence": 1,
                                "projects": [mock_project_json("p-1", "r3", "/repo/r3", "2026-12-31T00:00:00Z")],
                                "threads": [],
                                "archivedThreads": []
                            }),
                        ),
                        path if path.starts_with("/api/orchestration/threads/")
                            && path.contains("/bounded") =>
                        {
                            let tid = path
                                .strip_prefix("/api/orchestration/threads/")
                                .and_then(|rest| rest.split('/').next())
                                .unwrap_or("unknown")
                                .to_owned();
                            *hit_counts.lock().unwrap().entry(tid.clone()).or_insert(0) += 1;
                            if tid == "idle-0" {
                                batch_started.store(true, Ordering::SeqCst);
                                let _ = gate_rx
                                    .lock()
                                    .unwrap()
                                    .recv_timeout(Duration::from_secs(5));
                            }
                            respond_ok(
                                &mut stream,
                                &json!({
                                    "snapshotSequence": 9,
                                    "historyCursor": null,
                                    "hasMoreHistory": false,
                                    "projection": {
                                        "messages": [],
                                        "visibleTurnItems": [{
                                            "sourceItemId": format!("asst-{tid}"),
                                            "item": {
                                                "id": format!("asst-{tid}"),
                                                "type": "assistant_message",
                                                "status": "completed",
                                                "messageId": format!("msg-{tid}"),
                                                "text": format!("Body for {tid}"),
                                                "updatedAt": "2026-12-31T01:00:00Z"
                                            }
                                        }]
                                    }
                                }),
                            );
                        }
                        path => respond_standard_bootstrap(&mut stream, path, &env_json, "ticket-pro", 1),
                    }
                });
            }
        })
    };

    let bridge = ServerBridge::spawn();
    bridge.send(ClientCommand::Connect(ConnectConfig {
        base_url: format!("http://127.0.0.1:{port}"),
        credential: "tok-pro".to_owned(),
        auth_mode: AuthMode::BearerToken,
        expected_environment_id: Some(env_id.to_owned()),
        require_https: false,
    }));

    let mut connected = false;
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            if matches!(ev, ClientEvent::ShellLoaded(_)) {
                connected = true;
            }
        }
        connected
    });
    assert!(connected);

    // Queue a 5-thread serial prewarm batch while `idle-0` blocks on the slow host.
    bridge.send(ClientCommand::PrefetchIdleThreadSnapshots(vec![
        "idle-0".to_owned(),
        "idle-1".to_owned(),
        "idle-2".to_owned(),
        "idle-3".to_owned(),
        "idle-4".to_owned(),
    ]));
    let wait_start = Instant::now();
    while !batch_started.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(3) {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(batch_started.load(Ordering::SeqCst));

    // Hover `idle-4` and click `idle-3` while `idle-0` is STILL blocked — both must bypass the
    // serial queue immediately without waiting behind `idle-0..idle-2`!
    bridge.send(ClientCommand::PrefetchThreadSnapshot("idle-4".to_owned()));
    bridge.send(ClientCommand::SelectThread("idle-3".to_owned()));

    let mut cached: HashSet<String> = HashSet::new();
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            if let ClientEvent::IdleThreadSnapshotCached { thread_id, .. } = ev {
                cached.insert(thread_id);
            }
        }
        cached.contains("idle-3") && cached.contains("idle-4")
    });
    assert!(
        cached.contains("idle-3") && cached.contains("idle-4"),
        "hover and click must promote queued idle-batch threads immediately: {cached:?}"
    );

    // Release `idle-0`; remaining queued items finish once without re-fetching promoted threads.
    let _ = gate_tx.send(());
    poll_bridge_until(&bridge, Duration::from_secs(5), Duration::from_millis(10), |evs| {
        for ev in evs {
            if let ClientEvent::IdleThreadSnapshotCached { thread_id, .. } = ev {
                cached.insert(thread_id);
            }
        }
        cached.len() == 5
    });
    assert_eq!(cached.len(), 5, "all 5 batch threads must finish cleanly: {cached:?}");
    let counts = hit_counts.lock().unwrap();
    assert_eq!(counts.get("idle-3"), Some(&1), "promoted idle-3 must not be fetched twice");
    assert_eq!(counts.get("idle-4"), Some(&1), "promoted idle-4 must not be fetched twice");
    drop(bridge);
}

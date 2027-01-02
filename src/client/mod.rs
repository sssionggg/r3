#![forbid(unsafe_code)]

mod awaited;
mod browser_files;
mod browser_stream;
mod dispatch;
mod file_save;
mod http;
mod outbox;
mod types;
mod worker;
#[cfg(test)]
mod tests;

pub use browser_stream::{BrowserWatch, PageEvent};
pub use http::{SocketWakeSender, normalize_base_url, parse_pairing_url, socket_wake_pair};
pub use types::*;
pub(crate) use worker::build_launch_workspace_strategy;

use std::collections::{HashMap, HashSet};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};
use uuid::Uuid;

use crate::protocol::{
    DiffScope, ModelSelection, PullRequestRefresh, QueuedRunItem, ResolvedThreadPr, RpcInterruptEnvelope, RpcRequestEnvelope,
    RunStops, SocketFrameAssembler, ThreadActivity, ThreadProjection, UsageWindowBounds, VcsStatus,
    VcsStatusFeed,
    extract_queued_runs_and_active, extract_steered_message_ids, extract_timeline_with_runs,
    is_byte_windowed_stream, server_config_snapshot_digest,
};
use crate::t3_connect::{DpopKeyPair, PersistedCloudAccount, T3ConnectConfig, TokenDeadline};

use self::browser_stream::{BrowserStream, Login};
use self::http::{UpgradedTransport, set_nonblocking, set_read_timeout};
use self::outbox::Outbox;
use self::worker::worker_loop;

pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;

pub struct ServerBridge {
    cmd_tx: Option<mpsc::Sender<ClientCommand>>,
    wake_tx: Option<SocketWakeSender>,
    event_rx: mpsc::Receiver<ClientEvent>,
    waker: Arc<Mutex<Option<WakeCallback>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl ServerBridge {
    /// A bridge for the server that is open in the app.
    pub fn spawn() -> Self {
        Self::spawn_with_mode(false, false)
    }

    /// A full bridge for a simultaneously connected background environment: subscribes to config,
    /// shell, PR refreshes, terminals, and browser, while skipping initial thread preload and using
    /// a relaxed idle socket read timeout until focused.
    #[cfg(not(test))]
    pub fn spawn_background() -> Self {
        Self::spawn_with_mode(false, true)
    }

    #[cfg(test)]
    pub fn follow_threads() -> Self {
        Self::spawn_with_mode(true, false)
    }

    fn spawn_with_mode(only_threads: bool, background: bool) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<ClientCommand>();
        let (event_tx, event_rx) = mpsc::channel::<ClientEvent>();
        let (wake_tx, wake_rx) = socket_wake_pair();
        let worker_wake_tx = wake_tx.clone();
        let waker: Arc<Mutex<Option<WakeCallback>>> = Arc::new(Mutex::new(None));
        let worker_waker = Arc::clone(&waker);

        let sink = EventSink {
            only_threads,
            background,
            ..EventSink::new(event_tx, worker_waker)
        };

        let worker = thread::Builder::new()
            .name("t3-rune-net".to_owned())
            .spawn(move || worker_loop(cmd_rx, worker_wake_tx, wake_rx, sink))
            .expect("spawn t3-rune-net worker");

        Self {
            cmd_tx: Some(cmd_tx),
            wake_tx: Some(wake_tx),
            event_rx,
            waker,
            worker: Some(worker),
        }
    }

    /// A bridge to nowhere, and the commands put on it, so a test can see what the app would send.
    #[cfg(test)]
    pub fn recording() -> (Self, mpsc::Receiver<ClientCommand>) {
        let (bridge, commands, _) = Self::recording_and_answering();
        (bridge, commands)
    }

    /// [`ServerBridge::recording`], with a way to say what the server answers.
    #[cfg(test)]
    pub fn recording_and_answering()
    -> (Self, mpsc::Receiver<ClientCommand>, mpsc::Sender<ClientEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let bridge = Self {
            cmd_tx: Some(cmd_tx),
            wake_tx: None,
            event_rx,
            waker: Arc::new(Mutex::new(None)),
            worker: None,
        };
        (bridge, cmd_rx, event_tx)
    }

    pub fn set_waker(&self, f: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(Arc::new(f));
        }
    }

    pub fn send(&self, cmd: ClientCommand) {
        self.try_send(cmd);
    }

    pub fn try_send(&self, cmd: ClientCommand) -> bool {
        let sent = self.cmd_tx.as_ref().is_some_and(|tx| tx.send(cmd).is_ok());
        if sent && let Some(wake) = self.wake_tx.as_ref() {
            wake.wake();
        }
        sent
    }

    pub fn drain(&self) -> Vec<ClientEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    /// Lets go of the server without waiting for the worker, which may be in the middle of a
    /// request.
    pub fn retire(self) {
        thread::spawn(move || drop(self));
    }
}

impl Drop for ServerBridge {
    fn drop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(ClientCommand::StopLocalServer);
            drop(tx);
        }
        if let Some(wake) = self.wake_tx.take() {
            wake.wake();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum PendingRpc {
    RuntimeResponse(RuntimeKey),
    ServerGetConfig,
    RefreshProviderWorkspaceSnapshot {
        environment_id: String,
        instance_id: String,
        cwd: String,
        fresh: bool,
        token: u64,
    },
    ServerProbe {
        requested_at_ms: i64,
    },
    ArchivedThreads,
    OlderSettledThreads {
        limit: usize,
    },
    SearchThread {
        request_id: u64,
        thread_id: String,
        query: String,
    },
    LaunchThread {
        requested_thread_id: Option<String>,
        link_pr: Option<Box<ResolvedThreadPr>>,
        background: bool,
    },
    SendMessage {
        thread_id: String,
        message_id: String,
        draft: Box<MessageDraft>,
    },
    EditQueuedRun {
        thread_id: String,
        previous: Box<QueuedRunItem>,
        draft: Box<MessageDraft>,
    },
    ChangeQueue {
        thread_id: String,
        change: Box<QueueChange>,
    },
    ForkThread {
        source_thread_id: String,
        target_thread_id: String,
        select_after: bool,
        for_pr: Option<Box<ResolvedThreadPr>>,
        worktree_on_first_send: bool,
        prefill: Option<String>,
    },
    ForkSideChat {
        source_thread_id: String,
        target_thread_id: String,
        title: String,
        initial_prompt: Option<String>,
        from_composer: bool,
        model_selection: Option<Box<ModelSelection>>,
        runtime_mode: Option<String>,
    },
    GetTurnItem { item_id: String },
    ForceStop { thread_id: String },
    ThreadChange { command_id: String },
    RegenerateThreadTitle {
        thread_id: String,
        command_id: String,
    },
    GetThreadDiff { thread_id: String },
    ScopedDiff { thread_id: String, scope: DiffScope },
    BranchCommits { cwd: String },
    ReviewDiffPreview {
        thread_id: String,
        fallback_turn_count: u32,
    },
    ListProjectEntries {
        cwd: String,
        directory_path: Option<String>,
    },
    ReadProjectFile {
        cwd: String,
        relative_path: String,
    },
    /// Reads the file a save would replace.
    CheckProjectFile(FileSave),
    WriteProjectFile(FileSave),
    SearchProjectEntries { cwd: String, query: String },
    SearchProjectContents {
        cwd: String,
        query: String,
    },
    RefreshVcsStatus {
        cwd: String,
    },
    ListVcsRefs {
        cwd: String,
    },
    CreateWorktreeAhead {
        cwd: String,
        ref_name: String,
        start_from_origin: bool,
    },
    BrowserTabs { thread_id: String },
    OpenBrowserTab { thread_id: String },
    VcsMutated {
        cwd: String,
        /// What to say when it worked.
        message: String,
        /// The branch it made before it failed.
        left_on: Option<String>,
    },
    EnsureScratchProject {
        request_id: String,
    },
    ProjectCreated {
        project_id: String,
        title: String,
        workspace_root: String,
    },
    DiscoverSourceControl,
    BrowseFilesystem {
        request_id: u64,
    },
    CreateNewProject {
        request_id: u64,
        name: String,
        publish_provider: Option<String>,
        publish_owner: Option<String>,
    },
    PublishSourceControlRepository {
        provider: String,
    },
    LookupSourceControlRepository {
        request_id: u64,
        provider: String,
    },
    StartProjectClone {
        request_id: u64,
    },
    GuestShareCreated { thread_id: String },
    CloseGuestShare { thread_id: String },
    ListGuestShares,
    MoveThreadWorkspace {
        thread_id: String,
        destination_label: String,
    },
    ThreadHandoffOptions {
        thread_id: String,
    },
    StartThreadHandoff {
        thread_id: String,
    },
    CancelThreadHandoff {
        thread_id: String,
    },
    AdoptThreadHandoff {
        thread_id: String,
    },
    UpdateServerSettings {
        notice: Option<String>,
    },
    UpdateProvider {
        instance_id: String,
    },
    ProviderAuthStart {
        instance_id: String,
    },
    ProviderAuthCancel {
        instance_id: String,
    },
    ProviderAuthLogout {
        instance_id: String,
    },
    CheckServerRelease {
        spec: String,
    },
    UpdateServer {
        target_version: String,
    },
    RunStorageCleanup,
    DatabaseStorage,
    ReclaimDatabaseSpace,
    LoadAgentTools {
        thread_id: String,
    },
    SetThreadToolOverrides {
        thread_id: String,
    },
    PeerLinks,
    LinkPeerEnvironment { request_id: u64 },
    UnlinkPeerEnvironment { environment_id: String },
    PullRequests {
        state: String,
        project_id: Option<String>,
        project_ids: Vec<String>,
        limit: usize,
        page: u8,
        merge: bool,
        refresh_epoch: u64,
    },
    PullRequestInvalidate {
        detail_only_key: Option<String>,
    },
    PullRequestDetail { key: String },
    PullRequestChecks { key: String },
    PullRequestStack { key: String },
    PullRequestPreview { key: String },
    PullRequestSummary { key: String },
    PullRequestActivity { key: String },
    PullRequestAction {
        key: String,
        message: String,
        /// The number of the pull request a merge is for. What came of it is in the answer.
        merges: Option<u64>,
    },
    PullRequestFilesViewed {
        key: String,
        head_generation: u64,
    },
    SetPullRequestFilesViewed {
        key: String,
        head_generation: u64,
        files: Vec<(String, bool)>,
    },
    PullRequestReviewGuide {
        key: String,
        head_generation: u64,
    },
    PullRequestArtifacts {
        key: String,
        page: u32,
        head_generation: u64,
    },
    SearchThreads {
        query: String,
        origin: ThreadSearchOrigin,
    },
    Issues {
        merge: bool,
        refresh_epoch: u64,
    },
    IssueDetail { key: String, generation: u64 },
    IssueAction { key: String, notice: String },
    IssueLinkedThreads { key: String },
    ThreadIssueLink { thread_id: String, linked: bool },
    UsageSummary {
        recap_id: Option<uuid::Uuid>,
        bounds: Box<UsageWindowBounds>,
    },
    StatusBarUsage,
    ProviderLimits,
    WrappedHistory,
    HostResources,
    SaveScheduledTask,
    RunScheduledTask {
        id: String,
    },
    RotateScheduledTaskWebhookToken {
        id: String,
    },
    ListScheduledTaskWebhookDeliveries {
        id: String,
    },
    GetScheduledTaskWebhookDelivery {
        id: String,
        delivery_id: String,
    },
    AnswerWorkflowQuestion {
        run_id: String,
        name: String,
    },
    LoadWorkflowDefinitions,
    SaveWorkflowDefinition {
        name: String,
    },
    DeleteWorkflowDefinition {
        name: String,
    },
    CreateAttachmentUploadUrl {
        local_id: String,
        mime_type: String,
        bytes: Arc<[u8]>,
    },
    CreateAssetUrl {
        cache_key: String,
    },
    CreateAssetHtmlUrl {
        attachment_id: String,
    },
    /// Best-effort command whose failure (e.g. unsupported on an older server) is silently ignored.
    SilentCommand,
    Toast(String),
}

#[derive(Clone, Debug)]
pub(super) struct T3ConnectSessionContext {
    pub(super) config: T3ConnectConfig,
    pub(super) account: PersistedCloudAccount,
    pub(super) environment_id: String,
    pub(super) label: String,
    pub(super) expires_at: TokenDeadline,
}

#[derive(Clone, Debug)]
pub(super) enum SessionAuth {
    None,
    Bearer(String),
    Dpop {
        access_token: String,
        key_pair: Arc<DpopKeyPair>,
        connect: Box<T3ConnectSessionContext>,
    },
}

pub(super) struct Session {
    pub(super) base_url: String,
    pub(super) ws_base_url: Option<String>,
    pub(super) environment_id: String,
    pub(super) peer_link_pairing_codes: bool,
    pub(super) connection_method: &'static str,
    pub(super) routes: Vec<ConnectRouteTarget>,
    pub(super) active_route_id: Option<String>,
    pub(super) refused_route_ids: Vec<String>,
    pub(super) asset_download_gen: Arc<AtomicU64>,
    pub(super) auth: SessionAuth,
    pub(super) agent: ureq::Agent,
    pub(super) ws: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
    /// Only the list of threads is followed.
    pub(super) only_threads: bool,
    /// Full session currently running in the background (unfocused environment).
    pub(super) background: bool,
    pub(super) next_req_id: u64,
    pub(super) config_sub_id: Option<String>,
    pub(super) config_sub_can_fallback_deltas: bool,
    pub(super) config_received_initial: bool,
    pub(super) wire_config_json: Option<Value>,
    pub(super) shell_thread_families: bool,
    pub(super) shell_older_settled: bool,
    pub(super) effective_ack_window: usize,
    pub(super) byte_windowed_reqs: HashSet<String>,
    pub(super) acked_chunks_by_req: HashMap<String, usize>,
    pub(super) frame_assembler: SocketFrameAssembler,
    pub(super) thread_sequences: HashMap<String, u64>,
    pub(super) shell_sub_id: Option<String>,
    pub(super) thread_sub_id: Option<String>,
    pub(super) subscribed_thread_id: Option<String>,
    /// Active secondary subscriptions for open Side Chat right-panel tabs (`req_id -> thread_id`).
    pub(super) side_thread_subs: HashMap<String, String>,
    /// Side chat thread IDs the UI currently has open; kept across temporary WS disconnects
    /// so every open side chat reloads & resubscribes automatically on reconnect.
    pub(super) desired_side_threads: HashSet<String>,
    /// Subset of `desired_side_threads` opened implicitly by a background `launchThread`
    /// (rather than an explicit right-panel / popout / Master `SubscribeSideThread`).
    /// Promoted out when explicitly subscribed, and closed when opened as the main thread.
    pub(super) background_launch_side_threads: HashSet<String>,
    /// The commands whose output is on screen, by item.
    pub(super) watched_commands: HashMap<String, WatchedCommand>,
    pub(super) terminal_sub_id: Option<String>,
    pub(super) terminal_target: Option<(String, String)>,
    pub(super) last_terminal_attach: Option<TerminalAttach>,
    /// The list of all threads' terminals.
    pub(super) terminals_sub_id: Option<String>,
    /// Whether the server runs a browser.
    pub(super) has_browser: bool,
    /// The changes to all threads' browser tabs.
    pub(super) browser_tabs_sub_id: Option<String>,
    pub(super) local_sites_sub_id: Option<String>,
    /// Kept across a lost connection, like [`WatchedCommand`].
    pub(super) watches_local_sites: bool,
    /// The page on screen.
    browser_stream: Option<BrowserStream>,
    pub(super) auth_access_sub_id: Option<String>,
    pub(super) workflows_sub_id: Option<String>,
    pub(super) scheduled_tasks_sub_id: Option<String>,
    pub(super) worktree_setup_sub_id: Option<String>,
    pub(super) worktree_setup_thread_id: Option<String>,
    pub(super) prompt_suggestion_sub_id: Option<String>,
    pub(super) prompt_suggestion_thread_id: Option<String>,
    /// Active `provider.auth.subscribe` streams keyed by provider `instance_id` -> stream `req_id`.
    pub(super) provider_auth_subs: HashMap<String, String>,
    /// The repository on screen.
    pub(super) watched_repo: Option<WatchedRepo>,
    pub(super) pr_refresh_sub_id: Option<String>,
    pub(super) last_pr_refresh: Option<PullRequestRefresh>,
    pub(super) pending_rpcs: HashMap<String, PendingRpc>,
    /// Canonical read-dedupe key (`"<method>\0<json>"`) -> primary in-flight `req_id`.
    pub(super) in_flight_read_keys: HashMap<String, String>,
    /// Additional waiters coalesced onto an identical in-flight read `req_id`.
    pub(super) coalesced_reads: HashMap<String, Vec<PendingRpc>>,
    outbox: Outbox,
    /// Stream request IDs that we intentionally interrupted; their subsequent Failure(Interrupt) Exit is expected.
    pub(super) interrupted_req_ids: HashSet<String>,
    pub(super) queued_run_ids: HashSet<String>,
    pub(super) shell_sequence: u64,
    /// Server run's event log id for `shell_sequence` (omitted by older servers).
    pub(super) shell_event_log_id: Option<String>,
    /// Repository identity digest of the HTTP shell snapshot at `(snapshot_sequence, digest)`.
    pub(super) shell_project_identities: Option<(u64, String)>,
    /// Whether the current `shell_sub_id` stream has yielded its initial `snapshot` or `synchronized`.
    pub(super) shell_received_initial: bool,
    /// Prevents a tight resubscribe loop if the server repeatedly ends `subscribeShell` unexpectedly.
    pub(super) shell_resub_attempted: bool,
    /// Set by `handle_shell_stream_item` on `snapshot-required` so the worker spawns an async HTTP fetch.
    pub(super) needs_shell_http_refresh: bool,
    /// True while a background `snapshot-required` HTTP shell reload is in flight.
    pub(super) shell_http_in_flight: bool,
    pub(super) last_inbound_at: Instant,
    pub(super) last_activity_at: Instant,
    pub(super) ws_read_timeout: Duration,
    pub(super) ws_nonblocking: bool,
    pub(super) first_ping_sent_at: Option<Instant>,
    pub(super) last_ping_sent_at: Option<Instant>,
    pub(super) wake_probe_deadline: Option<Instant>,
    pub(super) reconnect_at: Option<Instant>,
    pub(super) reconnect_attempts: u32,
    pub(super) renewal_retry_at: Option<Instant>,
    pub(super) renewal_attempts: u32,
}

/// Kept across a lost connection, so that the output goes on after it.
pub(super) struct WatchedCommand {
    thread_id: String,
    /// `None` while there is no connection to ask on.
    req_id: Option<String>,
}

/// Kept across a lost connection, like [`WatchedCommand`].
pub(super) struct WatchedRepo {
    pub(super) cwd: String,
    req_id: Option<String>,
    pub(super) feed: VcsStatusFeed,
}

#[derive(Clone, Copy)]
enum SubSlot {
    Config,
    Shell,
    Thread,
    Terminal,
    Terminals,
    BrowserTabs,
    LocalSites,
    AuthAccess,
    Workflows,
    ScheduledTasks,
    WorktreeSetup,
    PromptSuggestion,
    PullRequestRefreshes,
}

fn thread_subscribe_payload(thread_id: &str, after_sequence: Option<u64>) -> Value {
    let mut payload = json!({
        "threadId": thread_id,
        "acceptTextDeltas": true,
        "acceptBoundedSnapshot": true,
        "acceptCompactTurnItems": true,
        "acceptPrunedOffWindowMessages": true,
    });
    if let Some(seq) = after_sequence {
        payload["afterSequence"] = json!(seq);
    }
    payload
}

impl Session {
    pub(super) fn next_id(&mut self, prefix: &str) -> String {
        self.next_req_id += 1;
        format!("{prefix}-{}", self.next_req_id)
    }

    #[cfg(unix)]
    pub(super) fn outbox_is_empty(&self) -> bool {
        self.outbox.is_empty()
    }

    pub(super) fn ensure_blocking_ws(&mut self) {
        if self.ws_nonblocking
            && let Some(ws) = self.ws.as_ref()
        {
            set_nonblocking(ws, false);
            self.ws_nonblocking = false;
        }
    }

    #[cfg(unix)]
    pub(super) fn ensure_nonblocking_ws(&mut self) {
        if !self.ws_nonblocking
            && let Some(ws) = self.ws.as_ref()
        {
            set_nonblocking(ws, true);
            self.ws_nonblocking = true;
        }
    }

    pub(super) fn send_ws_json(&mut self, value: &impl serde::Serialize) -> Result<(), String> {
        self.note_ws_activity();
        self.ensure_blocking_ws();
        let Some(ws) = self.ws.as_mut() else {
            return Err("WebSocket is not connected".to_owned());
        };
        let payload = serde_json::to_string(value).map_err(|e| e.to_string())?;
        ws.send(Message::Text(payload.into()))
            .map_err(|e| format!("WS send failed: {e}"))
    }

    pub(super) fn reset_ws_transport_state(&mut self) {
        self.fail_awaited();
        self.drain_orphaned_rpcs();
        self.in_flight_read_keys.clear();
        self.coalesced_reads.clear();
        self.frame_assembler.reset();
        self.byte_windowed_reqs.clear();
        self.acked_chunks_by_req.clear();
        self.interrupted_req_ids.clear();
        self.queued_run_ids.clear();
        self.config_sub_id = None;
        // A stream of the lost socket can't be interrupted on the next one.
        self.browser_tabs_sub_id = None;
        self.local_sites_sub_id = None;
        self.config_received_initial = false;
        self.shell_received_initial = false;
        self.shell_resub_attempted = false;
        self.needs_shell_http_refresh = false;
        let now = Instant::now();
        self.last_inbound_at = now;
        self.last_activity_at = now;
        self.ws_read_timeout = if self.only_threads {
            Duration::from_millis(100)
        } else if self.background {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(5)
        };
        self.ws_nonblocking = false;
        self.first_ping_sent_at = None;
        self.last_ping_sent_at = None;
        self.wake_probe_deadline = None;
    }

    pub(super) fn note_ws_activity(&mut self) {
        self.last_activity_at = Instant::now();
        if !self.only_threads
            && !self.background
            && self.ws_read_timeout != Duration::from_millis(5)
            && let Some(ws) = self.ws.as_ref()
        {
            set_read_timeout(ws, Duration::from_millis(5));
            self.ws_read_timeout = Duration::from_millis(5);
        }
    }

    pub(super) fn set_background_mode(&mut self, background: bool) {
        self.background = background;
        let desired = if self.only_threads {
            Duration::from_millis(100)
        } else if background {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(5)
        };
        if self.ws_read_timeout != desired
            && let Some(ws) = self.ws.as_ref()
        {
            set_read_timeout(ws, desired);
            self.ws_read_timeout = desired;
        }
    }

    /// Relaxes the blocking socket read timeout while idle so the worker loop stops waking at
    /// 200 Hz when no frames or commands are moving, while snapping back to 5 ms on activity.
    #[cfg(not(unix))]
    pub(super) fn tune_idle_read_timeout(&mut self, now: Instant) {
        if self.only_threads {
            return;
        }
        let idle = now.saturating_duration_since(self.last_activity_at);
        let desired = if idle >= Duration::from_secs(2) {
            Duration::from_millis(50)
        } else if idle >= Duration::from_millis(500) {
            Duration::from_millis(20)
        } else {
            Duration::from_millis(5)
        };
        if desired != self.ws_read_timeout
            && let Some(ws) = self.ws.as_ref()
        {
            set_read_timeout(ws, desired);
            self.ws_read_timeout = desired;
        }
    }

    pub(super) fn note_inbound_frame(&mut self) {
        let now = Instant::now();
        self.last_inbound_at = now;
        self.note_ws_activity();
        self.first_ping_sent_at = None;
        self.last_ping_sent_at = None;
    }

    /// Batches Effect RPC stream `Ack` frames according to the negotiated `effective_ack_window`
    /// while keeping byte-windowed terminal streams strictly 1-for-1 (matches `rpc/session.ts`).
    pub(super) fn should_send_ack(&mut self, req_id: &str) -> bool {
        if self.byte_windowed_reqs.contains(req_id) || self.effective_ack_window <= 1 {
            return true;
        }
        let count = self
            .acked_chunks_by_req
            .entry(req_id.to_owned())
            .or_insert(0);
        *count += 1;
        if *count >= self.effective_ack_window {
            *count = 0;
            true
        } else {
            false
        }
    }

    pub(super) fn clear_stream_tracking(&mut self, req_id: &str) {
        self.byte_windowed_reqs.remove(req_id);
        self.acked_chunks_by_req.remove(req_id);
    }

    pub(super) fn call_rpc(
        &mut self,
        prefix: &str,
        method: &str,
        payload: Value,
        pending: Option<PendingRpc>,
    ) -> Result<String, String> {
        let req_id = self.next_id(prefix);
        if is_byte_windowed_stream(method) {
            self.byte_windowed_reqs.insert(req_id.clone());
        }
        if let Err(err) = self.send_ws_json(&RpcRequestEnvelope::new(&req_id, method, payload)) {
            self.byte_windowed_reqs.remove(&req_id);
            return Err(err);
        }
        if let Some(p) = pending {
            self.pending_rpcs.insert(req_id.clone(), p);
        }
        Ok(req_id)
    }

    pub(super) fn clear_in_flight_read(&mut self, req_id: &str) -> Vec<PendingRpc> {
        self.in_flight_read_keys.retain(|_, id| id != req_id);
        self.coalesced_reads.remove(req_id).unwrap_or_default()
    }

    pub(super) fn invalidate_in_flight_pr_reads(&mut self) {
        self.in_flight_read_keys
            .retain(|key, _| !key.starts_with("pullRequests."));
    }

    fn read_dedupe_key(method: &str, payload: &Value) -> String {
        format!("{method}\0{payload}")
    }

    fn should_record_coalesced_waiter(pending: &PendingRpc) -> bool {
        matches!(
            pending,
            PendingRpc::PullRequests { .. }
                | PendingRpc::Issues { .. }
                | PendingRpc::IssueDetail { .. }
                | PendingRpc::PullRequestFilesViewed { .. }
                | PendingRpc::PullRequestArtifacts { .. }
        )
    }

    /// Sends a read RPC unless an identical (or strictly fresher) read is already in flight on
    /// this session, in which case `pending` is coalesced onto the existing request.
    pub(super) fn call_deduped_read(
        &mut self,
        prefix: &str,
        method: &str,
        payload: Value,
        pending: PendingRpc,
    ) -> Result<bool, String> {
        let key = Self::read_dedupe_key(method, &payload);
        let existing_id = self
            .in_flight_read_keys
            .get(&key)
            .cloned()
            .or_else(|| {
                // If an `allowStale: false` (fresh) read of the same PR detail/activity is already
                // in flight, a concurrent `allowStale: true` read can safely share its answer.
                if matches!(method, "pullRequests.detail" | "pullRequests.activity")
                    && payload.get("allowStale").and_then(Value::as_bool) == Some(true)
                {
                    let mut fresh_payload = payload.clone();
                    fresh_payload["allowStale"] = Value::Bool(false);
                    let fresh_key = Self::read_dedupe_key(method, &fresh_payload);
                    self.in_flight_read_keys.get(&fresh_key).cloned()
                } else {
                    None
                }
            });
        if let Some(primary_id) = existing_id
            && self.pending_rpcs.contains_key(&primary_id)
        {
            if Self::should_record_coalesced_waiter(&pending) {
                self.coalesced_reads
                    .entry(primary_id)
                    .or_default()
                    .push(pending);
            }
            return Ok(false);
        }
        let req_id = self.call_rpc(prefix, method, payload, Some(pending))?;
        self.in_flight_read_keys.insert(key, req_id);
        Ok(true)
    }

    pub(super) fn call_rpc_ref(
        &mut self,
        prefix: &str,
        method: &str,
        payload: &Value,
        pending: Option<PendingRpc>,
    ) -> Result<String, String> {
        #[derive(serde::Serialize)]
        struct RpcRequestRef<'a> {
            #[serde(rename = "_tag")]
            tag_kind: &'static str,
            id: &'a str,
            tag: &'a str,
            payload: &'a Value,
            headers: &'a [(String, String)],
        }
        let req_id = self.next_id(prefix);
        if is_byte_windowed_stream(method) {
            self.byte_windowed_reqs.insert(req_id.clone());
        }
        let env = RpcRequestRef {
            tag_kind: "Request",
            id: &req_id,
            tag: method,
            payload,
            headers: &[],
        };
        if let Err(err) = self.send_ws_json(&env) {
            self.byte_windowed_reqs.remove(&req_id);
            return Err(err);
        }
        if let Some(p) = pending {
            self.pending_rpcs.insert(req_id.clone(), p);
        }
        Ok(req_id)
    }

    pub(super) fn dispatch_command(&mut self, command: Value, toast: Option<String>) -> Result<(), String> {
        self.call_rpc(
            "cmd",
            "orchestration.dispatchCommand",
            command,
            toast.map(PendingRpc::Toast),
        )?;
        Ok(())
    }

    pub(super) fn dispatch_thread_cmd(
        &mut self,
        kind: &str,
        thread_id: &str,
        extra: Value,
        toast: Option<&str>,
    ) -> Result<(), String> {
        let mut cmd = json!({
            "type": kind,
            "commandId": Uuid::new_v4().to_string(),
            "threadId": thread_id,
        });
        if let (Some(dst), Value::Object(src)) = (cmd.as_object_mut(), extra) {
            dst.extend(src);
        }
        self.dispatch_command(cmd, toast.map(str::to_owned))
    }

    pub(super) fn link_thread_pr(
        &mut self,
        thread_id: &str,
        host: Option<&str>,
        repository: &str,
        number: u64,
        url: &str,
    ) {
        if repository.trim().is_empty() || number == 0 {
            return;
        }
        let host = host.filter(|h| !h.trim().is_empty()).unwrap_or("github.com");
        let resolved_url = if url.trim().is_empty() {
            format!("https://{host}/{repository}/pull/{number}")
        } else {
            url.to_owned()
        };
        let _ = self.dispatch_thread_cmd(
            "thread.pull-request.link",
            thread_id,
            json!({
                "host": host,
                "repository": repository,
                "number": number,
                "url": resolved_url,
                "source": "manual",
            }),
            None,
        );
    }

    /// Asks for the status and branches of `cwd` again.
    pub(super) fn refresh_vcs(&mut self, cwd: &str) {
        let _ = self.call_rpc(
            "vcs",
            "vcs.refreshStatus",
            json!({ "cwd": cwd }),
            Some(PendingRpc::RefreshVcsStatus { cwd: cwd.to_owned() }),
        );
        self.list_vcs_refs(cwd);
    }

    pub(super) fn list_vcs_refs(&mut self, cwd: &str) {
        let _ = self.call_rpc(
            "refs",
            "vcs.listRefs",
            json!({ "cwd": cwd, "limit": 50 }),
            Some(PendingRpc::ListVcsRefs { cwd: cwd.to_owned() }),
        );
    }

    pub(super) fn handle_ws_drop(&mut self, sink: &EventSink) {
        self.ws = None;
        self.reset_ws_transport_state();
        self.schedule_reconnect();
        sink.emit(ClientEvent::WsStatus(false));
    }

    pub(super) fn interrupt_stream(&mut self, old_id: String) {
        self.clear_stream_tracking(&old_id);
        if self.send_ws_json(&RpcInterruptEnvelope::new(old_id.clone())).is_ok() {
            self.interrupted_req_ids.insert(old_id);
        }
    }

    fn sub_slot_mut(&mut self, slot: SubSlot) -> &mut Option<String> {
        match slot {
            SubSlot::Config => &mut self.config_sub_id,
            SubSlot::Shell => &mut self.shell_sub_id,
            SubSlot::Thread => &mut self.thread_sub_id,
            SubSlot::Terminal => &mut self.terminal_sub_id,
            SubSlot::Terminals => &mut self.terminals_sub_id,
            SubSlot::BrowserTabs => &mut self.browser_tabs_sub_id,
            SubSlot::LocalSites => &mut self.local_sites_sub_id,
            SubSlot::AuthAccess => &mut self.auth_access_sub_id,
            SubSlot::Workflows => &mut self.workflows_sub_id,
            SubSlot::ScheduledTasks => &mut self.scheduled_tasks_sub_id,
            SubSlot::WorktreeSetup => &mut self.worktree_setup_sub_id,
            SubSlot::PromptSuggestion => &mut self.prompt_suggestion_sub_id,
            SubSlot::PullRequestRefreshes => &mut self.pr_refresh_sub_id,
        }
    }

    fn replace_stream(
        &mut self,
        slot: SubSlot,
        prefix: &str,
        method: &str,
        payload: Value,
    ) -> Result<(), String> {
        if let Some(old_id) = self.sub_slot_mut(slot).take() {
            self.interrupt_stream(old_id);
        }
        let req_id = self.call_rpc(prefix, method, payload, None)?;
        *self.sub_slot_mut(slot) = Some(req_id);
        Ok(())
    }

    /// Subscribes to `subscribeServerConfig` with full wire compaction + optional `knownConfigDigest`
    /// so reconnects receive tiny `snapshotUnchanged` replies and `checkStampsUpdated` ticks never
    /// churn UI state.
    pub(super) fn subscribe_server_config(
        &mut self,
        use_deltas_and_digest: bool,
    ) -> Result<(), String> {
        let mut payload = json!({
            "omitKeybindings": true,
            "workspaceSnapshotsOnDemand": true,
            "modelCapabilityProfiles": true,
            "discoveryDeltas": true,
            "hostPressure": true,
            "usageLimitSources": true,
        });
        if use_deltas_and_digest
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("providerStatusDeltas".to_owned(), Value::Bool(true));
            obj.insert("checkStampDeltas".to_owned(), Value::Bool(true));
            if let Some(ref cached) = self.wire_config_json
                && let Some(digest) = server_config_snapshot_digest(cached)
            {
                obj.insert("knownConfigDigest".to_owned(), Value::String(digest));
            }
        }
        self.replace_stream(SubSlot::Config, "cfgsub", "subscribeServerConfig", payload)?;
        self.config_sub_can_fallback_deltas = use_deltas_and_digest;
        self.config_received_initial = false;
        Ok(())
    }

    pub(super) fn send_server_probe(&mut self, requested_at_ms: i64) -> Result<(), String> {
        self.call_rpc(
            "probe",
            "server.probe",
            json!({}),
            Some(PendingRpc::ServerProbe { requested_at_ms }),
        )?;
        self.wake_probe_deadline = Some(Instant::now() + Duration::from_secs(3));
        Ok(())
    }

    /// Asks for all that is followed of a server for as long as it is connected. Views ask for
    /// what they show themselves.
    pub(super) fn subscribe_server(&mut self) -> Result<(), String> {
        self.subscribe_server_with_shell_fallback(true)
    }

    pub(super) fn subscribe_server_with_shell_fallback(
        &mut self,
        allow_http_fallback: bool,
    ) -> Result<(), String> {
        if self.only_threads {
            // Nothing is typed or drawn from this socket, so it needn't be looked at so often.
            if let Some(ws) = &self.ws {
                set_read_timeout(ws, Duration::from_millis(100));
            }
            return self.subscribe_shell_with_options(
                Some(self.shell_sequence),
                allow_http_fallback,
            );
        }
        // Subscribe to the shell stream first so thread/project catch-up starts before secondary streams.
        let shell =
            self.subscribe_shell_with_options(Some(self.shell_sequence), allow_http_fallback);
        let _ = self.subscribe_server_config(true);
        let _ = self.subscribe_pr_refreshes();
        let _ = self.subscribe_terminals();
        self.subscribe_browser();
        shell
    }

    pub(super) fn subscribe_shell(&mut self) -> Result<(), String> {
        self.subscribe_shell_with_options(Some(self.shell_sequence), true)
    }

    /// Resubscribes from the freshly loaded HTTP shell snapshot cursor without `httpSnapshotFallback`
    /// so a clock/sequence edge case can never loop back into `snapshot-required`.
    pub(super) fn subscribe_shell_after_snapshot(&mut self) -> Result<(), String> {
        self.subscribe_shell_with_options(Some(self.shell_sequence), false)
    }

    /// Requests a fresh full shell snapshot directly over WebSocket (used as fallback if HTTP fails).
    pub(super) fn subscribe_shell_full(&mut self) -> Result<(), String> {
        self.subscribe_shell_with_options(None, false)
    }

    pub(super) fn subscribe_shell_with_options(
        &mut self,
        after_sequence: Option<u64>,
        allow_http_fallback: bool,
    ) -> Result<(), String> {
        let mut payload = json!({
            "acceptShellDeltas": true,
            "compactShell": true,
            "compactIds": true,
            "requestCompletionMarker": true,
        });
        if let Some(seq) = after_sequence {
            payload["afterSequence"] = json!(seq);
            if allow_http_fallback {
                // Schema expects `Optional<Literal<true>>`, so omit when false.
                payload["httpSnapshotFallback"] = Value::Bool(true);
            }
            if let Some(ref event_log_id) = self.shell_event_log_id {
                payload["eventLogId"] = json!(event_log_id);
            }
            if let Some((snap_seq, ref identities)) = self.shell_project_identities
                && snap_seq == seq
            {
                payload["knownProjectIdentities"] = json!(identities);
            }
        }
        if self.shell_thread_families {
            payload["omitIdleSubagents"] = Value::Bool(true);
        }
        if self.shell_older_settled {
            payload["omitOlderSettled"] = Value::Bool(true);
        }
        self.shell_received_initial = false;
        self.replace_stream(SubSlot::Shell, "shell", "orchestration.subscribeShell", payload)
    }

    pub(super) fn subscribe_thread(
        &mut self,
        thread_id: &str,
        after_sequence: Option<u64>,
    ) -> Result<(), String> {
        self.subscribed_thread_id = Some(thread_id.to_owned());
        self.replace_stream(
            SubSlot::Thread,
            "thread",
            "orchestration.subscribeThread",
            thread_subscribe_payload(thread_id, after_sequence),
        )
    }

    pub(super) fn subscribe_side_thread(
        &mut self,
        thread_id: &str,
        after_sequence: Option<u64>,
    ) -> Result<(), String> {
        self.desired_side_threads.insert(thread_id.to_owned());
        if let Some(old_id) = self
            .side_thread_subs
            .iter()
            .find_map(|(rid, tid)| (tid == thread_id).then(|| rid.clone()))
        {
            self.side_thread_subs.remove(&old_id);
            self.interrupt_stream(old_id);
        }
        let req_id = self.call_rpc(
            "sidethread",
            "orchestration.subscribeThread",
            thread_subscribe_payload(thread_id, after_sequence),
            None,
        )?;
        self.side_thread_subs.insert(req_id, thread_id.to_owned());
        Ok(())
    }

    pub(super) fn subscribe_background_launch_thread(
        &mut self,
        thread_id: &str,
        after_sequence: Option<u64>,
    ) -> Result<(), String> {
        let explicit_side = self.desired_side_threads.contains(thread_id)
            && !self.background_launch_side_threads.contains(thread_id);
        if !explicit_side {
            self.background_launch_side_threads
                .insert(thread_id.to_owned());
        }
        self.subscribe_side_thread(thread_id, after_sequence)
    }

    pub(super) fn unsubscribe_side_thread(&mut self, thread_id: &str) {
        self.desired_side_threads.remove(thread_id);
        self.background_launch_side_threads.remove(thread_id);
        let matching: Vec<String> = self
            .side_thread_subs
            .iter()
            .filter(|(_, tid)| tid.as_str() == thread_id)
            .map(|(rid, _)| rid.clone())
            .collect();
        for rid in matching {
            self.side_thread_subs.remove(&rid);
            self.interrupt_stream(rid);
        }
    }

    pub(super) fn watch_command(&mut self, thread_id: String, item_id: String) {
        if self.watched_commands.get(&item_id).is_some_and(|watched| watched.req_id.is_some()) {
            return;
        }
        let req_id = self
            .call_rpc(
                "cmdout",
                "orchestration.subscribeCommandOutput",
                json!({ "threadId": &thread_id, "itemId": &item_id }),
                None,
            )
            .ok();
        self.watched_commands.insert(item_id, WatchedCommand { thread_id, req_id });
    }

    pub(super) fn unwatch_command(&mut self, item_id: &str) {
        if let Some(req_id) = self.watched_commands.remove(item_id).and_then(|w| w.req_id) {
            self.interrupt_stream(req_id);
        }
    }

    /// Watches the same commands on a new connection, which answers with all of their output.
    pub(super) fn rewatch_commands(&mut self) {
        for (item_id, watched) in std::mem::take(&mut self.watched_commands) {
            self.watch_command(watched.thread_id, item_id);
        }
    }

    fn watched_item(&self, req_id: &str) -> Option<String> {
        self.watched_commands
            .iter()
            .find(|(_, watched)| watched.req_id.as_deref() == Some(req_id))
            .map(|(item_id, _)| item_id.clone())
    }

    pub(super) fn attach_terminal(&mut self, terminal: &TerminalAttach) -> Result<(), String> {
        let mut payload = json!({
            "threadId": terminal.thread_id,
            "terminalId": terminal.terminal_id,
            "cwd": terminal.cwd,
            "cols": terminal.cols.max(20),
            "rows": terminal.rows.max(5),
            "restartIfNotRunning": terminal.restart,
        });
        // Scripts find their project by these, whichever client starts them.
        let mut env = serde_json::Map::new();
        if let Some(root) = &terminal.project_root {
            env.insert("T3CODE_PROJECT_ROOT".to_owned(), json!(root));
        }
        if let Some(worktree) = &terminal.worktree_path {
            env.insert("T3CODE_WORKTREE_PATH".to_owned(), json!(worktree));
            payload["worktreePath"] = json!(worktree);
        }
        if !env.is_empty() {
            payload["env"] = Value::Object(env);
        }
        if let Some(stop) = terminal.stop_on_settle {
            payload["stopOnSettle"] = json!(stop);
        }
        self.replace_stream(SubSlot::Terminal, "term", "terminal.attach", payload)?;
        self.terminal_target = Some((terminal.thread_id.clone(), terminal.terminal_id.clone()));
        self.last_terminal_attach = Some(terminal.clone());
        Ok(())
    }

    /// Ends a terminal for good. Only its own stream stops with it.
    pub(super) fn close_terminal(&mut self, thread_id: &str, terminal_id: &str) {
        let is_attached = self
            .terminal_target
            .as_ref()
            .is_some_and(|(thread, terminal)| thread == thread_id && terminal == terminal_id);
        if is_attached {
            self.terminal_target = None;
            self.last_terminal_attach = None;
            if let Some(old_id) = self.terminal_sub_id.take() {
                self.interrupt_stream(old_id);
            }
        }
        let payload = json!({
            "threadId": thread_id,
            "terminalId": terminal_id,
            "deleteHistory": true,
        });
        let _ = self.call_rpc("tclose", "terminal.close", payload, None);
    }

    pub(super) fn subscribe_terminals(&mut self) -> Result<(), String> {
        self.replace_stream(SubSlot::Terminals, "terms", "subscribeTerminalMetadata", json!({}))
    }

    fn login(&self) -> Login {
        Login {
            agent: self.agent.clone(),
            base_url: self.base_url.clone(),
            auth: self.auth.clone(),
            expected_environment_id: (!self.environment_id.is_empty())
                .then(|| self.environment_id.clone()),
        }
    }

    pub(super) fn renew_browser(&self) {
        if let Some(stream) = &self.browser_stream {
            stream.renew(self.login());
        }
    }

    /// Follows the tabs of the server's browser, if it has one, and the sites on its machine if
    /// they are on screen.
    pub(super) fn subscribe_browser(&mut self) {
        if self.has_browser {
            let _ = self.replace_stream(
                SubSlot::BrowserTabs,
                "browser",
                "subscribePreviewEvents",
                json!({}),
            );
        }
        self.watch_local_sites(self.watches_local_sites);
    }

    /// The server looks for them every few seconds as long as somebody watches.
    pub(super) fn watch_local_sites(&mut self, watch: bool) {
        self.watches_local_sites = watch;
        if !watch {
            if let Some(req_id) = self.local_sites_sub_id.take() {
                self.interrupt_stream(req_id);
            }
            return;
        }
        let _ = self.replace_stream(
            SubSlot::LocalSites,
            "sites",
            "subscribeDiscoveredLocalServers",
            json!({}),
        );
    }

    pub(super) fn subscribe_auth_access(&mut self) -> Result<(), String> {
        self.replace_stream(SubSlot::AuthAccess, "auth", "subscribeAuthAccess", json!({}))
    }

    pub(super) fn subscribe_workflows(&mut self) -> Result<(), String> {
        self.replace_stream(SubSlot::Workflows, "wf", "workflows.subscribe", json!({}))
    }

    pub(super) fn subscribe_scheduled_tasks(&mut self) -> Result<(), String> {
        self.replace_stream(
            SubSlot::ScheduledTasks,
            "sched",
            "scheduledTasks.subscribe",
            json!({}),
        )
    }

    pub(super) fn subscribe_worktree_setup(&mut self, thread_id: &str) -> Result<(), String> {
        if self.worktree_setup_thread_id.as_deref() == Some(thread_id)
            && self.worktree_setup_sub_id.is_some()
        {
            return Ok(());
        }
        self.worktree_setup_thread_id = None;
        self.replace_stream(
            SubSlot::WorktreeSetup,
            "wt-setup",
            "subscribeWorktreeSetup",
            json!({ "threadId": thread_id, "includeProjectCheck": true }),
        )?;
        self.worktree_setup_thread_id = Some(thread_id.to_owned());
        Ok(())
    }

    pub(super) fn unsubscribe_worktree_setup(&mut self) {
        if let Some(old_id) = self.worktree_setup_sub_id.take() {
            self.interrupt_stream(old_id);
        }
        self.worktree_setup_thread_id = None;
    }

    pub(super) fn subscribe_prompt_suggestion(&mut self, thread_id: &str) -> Result<(), String> {
        if self.prompt_suggestion_thread_id.as_deref() == Some(thread_id)
            && self.prompt_suggestion_sub_id.is_some()
        {
            return Ok(());
        }
        self.prompt_suggestion_thread_id = None;
        self.replace_stream(
            SubSlot::PromptSuggestion,
            "prompt-sug",
            "orchestration.subscribePromptSuggestion",
            json!({ "threadId": thread_id }),
        )?;
        self.prompt_suggestion_thread_id = Some(thread_id.to_owned());
        Ok(())
    }

    pub(super) fn unsubscribe_prompt_suggestion(&mut self) {
        if let Some(old_id) = self.prompt_suggestion_sub_id.take() {
            self.interrupt_stream(old_id);
        }
        self.prompt_suggestion_thread_id = None;
    }

    pub(super) fn subscribe_provider_auth(&mut self, instance_id: &str) -> Result<(), String> {
        if self.provider_auth_subs.contains_key(instance_id) {
            return Ok(());
        }
        let req_id = self.call_rpc(
            "prov-auth-sub",
            "provider.auth.subscribe",
            json!({ "instanceId": instance_id }),
            None,
        )?;
        self.provider_auth_subs
            .insert(instance_id.to_owned(), req_id);
        Ok(())
    }

    pub(super) fn unsubscribe_provider_auth(&mut self, instance_id: &str) {
        if let Some(old_id) = self.provider_auth_subs.remove(instance_id) {
            self.interrupt_stream(old_id);
        }
    }

    pub(super) fn provider_auth_instance_for_stream(&self, req_id: &str) -> Option<&str> {
        self.provider_auth_subs
            .iter()
            .find(|(_, rid)| rid.as_str() == req_id)
            .map(|(iid, _)| iid.as_str())
    }

    /// Follows the Git status of `cwd` and of nothing else. Returns the status it already has.
    pub(super) fn watch_repo(&mut self, cwd: Option<String>) -> Option<VcsStatus> {
        let mut feed = VcsStatusFeed::default();
        if let Some(watched) = self.watched_repo.take() {
            if cwd.as_deref() == Some(watched.cwd.as_str()) {
                if watched.req_id.is_some() {
                    let status = watched.feed.status();
                    self.watched_repo = Some(watched);
                    return status;
                }
                feed = watched.feed;
            } else if let Some(req_id) = watched.req_id {
                self.interrupt_stream(req_id);
            }
        }
        let cwd = cwd?;
        let req_id = self.call_rpc("repo", "subscribeVcsStatus", json!({ "cwd": &cwd }), None).ok();
        let status = feed.status();
        self.watched_repo = Some(WatchedRepo { cwd, req_id, feed });
        status
    }

    pub(super) fn rewatch_repo(&mut self) {
        if let Some(watched) = self.watched_repo.as_mut() {
            watched.req_id = None;
            let cwd = watched.cwd.clone();
            self.watch_repo(Some(cwd));
        }
    }

    /// The folder whose status `req_id` brings.
    fn repo_of_stream(&mut self, req_id: &str) -> Option<&mut WatchedRepo> {
        self.watched_repo.as_mut().filter(|watched| watched.req_id.as_deref() == Some(req_id))
    }

    pub(super) fn subscribe_pr_refreshes(&mut self) -> Result<(), String> {
        self.replace_stream(
            SubSlot::PullRequestRefreshes,
            "pr-refresh",
            "pullRequests.subscribeRefreshes",
            json!({ "scoped": true }),
        )
    }

    /// Forgets a feed the server ended. Older servers, and sign-ins that may not read it, refuse
    /// it, and what it would say is asked for in other ways then.
    pub(super) fn end_quiet_feed(&mut self, req_id: &str) -> bool {
        if let Some(watched) = self.repo_of_stream(req_id) {
            watched.req_id = None;
            return true;
        }
        if let Some(iid) = self
            .provider_auth_instance_for_stream(req_id)
            .map(str::to_owned)
        {
            self.provider_auth_subs.remove(&iid);
            return true;
        }
        if self.prompt_suggestion_sub_id.as_deref() == Some(req_id) {
            self.prompt_suggestion_sub_id = None;
            self.prompt_suggestion_thread_id = None;
            return true;
        }
        let feeds = [
            &mut self.pr_refresh_sub_id,
            &mut self.terminals_sub_id,
            &mut self.browser_tabs_sub_id,
            &mut self.local_sites_sub_id,
        ];
        feeds.into_iter().any(|feed| {
            let ended = feed.as_deref() == Some(req_id);
            if ended {
                *feed = None;
            }
            ended
        })
    }

    /// Restores every active stream subscription and resends queued outbox commands onto `self.ws`
    /// after a reconnect or in-place transport route upgrade/failover.
    pub(super) fn resubscribe_all_streams(&mut self) {
        self.resubscribe_all_streams_with_shell_fallback(true);
    }

    pub(super) fn resubscribe_all_streams_with_shell_fallback(
        &mut self,
        allow_http_fallback: bool,
    ) {
        let had_auth_access = self.auth_access_sub_id.take().is_some();
        let had_workflows = self.workflows_sub_id.take().is_some();
        let had_scheduled_tasks = self.scheduled_tasks_sub_id.take().is_some();
        // Clear old-socket stream IDs so `replace_stream` never interrupts dead IDs on the new socket.
        self.shell_sub_id = None;
        self.thread_sub_id = None;
        self.terminal_sub_id = None;
        self.terminals_sub_id = None;
        self.pr_refresh_sub_id = None;
        self.worktree_setup_sub_id = None;
        self.prompt_suggestion_sub_id = None;

        let _ = self.subscribe_server_with_shell_fallback(allow_http_fallback);
        if let Some(tid) = self.subscribed_thread_id.clone() {
            let after_seq = self.thread_sequences.get(&tid).copied();
            let _ = self.subscribe_thread(&tid, after_seq);
        }
        let mut side_tids: Vec<String> = self.desired_side_threads.iter().cloned().collect();
        for stid in self.side_thread_subs.values() {
            if !side_tids.iter().any(|existing| existing == stid) {
                side_tids.push(stid.clone());
            }
        }
        self.side_thread_subs.clear();
        for stid in side_tids {
            let after_seq = self.thread_sequences.get(&stid).copied();
            let _ = self.subscribe_side_thread(&stid, after_seq);
        }
        self.rewatch_commands();
        self.rewatch_repo();
        if let Some(term) = self.last_terminal_attach.clone() {
            let _ = self.attach_terminal(&term);
        }
        if had_auth_access {
            let _ = self.subscribe_auth_access();
        }
        if had_workflows {
            let _ = self.subscribe_workflows();
        }
        if had_scheduled_tasks {
            let _ = self.subscribe_scheduled_tasks();
        }
        if let Some(wt_tid) = self.worktree_setup_thread_id.clone() {
            let _ = self.subscribe_worktree_setup(&wt_tid);
        }
        if let Some(ps_tid) = self.prompt_suggestion_thread_id.clone() {
            let _ = self.subscribe_prompt_suggestion(&ps_tid);
        }
        let auth_instances: Vec<String> = self.provider_auth_subs.keys().cloned().collect();
        self.provider_auth_subs.clear();
        for iid in auth_instances {
            let _ = self.subscribe_provider_auth(&iid);
        }
        self.resend_outbox();
    }

    /// Seamlessly swaps this live session onto a newly verified transport route for the SAME
    /// `environment_id` (e.g., Relay -> learned LAN upgrade or LAN -> Relay failover), keeping
    /// outbox, subscriptions, terminal, browser stream, and user workspace intact!
    #[allow(clippy::too_many_arguments)]
    /// Moves the live session over to a route that was just opened, keeping its workspace state.
    fn adopt_route(
        &mut self,
        next: UpgradedTransport,
        route_id: String,
        refused_route_ids: Vec<String>,
        sink: &EventSink,
    ) {
        self.asset_download_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(mut old_ws) = self.ws.take() {
            set_nonblocking(&old_ws, false);
            let _ = old_ws.close(None);
        }
        self.agent = next.agent;
        self.base_url = next.base_url.clone();
        self.ws_base_url = next.ws_base_url;
        self.auth = next.auth;
        self.connection_method = next.connection_method;
        self.active_route_id = Some(route_id.clone());
        self.refused_route_ids = refused_route_ids.clone();
        self.ws = Some(next.ws);
        self.reconnect_at = None;
        self.reconnect_attempts = 0;
        self.reset_ws_transport_state();
        self.set_background_mode(self.background);
        self.renew_browser();
        self.resubscribe_all_streams();
        sink.emit(ClientEvent::RouteUpgraded {
            route_id: route_id.clone(),
            base_url: next.base_url,
            via_t3_connect: next.via_t3_connect,
            paired_over_https: next.paired_over_https,
        });
        sink.emit(ClientEvent::RouteStatusUpdated {
            active_route_id: Some(route_id),
            refused_route_ids,
        });
    }

    pub(super) fn schedule_reconnect(&mut self) {
        // A closed socket cannot deliver an Exit. WsStatus(false) unlocks the cards and scans for retry.
        self.pending_rpcs.retain(|_, rpc| {
            !matches!(
                rpc,
                PendingRpc::RuntimeResponse(_)
                    | PendingRpc::RefreshProviderWorkspaceSnapshot { .. }
                    | PendingRpc::ThreadChange { .. }
                    | PendingRpc::RegenerateThreadTitle { .. }
            )
        });
        let delay = if self.reconnect_attempts == 0 {
            Duration::from_millis(200)
        } else {
            let shift = (self.reconnect_attempts - 1).min(4);
            Duration::from_secs((1u64 << shift).min(15))
        };
        self.reconnect_attempts = self.reconnect_attempts.saturating_add(1);
        self.reconnect_at = Some(Instant::now() + delay);
    }

    pub(super) fn schedule_renewal_retry(&mut self) {
        let shift = self.renewal_attempts.min(3);
        let delay_secs = (2u64 << shift).min(15);
        self.renewal_attempts = self.renewal_attempts.saturating_add(1);
        self.renewal_retry_at = Some(Instant::now() + Duration::from_secs(delay_secs));
    }
}

#[derive(Clone)]
pub(super) struct EventSink {
    tx: mpsc::Sender<ClientEvent>,
    waker: Arc<Mutex<Option<WakeCallback>>>,
    /// The bridge only follows the list of threads. See [`ServerBridge::follow_threads`].
    pub(super) only_threads: bool,
    /// Connected as a background environment in the simultaneous multi-environment pool.
    pub(super) background: bool,
}

impl EventSink {
    pub(super) fn new(
        tx: mpsc::Sender<ClientEvent>,
        waker: Arc<Mutex<Option<WakeCallback>>>,
    ) -> Self {
        Self { tx, waker, only_threads: false, background: false }
    }

    pub(super) fn emit(&self, ev: ClientEvent) {
        let _ = self.tx.send(ev);
        if let Ok(guard) = self.waker.lock()
            && let Some(cb) = guard.as_ref()
        {
            cb();
        }
    }

    pub(super) fn record_activity(
        &self,
        env_id: &str,
        thread_id: &str,
        activity: ThreadActivity,
    ) {
        if !activity.is_empty() && !env_id.is_empty() && !thread_id.is_empty() {
            self.emit(ClientEvent::RecapActivity {
                environment_id: env_id.to_owned(),
                thread_id: thread_id.to_owned(),
                activity,
            });
        }
    }
}

pub(super) fn emit_thread_projection(
    env_id: &str,
    thread_id: &str,
    projection: &ThreadProjection,
    history_cursor: Option<String>,
    has_more_history: bool,
    snapshot_sequence: Option<u64>,
    sink: &EventSink,
) {
    sink.record_activity(
        env_id,
        thread_id,
        ThreadActivity::from_projection(thread_id, projection),
    );
    let (items, run_ids) = extract_timeline_with_runs(projection);
    let (queued_runs, active_run_id) = extract_queued_runs_and_active(projection);
    let shell_hint = projection.to_thread_shell().map(Box::new);
    let subagents = projection.projected_subagents();
    if shell_hint.is_some() || !subagents.is_empty() {
        sink.emit(ClientEvent::ThreadProjectionMeta {
            thread_id: thread_id.to_owned(),
            shell: shell_hint,
            subagents,
        });
    }
    sink.emit(ClientEvent::ThreadTimelineLoaded {
        thread_id: thread_id.to_owned(),
        items,
        run_ids,
        history_cursor,
        has_more_history,
        snapshot_sequence,
    });
    sink.emit(ClientEvent::ThreadRunStopsLoaded {
        thread_id: thread_id.to_owned(),
        stops: RunStops::from_projection(projection),
    });
    let steered = extract_steered_message_ids(projection);
    if !steered.is_empty() {
        sink.emit(ClientEvent::SteeredMessagesDetected { ids: steered });
    }
    sink.emit(ClientEvent::ThreadQueuedRunsUpdated {
        thread_id: thread_id.to_owned(),
        queued_runs,
        active_run_id,
    });
}

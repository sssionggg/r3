#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use super::browser_stream::{BrowserWatch, PageEvent};
use crate::local_server::DiscoveredLocalServer;
use crate::ssh::{ActiveSshTunnelInfo, DiscoveredSshHost, SshTunnelTarget};
use crate::protocol::{
    AgentToolsList, BranchCommits, BrowserNews, BrowserTab, BrowserTabList, DatabaseStorageStatus,
    DiffScope, LocalSite,
    AuthAccessSnapshot, AuthClientSession, AuthPairingCredentialResult, AuthPairingLink,
    AuthSessionState, CachedThreadPage, ChatAttachmentSummary, CommandOutputFrame,
    EnvironmentDescriptor,
    FilesystemBrowseErrorInfo, FilesystemBrowseResult, ForceStopOutcome, GuestShareListEntry,
    GuestShareResult, HostPressure, HostResourcesSnapshot, IssueDetail, IssueLinkedThread,
    IssueListResult, MergeOutcome,
    ModelSelection, PeerLinkSummary, ProjectCloneStartResult, ProjectContentMatch,
    ProjectCreateNewResult, ProjectEntry, ProjectShell, PromptSuggestion, ProviderAuthState,
    PullRequestActivity,
    PullRequestArtifacts, PullRequestChecks, PullRequestDetail, PullRequestDiffResult,
    PullRequestEntry, PullRequestFilesViewedResult, PullRequestListResult, PullRequestPreview,
    PullRequestRefresh, PullRequestReviewGuideResult, PullRequestStack, PullRequestStackHead,
    QueuedRunItem, ResolvedThreadPr, ReviewComment, ReviewVerdict,
    RunStopChange, RunStops, ScheduledTaskListResult, ScheduledTaskWebhookDelivery,
    ScheduledTaskWebhookDeliverySummary, ServerConfigSnapshot, ServerNpmRelease,
    ServerProvider, ServerProviderWorkspaceSnapshot, ServerSelfUpdateResult, ShellSnapshot,
    SourceControlDiscoveryResult, SourceControlRepositoryInfo, StorageCleanupReport,
    TerminalListNews, ThreadChange, ThreadGroup, ThreadHandoff, ThreadHandoffOptionsResult,
    ThreadSearchInThreadResult, ThreadSearchMatch, ThreadShell, TimelineItem, TurnItemDetail,
    UsageSummary, UsageWindowBounds, VcsRef, VcsStatus, WorkflowDefinitionChangeResult,
    WorkflowDefinitionFiles, WorkflowRunsSnapshot, WorktreeSetupSnapshot, WrappedHistory,
};
use crate::storage::PersistedConnectHostSession;
use crate::t3_connect::{
    ClerkAuthStep, DpopKeyPair, HostCloudLinkState, PersistedCloudAccount, RelayEnvironmentRecord,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadMoveTarget {
    Project(String),
    Scratch,
}

/// Which UI surface issued an `orchestration.searchThreads` request so sidebar search and
/// Command Palette search keep independent results and scopes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadSearchOrigin {
    #[default]
    Sidebar,
    Palette,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueCommentCommand {
    pub key: String,
    pub project_id: String,
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub issue_key: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueSetStateCommand {
    pub key: String,
    pub project_id: String,
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub issue_key: String,
    pub state: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadIssueLinkCommand {
    pub thread_id: String,
    pub project_id: String,
    pub tracker: String,
    pub host: String,
    pub scope: String,
    pub issue_key: String,
    pub url: String,
    pub display_key: String,
    pub title: String,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    BearerToken,
    PairingCode,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ConnectConfig {
    pub base_url: String,
    pub credential: String,
    pub auth_mode: AuthMode,
    /// When set, `connect_session` refuses to transmit credentials if the server answers with a different `environmentId`.
    pub expected_environment_id: Option<String>,
    /// When true (for environments paired over HTTPS), refuses plain `http://` connections.
    pub require_https: bool,
}

impl std::fmt::Debug for ConnectConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectConfig")
            .field("base_url", &self.base_url)
            .field("credential", &if self.credential.is_empty() { "<empty>" } else { "[REDACTED]" })
            .field("auth_mode", &self.auth_mode)
            .field("expected_environment_id", &self.expected_environment_id)
            .field("require_https", &self.require_https)
            .finish()
    }
}

/// One candidate transport route for an environment in multi-route failover order.
#[derive(Clone)]
pub enum ConnectRouteTarget {
    Direct {
        route_id: String,
        cfg: ConnectConfig,
        /// Loopback or LAN route: use short connect timeout so failover to T3 Connect is fast.
        is_nearby: bool,
    },
    Ssh {
        route_id: String,
        target: SshTunnelTarget,
        auth_mode: AuthMode,
        credential: String,
        expected_environment_id: Option<String>,
    },
    T3Connect {
        route_id: String,
        environment_id: String,
        label: String,
        account: Box<PersistedCloudAccount>,
        dpop_key: Arc<DpopKeyPair>,
        cached_session: Option<Box<PersistedConnectHostSession>>,
        /// When set, authorizes with T3 Connect DPoP credentials directly against this LAN/Tailscale
        /// endpoint (matching `t3code`'s `authorization: "t3-connect"` learned direct routes).
        direct_base_url: Option<String>,
    },
}

impl ConnectRouteTarget {
    pub fn route_id(&self) -> &str {
        match self {
            Self::Direct { route_id, .. }
            | Self::Ssh { route_id, .. }
            | Self::T3Connect { route_id, .. } => route_id,
        }
    }
}

impl std::fmt::Debug for ConnectRouteTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Direct { route_id, cfg, is_nearby } => f
                .debug_struct("Direct")
                .field("route_id", route_id)
                .field("cfg", cfg)
                .field("is_nearby", is_nearby)
                .finish(),
            Self::Ssh { route_id, target, auth_mode, expected_environment_id, .. } => f
                .debug_struct("Ssh")
                .field("route_id", route_id)
                .field("target", target)
                .field("auth_mode", auth_mode)
                .field("expected_environment_id", expected_environment_id)
                .finish(),
            Self::T3Connect { route_id, environment_id, label, .. } => f
                .debug_struct("T3Connect")
                .field("route_id", route_id)
                .field("environment_id", environment_id)
                .field("label", label)
                .finish(),
        }
    }
}

/// A scheduled task as the user filled it in, in the terms of `scheduledTasks.upsert`.
#[derive(Clone, Debug, PartialEq)]
pub struct ScheduledTaskInput {
    /// The task to change, or `None` for a new one.
    pub id: Option<String>,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Value,
    pub project_id: String,
    pub workspace_strategy: Value,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub thread_mode: Option<String>,
    pub send_mode: Option<String>,
    /// `None` omits the field (keep stored / none); `Some(Some(cmd))` sets it; `Some(None)` clears (`null`).
    pub gate_script: Option<Option<String>>,
    pub unbind_thread: bool,
}

/// The composer a message was written in, and goes back to if it is not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerKind {
    Main,
    SideChat,
    Popout,
    Master,
}

/// What the user wrote, whole enough to edit and send again.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageDraft {
    pub composer: ComposerKind,
    pub text: String,
    pub attachments: Vec<ChatAttachmentSummary>,
    /// `(environment_id, thread_id, title)` of the threads attached as context.
    pub context_threads: Vec<(String, String, String)>,
    /// Sent after `/clear`, so it starts without the conversation so far.
    pub fresh_context: bool,
}

impl MessageDraft {
    pub fn text_only(composer: ComposerKind, text: String) -> Self {
        Self {
            composer,
            text,
            attachments: Vec::new(),
            context_threads: Vec::new(),
            fresh_context: false,
        }
    }
}

/// What the user does with messages that wait for the active run. The queue stops showing the
/// message right away, and shows it again if the change fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueChange {
    Start(QueuedRunItem),
    Cancel(QueuedRunItem),
    /// Sends the message to the active run instead.
    Steer {
        run: QueuedRunItem,
        target_run_id: String,
    },
    Resume,
}

impl QueueChange {
    pub fn into_run(self) -> Option<QueuedRunItem> {
        match self {
            Self::Start(run) | Self::Cancel(run) | Self::Steer { run, .. } => Some(run),
            Self::Resume => None,
        }
    }
}

/// A terminal to show, which the server starts if there is none with this id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalAttach {
    pub thread_id: String,
    pub terminal_id: String,
    /// Where its shell starts: the worktree, or the project's folder.
    pub cwd: String,
    pub project_root: Option<String>,
    pub worktree_path: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// Start another shell if the last one ended. Otherwise what it left stays on screen.
    pub restart: bool,
    /// What the script it is opened for says about settling the thread.
    pub stop_on_settle: Option<bool>,
}

/// A workspace file's new text, on its way to disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSave {
    pub cwd: String,
    pub relative_path: String,
    pub contents: Arc<str>,
    /// Revisions of the texts this may replace, or `None` to replace any.
    pub replaces: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileSaveFailure {
    /// The file has a text the save may not replace, so it was left alone.
    ChangedOnDisk,
    Other(String),
}

#[derive(Debug)]
pub struct LaunchThreadRequest {
    pub thread_id: Option<String>,
    pub reuse_existing_thread: bool,
    pub project_id: String,
    pub title: String,
    pub generate_title: bool,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub use_worktree: bool,
    pub worktree_base_ref: Option<String>,
    pub group: Option<ThreadGroup>,
    pub initial_prompt: Option<String>,
    pub initial_message_id: Option<String>,
    pub attachments: Vec<ChatAttachmentSummary>,
    pub context_threads: Vec<(String, String, String)>,
    pub link_pr: Option<ResolvedThreadPr>,
    pub background: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct RuntimeKey {
    pub thread_id: String,
    pub request_id: String,
}

#[derive(Debug)]
pub enum RuntimeResponse {
    Decision(String),
    Answers {
        answers: HashMap<String, Value>,
        model_selection: Option<ModelSelection>,
    },
}

/// Answer payload for `secrets.answerRequest` (`SecretRequestAnswerInput["answer"]`).
#[derive(Clone, PartialEq, Eq)]
pub enum SecretRequestAnswer {
    /// Single-value request (`fields` absent): `{ "type": "save", "secret": ... }`.
    Single(String),
    /// Multi-field request (`fields` present): `{ "type": "save", "values": { ... } }`.
    Fields(std::collections::BTreeMap<String, String>),
    /// Declined: `{ "type": "decline" }`.
    Decline,
}

impl std::fmt::Debug for SecretRequestAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Single(_) => f.write_str("SecretRequestAnswer::Single([REDACTED])"),
            Self::Fields(map) => f
                .debug_struct("SecretRequestAnswer::Fields")
                .field("keys", &map.keys().collect::<Vec<_>>())
                .finish(),
            Self::Decline => f.write_str("SecretRequestAnswer::Decline"),
        }
    }
}

impl Drop for SecretRequestAnswer {
    fn drop(&mut self) {
        match self {
            Self::Single(s) => {
                let mut bytes = std::mem::take(s).into_bytes();
                bytes.fill(0);
                std::hint::black_box(&bytes);
            }
            Self::Fields(map) => {
                for v in map.values_mut() {
                    let mut bytes = std::mem::take(v).into_bytes();
                    bytes.fill(0);
                    std::hint::black_box(&bytes);
                }
            }
            Self::Decline => {}
        }
    }
}

#[derive(Debug)]
pub enum ClientCommand {
    Connect(ConnectConfig),
    // T3 Connect (Clerk native + relay + ES256 DPoP)
    CloudStartEmailSignIn {
        email: String,
        use_password: bool,
    },
    CloudAttemptFirstFactor {
        sign_in_id: String,
        client_token: String,
        email: String,
        strategy: String,
        secret: String,
    },
    CloudAttemptSecondFactor {
        sign_in_id: String,
        client_token: String,
        email: String,
        strategy: String,
        code: String,
    },
    CloudResendEmailCode {
        sign_in_id: String,
        client_token: String,
        email: String,
        email_address_id: String,
    },
    CloudCancelAuth,
    CloudSignOut {
        account: PersistedCloudAccount,
    },
    CloudRefreshEnvironments {
        account: PersistedCloudAccount,
        dpop_key: Arc<DpopKeyPair>,
    },
    ConnectT3ConnectEnvironment {
        account: Box<PersistedCloudAccount>,
        dpop_key: Arc<DpopKeyPair>,
        environment_id: String,
        label: String,
        cached_session: Option<Box<PersistedConnectHostSession>>,
    },
    /// Reads `GET /api/connect/link-state` on the active host to discover whether it can be linked to T3 Connect.
    FetchHostCloudLinkState,
    /// Links the currently connected host to the signed-in T3 Connect account directly over HTTP + relay.
    LinkCurrentHostToT3Connect {
        account: PersistedCloudAccount,
        dpop_key: Arc<DpopKeyPair>,
        publish_activity: bool,
    },
    DiscoverLocalServers,
    DiscoverSshHosts,
    ConnectSshEnvironment {
        target: SshTunnelTarget,
        auth_mode: AuthMode,
        credential: String,
        ssh_password: Option<String>,
        expected_environment_id: Option<String>,
    },
    SshForwardPort {
        remote_port: u16,
    },
    SshStopPortForward {
        remote_port: u16,
    },
    AttachDiscoveredLocalServer {
        base_dir: PathBuf,
        origin: String,
        expected_environment_id: String,
    },
    StopLocalServer,
    Disconnect,
    /// Gives up on the connection being made, answered by [`ClientEvent::ConnectCancelled`].
    CancelConnect,
    /// Probes the live WebSocket via `server.probe` after system wake / network recovery, or
    /// forces an immediate reconnect if the socket is already down.
    WakeProbe,
    /// The T3 Connect account's token as another bridge got it. The one before may no longer do.
    UseCloudToken(String),
    /// Background HTTP-only `/bounded` prefetch for threads that went idle while off-screen.
    /// Never subscribes over WS so server viewer counts / provider sessions stay untouched.
    PrefetchIdleThreadSnapshots(Vec<String>),
    /// High-priority single-thread hover/pointer-down HTTP `/bounded` prefetch (matching Electron's
    /// `useThreadIntentPrefetch`). Runs immediately on its own background thread and deduplicates
    /// against active cold clicks.
    PrefetchThreadSnapshot(String),
    /// Explicitly reloads a thread from scratch (ignoring any cached `afterSequence` cursor).
    ReloadThread(String),
    RefreshShell,
    LoadArchivedThreads,
    /// Fetches a page of older settled threads omitted from the initial shell snapshot.
    LoadOlderSettledThreads {
        before_settled_at: String,
        before_thread_id: Option<String>,
        project_ids: Option<Vec<String>>,
        limit: usize,
    },
    /// Searches the full history of one thread server-side (`orchestration.searchThread`).
    SearchThread {
        request_id: u64,
        thread_id: String,
        query: String,
        index: Option<usize>,
        offset: Option<isize>,
        dark: bool,
    },
    RefreshProviders,
    /// Unconditionally fetches authoritative `server.getConfig` (e.g. to reconcile a failed settings patch).
    RefreshServerConfig,
    UpdateServerSettings {
        patch: Box<Value>,
        notice: Option<String>,
    },
    UpdateProvider {
        provider: String,
        instance_id: String,
        target_version: Option<String>,
    },
    ProviderAuthStart {
        instance_id: String,
    },
    ProviderAuthCancel {
        instance_id: String,
        flow_id: String,
    },
    ProviderAuthUnsubscribe {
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
        target_database_migration: Option<i64>,
    },
    RunStorageCleanup,
    LoadDatabaseStorage,
    ReclaimDatabaseSpace,
    LoadAgentTools {
        thread_id: String,
    },
    SetThreadToolOverrides {
        thread_id: String,
        mcp_servers: std::collections::BTreeMap<String, bool>,
        skills: std::collections::BTreeMap<String, bool>,
    },
    RefreshProviderWorkspaceSnapshot {
        instance_id: String,
        cwd: String,
        fresh: bool,
        token: u64,
    },
    SelectThread(String),
    SelectThreadWithCursor {
        thread_id: String,
        after_sequence: Option<u64>,
    },
    LaunchThread(Box<LaunchThreadRequest>),
    SendMessage {
        thread_id: String,
        message_id: String,
        draft: Box<MessageDraft>,
        model_selection: Option<Box<ModelSelection>>,
        title_seed: Option<String>,
        /// Optional dispatch mode (`"queue"`, `"steer"`, or `None` for default `start_immediately`).
        dispatch_mode: Option<String>,
        target_run_id: Option<String>,
    },
    ChangeQueue {
        thread_id: String,
        change: Box<QueueChange>,
    },
    EditQueuedRun {
        thread_id: String,
        /// The entry before the edit, which the queue shows again if the edit fails.
        previous: Box<QueuedRunItem>,
        draft: Box<MessageDraft>,
    },
    SubscribeWorktreeSetup {
        thread_id: String,
    },
    UnsubscribeWorktreeSetup,
    SubscribePromptSuggestion {
        thread_id: Option<String>,
    },
    CancelWorktreeSetup {
        thread_id: String,
    },
    RetryPreparedRun {
        thread_id: String,
        run_id: String,
    },
    UploadAttachment {
        local_id: String,
        kind: String,
        name: String,
        mime_type: String,
        bytes: Arc<[u8]>,
    },
    DeletePendingAttachment(String),
    FetchAssetImage {
        cache_key: String,
        resource: Value,
    },
    FetchAssetHtml {
        attachment_id: String,
        file_name: String,
    },
    /// Asks the agent to end what the thread does, with everything it started.
    StopThread(String),
    /// The same for servers that need to be told which run.
    InterruptRun {
        thread_id: String,
        run_id: String,
    },
    /// Ends the agent's processes. With a `run_id`, only while that run is the latest.
    ForceStopThread {
        thread_id: String,
        run_id: Option<String>,
    },
    /// Stops one subagent on its parent thread without stopping the parent's own run.
    StopSubagent {
        thread_id: String,
        run_id: String,
        subagent_id: String,
        /// Silently ignores failure on older servers that don't handle `subagent.stop`.
        best_effort: bool,
    },
    SetThreadModel {
        thread_id: String,
        model_selection: ModelSelection,
    },
    SetThreadRuntimeMode {
        thread_id: String,
        runtime_mode: String,
    },
    SetThreadInteractionMode {
        thread_id: String,
        interaction_mode: String,
    },
    RenameThread {
        thread_id: String,
        title: String,
    },
    RegenerateThreadTitle {
        command_id: String,
        thread_id: String,
    },
    SetThreadPinned {
        thread_id: String,
        pinned: bool,
        order_key: Option<String>,
    },
    ReorderPinnedThread {
        thread_id: String,
        order_key: String,
    },
    ReorderActiveThread {
        thread_id: String,
        order_key: String,
    },
    /// Settles, snoozes, archives or marks a thread read, or takes that back. The same `command_id`
    /// may be sent again: the server does it once.
    ChangeThread {
        command_id: String,
        thread_id: String,
        change: ThreadChange,
    },
    DeleteThread(String),
    DeleteThreadIfUnused(String),
    SetThreadGroup {
        thread_id: String,
        group: Option<ThreadGroup>,
    },
    ForkThread {
        source_thread_id: String,
        target_thread_id: Option<String>,
        title: Option<String>,
        select_after: bool,
        for_pr: Option<Box<ResolvedThreadPr>>,
        worktree_on_first_send: bool,
        prefill: Option<String>,
    },
    StartSideChat {
        source_thread_id: String,
        title: String,
        initial_prompt: Option<String>,
        /// Whether the user typed the prompt, so that it goes back to them if this fails.
        from_composer: bool,
        model_selection: Option<Box<ModelSelection>>,
        runtime_mode: Option<String>,
    },
    SubscribeSideThread {
        thread_id: String,
        after_sequence: Option<u64>,
    },
    UnsubscribeSideThread(String),
    RespondRuntime {
        key: RuntimeKey,
        response: RuntimeResponse,
    },
    DismissUserInput {
        key: RuntimeKey,
    },
    /// Answers a secret the agent asked for. `key.request_id` is the turn item that asks.
    AnswerSecretRequest {
        key: RuntimeKey,
        answer: SecretRequestAnswer,
    },
    /// Answers an agent's offer to report a problem. `key.request_id` is the turn item that asks.
    AnswerFeedbackRequest {
        key: RuntimeKey,
        send: bool,
    },
    /// Declines an agent's request to link a remote machine (`peerLinks.answerRequest`).
    DeclineLinkRequest {
        key: RuntimeKey,
    },
    /// Declines an agent's request to hand off a thread (`threadHandoff.cancel`).
    DeclineHandoffRequest {
        key: RuntimeKey,
    },
    /// Lists linked target environments and project choices for moving a thread (`threadHandoff.options`).
    LoadThreadHandoffOptions {
        thread_id: String,
    },
    /// Starts moving a thread to another linked environment (`threadHandoff.start`).
    StartThreadHandoff {
        thread_id: String,
        environment_id: String,
        project_id: Option<String>,
        turn_item_id: Option<String>,
    },
    /// Cancels a pending handoff or clears a failed handoff (`threadHandoff.cancel`).
    CancelThreadHandoff {
        thread_id: String,
        handoff_id: Option<String>,
    },
    /// Adopts a thread moved here over a limited link so it becomes a normal thread (`threadHandoff.adopt`).
    AdoptThreadHandoff {
        thread_id: String,
    },
    CreateGuestShare(String),
    /// Revokes an active guest share link on the thread (`thread.guest-share.close`).
    CloseGuestShare(String),
    /// Revokes a specific guest share by `shareId` (used from Settings -> Access -> Shared threads).
    CloseGuestShareById {
        thread_id: String,
        share_id: String,
    },
    /// Lists threads on the host with an active guest link (`guestShare.list`).
    ListGuestShares,
    /// Moves a thread to another project or scratch (`threads.moveWorkspace`).
    MoveThreadWorkspace {
        thread_id: String,
        target: ThreadMoveTarget,
        destination_label: String,
    },
    RollbackCheckpoint {
        thread_id: String,
        scope_id: String,
        checkpoint_id: String,
        /// Whether the files on disk go back too, or only the conversation.
        restore_files: bool,
    },
    /// Follows what a command prints, until it ends or no row shows it any more.
    WatchCommandOutput {
        thread_id: String,
        item_id: String,
    },
    UnwatchCommandOutput {
        item_id: String,
    },
    /// Loads what the server leaves out of a thread's items.
    LoadTurnItem {
        thread_id: String,
        item_id: String,
    },
    LoadThreadDiff {
        thread_id: String,
        scope: DiffScope,
        cwd: Option<String>,
        /// The thread's last turn, for a server or a folder that has no branch to compare.
        last_turn: u32,
    },
    /// Lists the commits that the branch checked out in `cwd` adds.
    LoadBranchCommits {
        cwd: String,
    },
    EnsureScratchProject {
        request_id: String,
    },
    CreateProject {
        project_id: String,
        title: String,
        workspace_root: String,
        create_workspace_root_if_missing: bool,
    },
    DiscoverSourceControl,
    BrowseFilesystem {
        request_id: u64,
        partial_path: String,
        cwd: Option<String>,
    },
    CreateNewProject {
        request_id: u64,
        name: String,
        publish_provider: Option<String>,
        publish_owner: Option<String>,
    },
    PublishSourceControlRepository {
        cwd: String,
        provider: String,
        repository: String,
        visibility: String,
    },
    LookupSourceControlRepository {
        request_id: u64,
        provider: String,
        repository: String,
    },
    StartProjectClone {
        request_id: u64,
        project_id: String,
        title: String,
        created_at: String,
        remote_url: String,
        destination_path: String,
    },
    DeleteProject {
        project_id: String,
        force: bool,
    },
    /// Lists one folder (`""` for the root), or with `None` the whole workspace's file index.
    ListProjectEntries {
        cwd: String,
        directory_path: Option<String>,
    },
    ReadProjectFile {
        cwd: String,
        relative_path: String,
    },
    WriteProjectFile(FileSave),
    /// Looks for files and folders by name.
    SearchProjectEntries {
        cwd: String,
        query: String,
        limit: usize,
    },
    SearchProjectContents {
        cwd: String,
        query: String,
    },
    /// Follows the Git status of this folder, in place of the last one.
    WatchRepo {
        cwd: Option<String>,
    },
    RefreshVcsStatus {
        cwd: String,
    },
    ListVcsRefs {
        cwd: String,
    },
    SwitchVcsRef {
        cwd: String,
        ref_name: String,
    },
    CreateVcsRef {
        cwd: String,
        ref_name: String,
    },
    /// Prepares a new worktree ahead of send while the user types a draft (`vcs.createWorktree` with `ahead: true`).
    CreateWorktreeAhead {
        cwd: String,
        ref_name: String,
        start_from_origin: bool,
    },
    PullVcs {
        cwd: String,
    },
    RunGitStackedAction {
        cwd: String,
        action: String,
        commit_message: Option<String>,
        thread_id: Option<String>,
        project_id: Option<String>,
        /// The server refuses when another branch is checked out by now.
        expected_branch: Option<String>,
        /// Makes a branch for the commit first.
        new_branch: bool,
        /// The only files to commit. Without it, all of them.
        files: Option<Vec<String>>,
    },
    TerminalAttach(TerminalAttach),
    TerminalWrite {
        thread_id: String,
        terminal_id: String,
        data: String,
    },
    TerminalResize {
        thread_id: String,
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
    TerminalClear {
        thread_id: String,
        terminal_id: String,
    },
    TerminalClose {
        thread_id: String,
        terminal_id: String,
    },
    ListBrowserTabs {
        thread_id: String,
    },
    /// Opens a page in a new tab of the server's browser.
    OpenBrowserTab {
        thread_id: String,
        url: String,
    },
    CloseBrowserTab {
        thread_id: String,
        tab_id: String,
    },
    /// Watches the page on screen instead of the one watched before.
    WatchBrowserTab(Option<Box<BrowserWatch>>),
    WatchLocalSites(bool),
    /// Answers a page that asks for files. With none, it gets none.
    GiveBrowserFiles {
        thread_id: String,
        tab_id: String,
        request: String,
        paths: Vec<std::path::PathBuf>,
    },
    SaveBrowserDownload {
        thread_id: String,
        tab_id: String,
        download: String,
        to: std::path::PathBuf,
    },
    // Sharing, Access & Security management
    SubscribeAuthAccess,
    CreatePairingCredential {
        label: String,
        read_only: bool,
    },
    RevokePairingLink(String),
    RevokeClientSession(String),
    RevokeOtherClients,
    ApproveConnectDevice(String),
    RevokeConnectDevice(String),
    LoadPeerLinks,
    LinkPeerEnvironment {
        request_id: u64,
        url: String,
        alternate_urls: Vec<String>,
        pairing_code: String,
        access: String,
        expected_environment_id: Option<String>,
        expected_label: Option<String>,
    },
    UnlinkPeerEnvironment {
        environment_id: String,
    },
    MintPeerLinkPairingCode {
        request_id: u64,
        access: String,
    },
    /// Connects using ordered multi-route failover (e.g. LAN -> Tailscale -> T3 Connect).
    ConnectMultiRoute {
        label: String,
        routes: Vec<ConnectRouteTarget>,
        background: bool,
    },
    /// Pushes updated ordered failover routes into a live worker without restarting its socket.
    UpdateSessionRoutes {
        routes: Vec<ConnectRouteTarget>,
    },
    /// Drops any active T3 Connect DPoP session, retries, and probes on this bridge without
    /// calling Clerk sign-out remotely (used to broadcast sign-out across all bridges).
    DropCloudSessions,
    /// Checks whether a higher-priority route (e.g. LAN) is now reachable and upgrades to it.
    ProbeBetterRoute {
        routes: Vec<ConnectRouteTarget>,
    },
    /// Tunes idle socket polling cadence when an environment moves between focused and background.
    SetBackgroundMode(bool),
    /// Starts `r3`'s isolated local `t3 serve` process without tying its lifetime to a session.
    StartManagedLocalServer,
    /// Stops `r3`'s isolated local `t3 serve` process without tearing down remote sessions.
    StopManagedLocalServer,
    // Pull Requests, Issues, Workflows, Scheduled Tasks & Usage
    LoadPullRequests {
        state: String,
        project_id: Option<String>,
        project_ids: Vec<String>,
        limit: usize,
        cursors: std::collections::HashMap<String, String>,
        page: u8,
        merge: bool,
        refresh_epoch: u64,
    },
    InvalidatePullRequests {
        project_id: Option<String>,
        host: Option<String>,
        repository: Option<String>,
        number: Option<u64>,
    },
    LoadPullRequestDetail {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        include_activity: bool,
        /// Reads it from the host instead of the server's cache.
        fresh: bool,
    },
    LoadPullRequestChecks {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
    },
    LoadPullRequestStack {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
    },
    LoadPullRequestPreview {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
    },
    LoadPullRequestSummary {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
    },
    LoadPullRequestActivity {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        fresh: bool,
    },
    LoadPullRequestDiff {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        fresh: bool,
    },
    LinkThreadPullRequest {
        thread_id: String,
        host: String,
        repository: String,
        number: u64,
        url: String,
    },
    RunPullRequestAction {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        action: String,
        merge_method: Option<String>,
        expected_head_sha: Option<String>,
        stack_number: Option<u64>,
        expected_stack_heads: Option<Vec<PullRequestStackHead>>,
    },
    SubmitPullRequestReview {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        verdict: ReviewVerdict,
        body: String,
        comments: Vec<ReviewComment>,
        expected_head_sha: Option<String>,
    },
    ReplyToPullRequestThread {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        review_thread_id: String,
        body: String,
    },
    ResolvePullRequestThread {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        review_thread_id: String,
        resolved: bool,
    },
    LoadPullRequestFilesViewed {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        head_generation: u64,
    },
    SetPullRequestFilesViewed {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        head_generation: u64,
        files: Vec<(String, bool)>,
    },
    CommentOnPullRequest {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        body: String,
    },
    LoadPullRequestReviewGuide {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        head_generation: u64,
    },
    GeneratePullRequestReviewGuide {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        head_generation: u64,
    },
    LoadPullRequestArtifacts {
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        page: u32,
        head_sha: Option<String>,
        head_generation: u64,
    },
    LoadThreadHistoryPage {
        thread_id: String,
        cursor: String,
    },
    SearchThreads {
        query: String,
        project_ids: Option<Vec<String>>,
        environment_label: Option<String>,
        older_settled_before: Option<String>,
        titles_only: bool,
        origin: ThreadSearchOrigin,
    },
    LoadIssues {
        state: String,
        project_id: Option<String>,
        exclude_project_ids: Vec<String>,
        limit: usize,
        merge: bool,
        refresh_epoch: u64,
    },
    /// One issue in full. `key` and `generation` identify the request its events answer.
    LoadIssueDetail {
        key: String,
        generation: u64,
        project_id: String,
        tracker: String,
        host: String,
        scope: String,
        issue_key: String,
        fresh: bool,
    },
    CommentOnIssue(Box<IssueCommentCommand>),
    SetIssueState(Box<IssueSetStateCommand>),
    LoadIssueLinkedThreads {
        key: String,
        tracker: String,
        host: String,
        scope: String,
        issue_key: String,
    },
    LinkThreadIssue(Box<ThreadIssueLinkCommand>),
    UnlinkThreadIssue {
        thread_id: String,
        tracker: String,
        host: String,
        scope: String,
        issue_key: String,
    },
    SubscribeWorkflows,
    AnswerWorkflowQuestion {
        run_id: String,
        name: String,
        choice: String,
        reason: Option<String>,
    },
    ResumeWorkflow(String),
    CancelWorkflow(String),
    LoadWorkflowDefinitions,
    SaveWorkflowDefinition {
        name: String,
        source: String,
    },
    DeleteWorkflowDefinition {
        name: String,
    },
    SubscribeScheduledTasks,
    SaveScheduledTask(Box<ScheduledTaskInput>),
    ToggleScheduledTask {
        id: String,
        enabled: bool,
    },
    RunScheduledTaskNow(String),
    DeleteScheduledTask(String),
    RotateScheduledTaskWebhookToken(String),
    ListScheduledTaskWebhookDeliveries(String),
    GetScheduledTaskWebhookDelivery {
        id: String,
        delivery_id: String,
    },
    LoadUsageSummary {
        bounds: Box<UsageWindowBounds>,
        await_refresh: bool,
        recap_id: Option<uuid::Uuid>,
    },
    LoadStatusBarUsage {
        bounds: Box<UsageWindowBounds>,
        await_refresh: bool,
    },
    RefreshProviderLimits,
    LoadWrappedHistory,
    GetHostResources,
    OpenInEditor {
        cwd: String,
        editor: String,
    },
}

#[derive(Debug)]
pub enum ClientEvent {
    Connecting(String),
    LocalServerState {
        running: bool,
        base_url: Option<String>,
    },
    ManagedLocalServerStarted {
        environment_id: String,
        label: String,
        base_url: String,
        bearer_token: String,
    },
    RouteStatusUpdated {
        active_route_id: Option<String>,
        refused_route_ids: Vec<String>,
    },
    /// Active session seamlessly switched transport route for the same verified `environment_id`
    /// (e.g. Relay -> learned LAN upgrade, or LAN -> Relay failover) without resetting user work.
    RouteUpgraded {
        route_id: String,
        base_url: String,
        via_t3_connect: bool,
        paired_over_https: bool,
    },
    LocalServersDiscovered(Vec<DiscoveredLocalServer>),
    SshHostsDiscovered(Vec<DiscoveredSshHost>),
    SshTunnelUpdated(Option<ActiveSshTunnelInfo>),
    SshPasswordPrompt {
        target: Box<SshTunnelTarget>,
        destination: String,
        prompt: String,
        auth_mode: AuthMode,
        credential: String,
        expected_environment_id: Option<String>,
    },
    Connected {
        base_url: String,
        bearer_token: String,
        descriptor: Box<EnvironmentDescriptor>,
        ws_live: bool,
        paired_over_https: bool,
        via_t3_connect: bool,
    },
    CloudAuthStep(ClerkAuthStep),
    CloudSignedIn(PersistedCloudAccount),
    CloudAccountTokenRotated(String),
    CloudSignedOut,
    CloudEnvironmentsLoaded(Vec<RelayEnvironmentRecord>),
    /// Emitted when refreshing T3 Connect environments fails (e.g. offline), keeping cached entries intact
    /// and never disconnecting an active or in-progress host connection.
    CloudEnvironmentsLoadFailed(String),
    HostCloudLinkStateLoaded(HostCloudLinkState),
    HostT3ConnectLinkFinished(Result<String, String>),
    /// Emitted when an initial/auto connection target is unreachable due to a transient offline/network
    /// error; the worker keeps retrying in the background while the UI stays usable on its warm cache.
    ConnectionOffline {
        label: String,
        detail: String,
    },
    ConnectHostSessionCached(Box<PersistedConnectHostSession>),
    ConnectHostSessionCleared(String),
    ConnectApprovalPending {
        environment_id: String,
        label: String,
        verification_code: String,
    },
    SessionLoaded(AuthSessionState),
    SessionRevoked(String),
    IdentityMismatch {
        base_url: String,
        expected_id: String,
        actual_id: String,
        actual_label: String,
    },
    WsStatus(bool),
    ServerConfigLoaded(Box<ServerConfigSnapshot>),
    ServerSettingsUpdated {
        result: Result<Option<String>, String>,
    },
    ProviderUpdateFinished {
        instance_id: String,
        result: Result<Option<Vec<ServerProvider>>, String>,
    },
    ProviderAuthStateLoaded {
        instance_id: String,
        result: Result<Box<ProviderAuthState>, String>,
    },
    ServerReleaseChecked {
        spec: String,
        result: Result<Option<ServerNpmRelease>, String>,
    },
    ServerSelfUpdateStarted {
        result: Result<ServerSelfUpdateResult, String>,
    },
    StorageCleanupFinished(Result<Box<StorageCleanupReport>, String>),
    DatabaseStorageLoaded(Result<Option<Box<DatabaseStorageStatus>>, String>),
    DatabaseSpaceReclaimed(Result<(), String>),
    AgentToolsLoaded {
        thread_id: String,
        result: Result<Box<AgentToolsList>, String>,
    },
    ThreadToolOverridesUpdated {
        thread_id: String,
        result: Result<(), String>,
    },
    ProviderWorkspaceSnapshotRefreshed {
        environment_id: String,
        instance_id: String,
        cwd: String,
        fresh: bool,
        token: u64,
        snapshot: Option<Box<ServerProviderWorkspaceSnapshot>>,
        failed: bool,
    },
    HostPressureUpdated(Box<HostPressure>),
    HostResourcesLoaded(Option<Box<HostResourcesSnapshot>>),
    ServerClockOffsetUpdated(i64),
    IdleThreadSnapshotCached {
        environment_id: String,
        thread_id: String,
        page: Arc<CachedThreadPage>,
    },
    /// Monotonic sequence update from WS thread snapshots/events so revisiting a loaded thread
    /// always resumes incrementally via `afterSequence`.
    ThreadSequenceUpdated {
        thread_id: String,
        sequence: u64,
    },
    /// Clears an in-flight hover/background prefetch flag after a transient HTTP failure.
    ThreadPrefetchFailed(String),
    RuntimeResponseFinished {
        key: RuntimeKey,
        result: Result<(), String>,
    },
    RuntimeRequestUpdated {
        thread_id: String,
        request_id: String,
        status: String,
        response_mode: Option<String>,
        answers: std::collections::BTreeMap<String, String>,
    },
    ScratchProjectResolved {
        request_id: String,
        result: Result<String, String>,
    },
    ProjectCreated {
        project_id: String,
        title: String,
        workspace_root: String,
        result: Result<(), String>,
    },
    SourceControlDiscovered(Result<SourceControlDiscoveryResult, String>),
    FilesystemBrowsed {
        request_id: u64,
        result: Result<FilesystemBrowseResult, FilesystemBrowseErrorInfo>,
    },
    NewProjectCreated {
        request_id: u64,
        name: String,
        publish_provider: Option<String>,
        publish_owner: Option<String>,
        result: Result<Box<ProjectCreateNewResult>, String>,
    },
    RepositoryPublished {
        provider: String,
        result: Result<String, String>,
    },
    RepositoryLookedUp {
        request_id: u64,
        provider: String,
        result: Result<SourceControlRepositoryInfo, String>,
    },
    ProjectCloneStarted {
        request_id: u64,
        result: Result<Box<ProjectCloneStartResult>, String>,
    },
    ShellLoaded(ShellSnapshot),
    /// The list of threads has everything that happened while the connection was down.
    ShellSynchronized,
    /// The server answered [`ClientCommand::ChangeThread`].
    ThreadChangeFinished {
        command_id: String,
        result: Result<(), String>,
    },
    ProjectsEnriched(Vec<ProjectShell>),
    ArchivedThreadsLoaded(Vec<ThreadShell>),
    OlderSettledThreadsLoaded {
        threads: Vec<ThreadShell>,
        exhausted: bool,
    },
    OlderSettledThreadsFailed(String),
    ThreadInFindResult {
        request_id: u64,
        thread_id: String,
        query: String,
        result: Result<ThreadSearchInThreadResult, String>,
    },
    ProjectUpdated(Box<ProjectShell>),
    ProjectRemoved(String),
    ThreadUpdated(Box<ThreadShell>),
    ThreadPatched {
        thread_id: String,
        patch: Value,
    },
    ThreadRemoved(String),
    ThreadLaunched(String),
    ThreadLaunchFailed {
        thread_id: Option<String>,
        error: String,
    },
    ThreadTitleRegenerationFailed {
        thread_id: String,
        command_id: String,
        error: String,
    },
    ThreadTitleRegenerationOutcome {
        thread_id: String,
        outcome: Box<crate::protocol::LastThreadTitleRegeneration>,
    },
    MessageDispatchFailed {
        thread_id: String,
        message_id: String,
        draft: Box<MessageDraft>,
        error: String,
    },
    QueuedRunEditFailed {
        thread_id: String,
        previous: Box<QueuedRunItem>,
        draft: Box<MessageDraft>,
        error: String,
    },
    QueueChangeFailed {
        thread_id: String,
        change: Box<QueueChange>,
        error: String,
    },
    /// The server rejected a command on `thread_id` because background work is still running.
    BackgroundWorkRefusal {
        thread_id: String,
    },
    ThreadForked {
        source_thread_id: String,
        target_thread_id: String,
        select_after: bool,
        for_pr: Option<Box<ResolvedThreadPr>>,
        worktree_on_first_send: bool,
        prefill: Option<String>,
    },
    ThreadForkFailed {
        source_thread_id: String,
        for_pr: Option<Box<ResolvedThreadPr>>,
        prefill: Option<String>,
        error: String,
    },
    SideChatReady {
        source_thread_id: String,
        side_thread_id: String,
        title: String,
    },
    SideChatFailed {
        source_thread_id: String,
        /// What the user typed to start it.
        prompt: Option<String>,
        error: String,
    },
    RecapActivity {
        environment_id: String,
        thread_id: String,
        activity: crate::protocol::ThreadActivity,
    },
    ThreadTimelineLoaded {
        thread_id: String,
        items: Vec<TimelineItem>,
        run_ids: HashMap<String, String>,
        history_cursor: Option<String>,
        has_more_history: bool,
        snapshot_sequence: Option<u64>,
    },
    ThreadProjectionMeta {
        thread_id: String,
        shell: Option<Box<ThreadShell>>,
        subagents: Vec<crate::protocol::ProjectedSubagent>,
    },
    ThreadSubagentUpdated {
        thread_id: String,
        subagent: Box<crate::protocol::ProjectedSubagent>,
    },
    ThreadRootNodeUpdated {
        thread_id: String,
        status: String,
        started_at: Option<String>,
        completed_at: Option<String>,
    },
    ThreadQueuedRunsUpdated {
        thread_id: String,
        queued_runs: Vec<QueuedRunItem>,
        active_run_id: Option<String>,
    },
    SteeredMessagesDetected {
        ids: Vec<String>,
    },
    WorktreeSetupUpdated {
        thread_id: String,
        snapshot: Option<Box<WorktreeSetupSnapshot>>,
    },
    PromptSuggestionUpdated {
        thread_id: String,
        suggestion: Option<PromptSuggestion>,
    },
    PromptSuggestionStreamEnded {
        thread_id: String,
    },
    ThreadHistoryPageLoaded {
        thread_id: String,
        items: Vec<TimelineItem>,
        run_ids: HashMap<String, String>,
        next_cursor: Option<String>,
        has_more_history: bool,
    },
    ThreadHistoryPageFailed {
        thread_id: String,
        error: String,
    },
    ThreadSearchResults {
        query: String,
        origin: ThreadSearchOrigin,
        matches: Vec<ThreadSearchMatch>,
        threads: Vec<ThreadShell>,
    },
    ThreadSearchFailed {
        query: String,
        origin: ThreadSearchOrigin,
    },
    ThreadItemUpserted {
        thread_id: String,
        item: Box<TimelineItem>,
        run_id: Option<String>,
    },
    ThreadItemRemoved {
        thread_id: String,
        item_id: String,
        message_id: Option<String>,
    },
    ThreadRunRemoved {
        thread_id: String,
        run_id: String,
        user_message_id: Option<String>,
    },
    ThreadMessageTextUpdated {
        thread_id: String,
        message_id: String,
        text: String,
        scheduled_task_id: Option<String>,
    },
    ThreadCheckpointCaptured {
        thread_id: String,
        checkpoint_id: String,
        turn_count: u32,
    },
    ThreadTextDelta {
        thread_id: String,
        target: String,
        id: String,
        mirror_item_id: Option<String>,
        chunk: String,
        done: bool,
    },
    ThreadRunStopsLoaded {
        thread_id: String,
        stops: RunStops,
    },
    ThreadRunStopChanged {
        thread_id: String,
        change: RunStopChange,
    },
    ForceStopFinished {
        thread_id: String,
        result: Result<ForceStopOutcome, String>,
    },
    CommandOutputArrived {
        item_id: String,
        frame: CommandOutputFrame,
    },
    CommandOutputFailed {
        item_id: String,
        error: String,
    },
    TurnItemLoaded {
        item_id: String,
        /// `None` when the server no longer has the item.
        result: Result<Option<Box<TurnItemDetail>>, String>,
    },
    /// Part of the thread's changes: any scope but all of them.
    ScopedDiffFinished {
        thread_id: String,
        scope: DiffScope,
        result: Result<String, String>,
    },
    /// The answer to `SearchProjectEntries`.
    ProjectEntriesFound {
        cwd: String,
        query: String,
        result: Result<Vec<ProjectEntry>, String>,
    },
    /// The files in `cwd` could not be listed.
    ProjectIndexFailed {
        cwd: String,
    },
    BranchCommitsFinished {
        cwd: String,
        result: Result<BranchCommits, String>,
    },
    /// The thread's whole patch, empty when it has no changes left.
    ThreadDiffLoaded {
        thread_id: String,
        diff: String,
    },
    ThreadDiffFailed {
        thread_id: String,
        error: String,
    },
    AttachmentUploadReady {
        local_id: String,
        attachment_id: String,
    },
    AttachmentUploadFailed {
        local_id: String,
        error: String,
    },
    AssetImageLoaded {
        cache_key: String,
        bytes: Vec<u8>,
    },
    AssetImageFailed {
        cache_key: String,
        error: String,
    },
    AssetHtmlLoaded {
        attachment_id: String,
        html: String,
    },
    AssetHtmlFailed {
        attachment_id: String,
        error: String,
    },
    /// `directory_path` is the folder listed (`""` for the root), or `None` for the whole index.
    ProjectEntriesLoaded {
        cwd: String,
        directory_path: Option<String>,
        entries: Vec<ProjectEntry>,
    },
    ProjectFolderFailed {
        cwd: String,
        directory_path: String,
    },
    ProjectFileLoaded {
        cwd: String,
        relative_path: String,
        contents: String,
        truncated: bool,
        read_only: bool,
    },
    ProjectFileLoadFailed {
        cwd: String,
        relative_path: String,
        error: String,
    },
    ProjectFileSaved(FileSave),
    ProjectFileSaveFailed {
        save: FileSave,
        failure: FileSaveFailure,
    },
    ProjectSearchLoaded {
        cwd: String,
        query: String,
        matches: Vec<ProjectContentMatch>,
    },
    VcsStatusLoaded {
        cwd: String,
        status: Box<VcsStatus>,
    },
    VcsStatusFailed {
        cwd: String,
        error: String,
    },
    VcsRefsLoaded {
        cwd: String,
        refs: Vec<VcsRef>,
    },
    /// A commit, push, pull or branch change ended, with what to tell the user.
    VcsActionFinished {
        cwd: String,
        result: Result<String, String>,
    },
    TerminalCleared {
        thread_id: String,
        terminal_id: String,
    },
    TerminalSnapshot {
        cwd: String,
        thread_id: String,
        terminal_id: String,
        history: String,
        status: String,
    },
    TerminalOutput {
        thread_id: String,
        terminal_id: String,
        data: String,
    },
    TerminalStatus {
        thread_id: String,
        terminal_id: String,
        status: String,
    },
    /// Terminals were opened, closed, or run something else now.
    TerminalsListed(Vec<TerminalListNews>),
    BrowserTabs {
        thread_id: String,
        list: BrowserTabList,
    },
    BrowserTabsChanged(Vec<BrowserNews>),
    BrowserTabOpened {
        thread_id: String,
        result: Result<Box<BrowserTab>, String>,
    },
    /// From the page that is being watched as `watch`.
    BrowserPage {
        watch: u64,
        news: PageEvent,
    },
    /// What listens on the server's machine.
    LocalSites(Vec<LocalSite>),
    BrowserDownloadSaved {
        to: std::path::PathBuf,
        result: Result<(), String>,
        /// Whether macOS checks the file before it first opens. Not every disk can keep that mark.
        quarantined: bool,
    },
    AuthAccessSnapshotLoaded(AuthAccessSnapshot),
    AuthClientUpserted(Box<AuthClientSession>),
    AuthClientRemoved(String),
    AuthPairingLinkUpserted(Box<AuthPairingLink>),
    AuthPairingLinkRemoved(String),
    PairingCodeCreated(AuthPairingCredentialResult),
    PeerLinksLoaded(Vec<PeerLinkSummary>),
    PeerLinksFailed(String),
    PeerLinkCreated {
        request_id: u64,
        result: Result<Box<PeerLinkSummary>, String>,
    },
    PeerLinkRemoved {
        environment_id: String,
        result: Result<crate::protocol::PeerLinkUnlinkOutcome, String>,
    },
    PeerLinkPairingCodeMinted {
        request_id: u64,
        result: Result<String, String>,
    },
    GuestShareCreated {
        thread_id: String,
        result: Result<GuestShareResult, String>,
    },
    GuestShareClosed {
        thread_id: String,
        result: Result<(), String>,
    },
    GuestSharesLoaded(Result<Vec<GuestShareListEntry>, String>),
    ThreadWorkspaceMoved {
        thread_id: String,
        destination_label: String,
        result: Result<(String, String), String>,
    },
    ThreadHandoffOptionsLoaded {
        thread_id: String,
        result: Result<ThreadHandoffOptionsResult, String>,
    },
    ThreadHandoffStarted {
        thread_id: String,
        result: Result<ThreadHandoff, String>,
    },
    ThreadHandoffCancelled {
        thread_id: String,
        result: Result<(), String>,
    },
    ThreadHandoffAdopted {
        thread_id: String,
        result: Result<(), String>,
    },
    PullRequestsLoaded {
        result: PullRequestListResult,
        merge: bool,
        refresh_epoch: u64,
        /// Continuation request for truncated `"open"` PR pages (`nextCursors`), when more open
        /// PRs remain on the host.
        next_page: Option<Box<ClientCommand>>,
    },
    PullRequestsFailed {
        refresh_epoch: u64,
        error: String,
    },
    PullRequestsInvalidated {
        detail_only_key: Option<String>,
    },
    PullRequestDetailLoaded {
        key: String,
        detail: Box<PullRequestDetail>,
    },
    /// The server says that pull requests changed.
    PullRequestsChanged(Box<PullRequestRefresh>),
    /// `None` when this host has no way to read them by themselves.
    PullRequestChecksLoaded {
        key: String,
        checks: Option<PullRequestChecks>,
    },
    PullRequestStackLoaded {
        key: String,
        stack: Option<PullRequestStack>,
    },
    PullRequestStackFailed {
        key: String,
        error: String,
    },
    PullRequestPreviewLoaded {
        key: String,
        preview: Box<PullRequestPreview>,
    },
    PullRequestPreviewFailed {
        key: String,
    },
    PullRequestSummaryLoaded {
        key: String,
        summary: Box<PullRequestEntry>,
    },
    PullRequestActivityLoaded {
        key: String,
        activity: PullRequestActivity,
    },
    PullRequestActivityFailed {
        key: String,
        error: String,
    },
    PullRequestDiffLoaded {
        key: String,
        diff: PullRequestDiffResult,
    },
    PullRequestDiffFailed {
        key: String,
        error: String,
    },
    PullRequestDetailFailed {
        key: String,
        error: String,
    },
    PullRequestActionDone {
        key: String,
        message: String,
        summary: Option<Box<PullRequestEntry>>,
        /// What came of it, when it asked to merge.
        merge: Option<MergeOutcome>,
    },
    PullRequestActionFailed {
        key: String,
        error: String,
    },
    PullRequestFilesViewedLoaded {
        key: String,
        head_generation: u64,
        result: Result<Box<PullRequestFilesViewedResult>, String>,
    },
    PullRequestFilesViewedSaved {
        key: String,
        head_generation: u64,
        files: Vec<(String, bool)>,
        result: Result<(), String>,
    },
    PullRequestReviewGuideLoaded {
        key: String,
        head_generation: u64,
        result: Result<Box<PullRequestReviewGuideResult>, String>,
    },
    PullRequestArtifactsLoaded {
        key: String,
        page: u32,
        head_generation: u64,
        result: Result<Box<PullRequestArtifacts>, String>,
    },
    IssuesLoaded {
        result: IssueListResult,
        merge: bool,
        refresh_epoch: u64,
    },
    IssuesFailed {
        refresh_epoch: u64,
        error: String,
    },
    IssueDetailLoaded {
        key: String,
        generation: u64,
        detail: Box<IssueDetail>,
    },
    IssueDetailFailed {
        key: String,
        generation: u64,
        error: String,
    },
    IssueActionDone {
        key: String,
        notice: String,
    },
    IssueActionFailed {
        key: String,
        error: String,
    },
    IssueLinkedThreadsLoaded {
        key: String,
        result: Result<Vec<IssueLinkedThread>, String>,
    },
    ThreadIssueLinkFinished {
        thread_id: String,
        linked: bool,
        result: Result<(), String>,
    },
    WorkflowsLoaded(WorkflowRunsSnapshot),
    WorkflowsFailed(String),
    WorkflowQuestionAnswered {
        run_id: String,
        name: String,
        result: Result<(), String>,
    },
    WorkflowDefinitionsLoaded(Result<Box<WorkflowDefinitionFiles>, String>),
    WorkflowDefinitionSaved {
        name: String,
        result: Result<WorkflowDefinitionChangeResult, String>,
    },
    WorkflowDefinitionDeleted {
        name: String,
        result: Result<WorkflowDefinitionChangeResult, String>,
    },
    ScheduledTasksLoaded(ScheduledTaskListResult),
    ScheduledTasksFailed(String),
    ScheduledTaskSaved(Result<(), String>),
    /// How asking for a run right now went.
    ScheduledTaskStarted {
        id: String,
        result: Result<Option<Box<crate::protocol::ScheduledTaskSummary>>, String>,
    },
    ScheduledTaskWebhookTokenRotated {
        id: String,
        result: Result<Box<crate::protocol::ScheduledTaskSummary>, String>,
    },
    ScheduledTaskWebhookDeliveriesLoaded {
        id: String,
        result: Result<Vec<ScheduledTaskWebhookDeliverySummary>, String>,
    },
    ScheduledTaskWebhookDeliveryLoaded {
        id: String,
        delivery_id: String,
        result: Result<Box<ScheduledTaskWebhookDelivery>, String>,
    },
    UsageSummaryLoaded(Box<UsageSummary>),
    UsageSummaryFailed {
        bounds: Box<UsageWindowBounds>,
        error: String,
    },
    StatusBarUsageLoaded(Option<Box<UsageSummary>>),
    ProviderLimitsRefreshed(Result<(), String>),
    RecapUsageLoaded {
        id: uuid::Uuid,
        summary: Option<Box<UsageSummary>>,
    },
    WrappedHistoryLoaded(Result<Box<WrappedHistory>, String>),
    Notice(String),
    Error(String),
    /// A port could not be forwarded. The tunnel and the session are unaffected.
    SshForwardFailed(String),
    Disconnected,
    /// The worker is past the connection [`ClientCommand::CancelConnect`] gave up on. Every
    /// event before this one may still be about it.
    ConnectCancelled,
}

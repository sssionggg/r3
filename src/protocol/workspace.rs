#![forbid(unsafe_code)]

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsWorkingFile {
    pub path: String,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsWorkingTree {
    #[serde(default)]
    pub files: Vec<VcsWorkingFile>,
    /// There are too many files for the server to list.
    #[serde(default)]
    pub files_omitted: Option<bool>,
    #[serde(default)]
    pub file_count: Option<usize>,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsPrSummary {
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsBranchChanges {
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub insertions: usize,
    #[serde(default)]
    pub deletions: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsStatus {
    #[serde(default)]
    pub is_repo: bool,
    /// The branch, or `None` when a commit is checked out without one.
    #[serde(default)]
    pub ref_name: Option<String>,
    #[serde(default)]
    pub is_default_ref: Option<bool>,
    #[serde(default)]
    pub has_working_tree_changes: bool,
    #[serde(default)]
    pub working_tree: VcsWorkingTree,
    #[serde(default)]
    pub branch_changes: Option<VcsBranchChanges>,
    #[serde(default)]
    pub ahead_count: usize,
    #[serde(default)]
    pub behind_count: usize,
    #[serde(default)]
    pub ahead_of_default_count: usize,
    #[serde(default)]
    pub pr: Option<VcsPrSummary>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRef {
    pub name: String,
    #[serde(default)]
    pub current: bool,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_remote: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsListRefsResult {
    #[serde(default)]
    pub refs: Vec<VcsRef>,
    #[serde(default)]
    pub branches: Vec<VcsRef>,
}

impl VcsListRefsResult {
    pub fn into_refs(self) -> Vec<VcsRef> {
        if !self.refs.is_empty() {
            self.refs
        } else {
            self.branches
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ProjectEntryKind {
    #[default]
    File,
    Directory,
}

impl ProjectEntryKind {
    pub fn is_dir(self) -> bool {
        matches!(self, Self::Directory)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

impl PartialEq<&str> for ProjectEntryKind {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for ProjectEntryKind {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl From<&str> for ProjectEntryKind {
    fn from(s: &str) -> Self {
        if s == "directory" {
            Self::Directory
        } else {
            Self::File
        }
    }
}

impl<'de> Deserialize<'de> for ProjectEntryKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KindVisitor;
        impl serde::de::Visitor<'_> for KindVisitor {
            type Value = ProjectEntryKind;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("\"file\" or \"directory\"")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ProjectEntryKind::from(v))
            }
        }
        deserializer.deserialize_str(KindVisitor)
    }
}

impl Serialize for ProjectEntryKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    pub path: String,
    #[serde(default)]
    pub kind: ProjectEntryKind,
    #[serde(default)]
    pub ignored: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntriesResult {
    #[serde(default)]
    pub entries: Vec<ProjectEntry>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFileReadResult {
    pub relative_path: String,
    pub contents: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub read_only: bool,
    /// False only for a file read with `allowMissing` that is not there.
    #[serde(default = "super::default_true_proto")]
    pub exists: bool,
}

/// Names a file's text the way the server does (`packages/shared/src/fileContentRevision.ts`): its
/// length in UTF-16 units and its SHA-256.
pub fn file_content_revision(contents: &str) -> String {
    let hash = ring::digest::digest(&ring::digest::SHA256, contents.as_bytes());
    let mut revision = format!("{}:", contents.encode_utf16().count());
    for byte in hash.as_ref() {
        let _ = write!(revision, "{byte:02x}");
    }
    revision
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContentMatch {
    pub path: String,
    pub line_number: usize,
    pub line_content: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSearchContentsResult {
    #[serde(default)]
    pub matches: Vec<ProjectContentMatch>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTurnRepositoryDiff {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub repository_path: String,
    #[serde(default)]
    pub relative_path: String,
    #[serde(default)]
    pub diff: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDiffResponse {
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub repositories: Vec<ThreadTurnRepositoryDiff>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct TokenExchangeResponse {
    pub access_token: String,
    #[serde(default)]
    pub expires_in: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketTicketResponse {
    pub ticket: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionState {
    #[serde(default)]
    pub authenticated: bool,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub session_method: Option<String>,
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    #[serde(default)]
    pub permissions: Option<Vec<String>>,
    #[serde(default)]
    pub expires_at: Option<String>,
    /// True when the server's `/api/auth/session` probe failed so client-side `can()` fails closed
    /// instead of assuming an open unauthenticated server.
    #[serde(skip)]
    pub unknown: bool,
}

impl AuthSessionState {
    pub fn unknown() -> Self {
        Self {
            unknown: true,
            ..Self::default()
        }
    }
    /// Mirrors `sessionGrantsScope` in `packages/contracts/src/auth.ts`.
    pub fn grants_scope(&self, scope: &str) -> bool {
        if !self.authenticated {
            return false;
        }
        if let Some(perms) = self.permissions.as_ref() {
            return perms.iter().any(|s| s == scope);
        }
        if let Some(scopes) = self.scopes.as_ref() {
            if scopes.iter().any(|s| s == scope) {
                return true;
            }
            let legacy_parent = match scope {
                "filesystem:read" | "diagnostics:read" => Some("orchestration:read"),
                "settings:write"
                | "providers:manage"
                | "environment:maintain"
                | "preview:operate"
                | "source-control:write"
                | "filesystem:write" => Some("orchestration:operate"),
                "terminal:read" => Some("terminal:operate"),
                _ => None,
            };
            if let Some(parent) = legacy_parent {
                return scopes.iter().any(|s| s == parent);
            }
        }
        false
    }

    pub fn effective_scopes(&self) -> Vec<String> {
        self.permissions
            .clone()
            .or_else(|| self.scopes.clone())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthClientMetadata {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub ip_address: Option<String>,
    #[serde(default)]
    pub device_type: String,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub browser: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConnectDeviceRequest {
    pub verification_code: String,
    #[serde(default)]
    pub client: Option<AuthClientMetadata>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPairingLink {
    pub id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub connect_device_request: Option<AuthConnectDeviceRequest>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthConnectDevice {
    pub proof_key_thumbprint: String,
    pub verification_code: String,
    #[serde(default)]
    pub client: Option<AuthClientMetadata>,
    #[serde(default)]
    pub approved_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthClientSession {
    pub session_id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub client: AuthClientMetadata,
    #[serde(default)]
    pub issued_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub current: bool,
    /// Device key the session is bound to (`AuthConnectDevice` names it too). Revoking it ends
    /// every session of that key.
    #[serde(default)]
    pub proof_key_thumbprint: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthAccessSnapshot {
    #[serde(default)]
    pub pairing_links: Vec<AuthPairingLink>,
    #[serde(default)]
    pub client_sessions: Vec<AuthClientSession>,
    #[serde(default)]
    pub connect_devices: Vec<AuthConnectDevice>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthPairingCredentialResult {
    pub id: String,
    pub credential: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default)]
    pub access: Option<String>,
}

/// Outcome of `peerLinks.unlink`, reporting whether the local record was removed and whether
/// the remote peer also revoked its token (`endedThere`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerLinkUnlinkOutcome {
    pub removed: bool,
    pub ended_there: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum PeerLinkAccess {
    ReadOnly,
    #[default]
    ApprovalRequired,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl PeerLinkAccess {
    pub const ALL: [Self; 5] = [
        Self::ReadOnly,
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    pub fn from_wire(raw: &str) -> Self {
        match raw.trim() {
            "read-only" => Self::ReadOnly,
            "approval-required" => Self::ApprovalRequired,
            "auto-accept-edits" => Self::AutoAcceptEdits,
            "auto" => Self::Auto,
            "full-access" => Self::FullAccess,
            _ => Self::ApprovalRequired,
        }
    }

    pub fn as_wire(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::ApprovalRequired => "Approval required",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read projects and threads. Cannot start, message, or change anything.",
            Self::ApprovalRequired => "Ask before editing files or running shell commands.",
            Self::AutoAcceptEdits => "Accept file edits automatically; ask before running commands.",
            Self::Auto => "Edit files and run safe commands inside the workspace without asking.",
            Self::FullAccess => "Unrestricted agent execution and delegation on this machine.",
        }
    }

    /// 0..=4 ordinal level matching the 5-bar access meter.
    pub fn level(self) -> usize {
        match self {
            Self::ReadOnly => 0,
            Self::ApprovalRequired => 1,
            Self::AutoAcceptEdits => 2,
            Self::Auto => 3,
            Self::FullAccess => 4,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerLinkHealth {
    Reachable { expires_in_days: Option<i64> },
    Unreachable { detail: Option<String> },
    Failing { detail: String },
    Expired,
}

impl PeerLinkHealth {
    pub fn needs_attention(&self) -> bool {
        !matches!(self, Self::Reachable { expires_in_days: None })
    }

    /// Worst first: expired(0) < failing(1) < unreachable(2) < expiring(3) < healthy(4).
    pub fn trouble_rank(&self) -> u8 {
        match self {
            Self::Expired => 0,
            Self::Failing { .. } => 1,
            Self::Unreachable { .. } => 2,
            Self::Reachable { expires_in_days: Some(_) } => 3,
            Self::Reachable { expires_in_days: None } => 4,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Expired => "Expired".to_owned(),
            Self::Failing { .. } => "Failing".to_owned(),
            Self::Unreachable { .. } => "Not answering".to_owned(),
            Self::Reachable { expires_in_days: Some(days) } => {
                if *days <= 1 {
                    "Expires in 1 day".to_owned()
                } else {
                    format!("Expires in {days} days")
                }
            }
            Self::Reachable { expires_in_days: None } => "Reachable".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PeerLinkSummary {
    pub environment_id: String,
    pub label: String,
    #[serde(default)]
    pub urls: Vec<String>,
    #[serde(default)]
    pub access: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub linked_at: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub last_reached_at: Option<String>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl PeerLinkSummary {
    pub fn access_level(&self) -> PeerLinkAccess {
        PeerLinkAccess::from_wire(&self.access)
    }

    /// Computes health matching `peerLinkHealth()` in `packages/client-runtime/src/state/peerLinks.ts`.
    pub fn health_at(&self, now_secs: i64) -> PeerLinkHealth {
        const EXPIRY_WARNING_DAYS: i64 = 5;
        let expires_secs = (!self.expires_at.trim().is_empty())
            .then(|| self.expires_at.parse::<jiff::Timestamp>().ok())
            .flatten()
            .map(jiff::Timestamp::as_second);
        if self.status == "expired" || expires_secs.is_some_and(|exp| exp <= now_secs) {
            return PeerLinkHealth::Expired;
        }
        if self.status == "unreachable" {
            return PeerLinkHealth::Unreachable {
                detail: self.last_error.clone(),
            };
        }
        if let Some(detail) = self.last_error.as_ref().filter(|e| !e.trim().is_empty()) {
            return PeerLinkHealth::Failing { detail: detail.clone() };
        }
        let expires_in_days = expires_secs.and_then(|exp| {
            let secs = exp.saturating_sub(now_secs);
            let days = (secs + 86_399) / 86_400;
            (days <= EXPIRY_WARNING_DAYS).then_some(days.max(1))
        });
        PeerLinkHealth::Reachable { expires_in_days }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestShareResult {
    pub url: String,
}

/// One active guest share returned by `guestShare.list` (`packages/contracts/src/guestShare.ts`).
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GuestShareListEntry {
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub share_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub guest_name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestShareListResult {
    #[serde(default)]
    pub shares: Vec<GuestShareListEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestActor {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestLabel {
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStackMembership {
    pub number: u64,
    pub position: u64,
    pub size: u64,
    #[serde(default)]
    pub base: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStackLayer {
    pub number: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub is_draft: Option<bool>,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStack {
    #[serde(default)]
    pub id: String,
    pub number: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub base: String,
    #[serde(default)]
    pub layers: Vec<PullRequestStackLayer>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestStackHead {
    pub number: u64,
    pub head_sha: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMergeCapabilities {
    #[serde(default)]
    pub merge: bool,
    #[serde(default)]
    pub squash: bool,
    #[serde(default)]
    pub rebase: bool,
    #[serde(default, rename = "fast-forward")]
    pub fast_forward: Option<bool>,
}

impl PullRequestMergeCapabilities {
    pub fn allows(&self, method: &str) -> bool {
        match method {
            "merge" => self.merge,
            "squash" => self.squash,
            "rebase" => self.rebase,
            "fast-forward" => self.fast_forward.unwrap_or(false),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMergeQueueEntry {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub position: usize,
}

impl PullRequestMergeQueueEntry {
    pub fn state_label(&self) -> &'static str {
        match self.state.to_ascii_lowercase().replace('_', "-").as_str() {
            "queued" => "waiting",
            "mergeable" => "ready to merge",
            "unmergeable" => "cannot merge",
            "locked" => "locked",
            _ => "awaiting checks",
        }
    }

    pub fn is_unmergeable(&self) -> bool {
        self.state.eq_ignore_ascii_case("unmergeable")
    }

    pub fn badge_label(&self) -> String {
        let st = self.state_label();
        if self.position > 0 {
            format!("Queued (#{}, {st})", self.position)
        } else {
            format!("Queued ({st})")
        }
    }

    pub fn short_label(&self) -> String {
        let st = self.state_label();
        if self.position > 0 {
            format!("Queued #{} · {st}", self.position)
        } else {
            format!("Queued · {st}")
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestMergeQueueRemoval {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub removed_at: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Concise header pill label when a PR is in a host merge queue or has auto-merge armed.
pub fn auto_merge_badge_label(
    merge_queue: Option<&PullRequestMergeQueueEntry>,
    auto_merge_method: Option<&str>,
) -> String {
    if let Some(mq) = merge_queue {
        return mq.badge_label();
    }
    match auto_merge_method.map(str::to_ascii_lowercase).as_deref() {
        Some("squash") => "Auto-merge (squash)".to_owned(),
        Some("rebase") => "Auto-merge (rebase)".to_owned(),
        Some("fast-forward") => "Auto-merge (fast-forward)".to_owned(),
        Some("merge") => "Auto-merge (merge)".to_owned(),
        _ => "Auto-merge".to_owned(),
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestEntry {
    #[serde(default)]
    pub stack: Option<Box<PullRequestStackMembership>>,
    #[serde(default)]
    pub viewer: Option<String>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_title: String,
    #[serde(default)]
    pub repository: String,
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author: Option<Box<PullRequestActor>>,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default, alias = "mergeable")]
    pub mergeability: String,
    #[serde(default)]
    pub rebase_required: Option<bool>,
    #[serde(default)]
    pub viewer_review_requested: bool,
    #[serde(default)]
    pub checks_state: Option<String>,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub merged_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub auto_merge_enabled: Option<bool>,
    #[serde(default)]
    pub auto_merge_method: Option<String>,
    #[serde(default)]
    pub merge_queue: Option<Box<PullRequestMergeQueueEntry>>,
}

impl PullRequestEntry {
    pub fn key(&self) -> String {
        pr_identity_key(Some(self.host.as_str()), &self.repository, self.number)
    }
}

/// Stable PR cache & selection identity key. Preserves `owner/repo#N` on default `github.com`
/// (or omitted host) and prefixes `{host}/` for enterprise/self-hosted hosts so identical
/// `owner/repo#N` on different hosts never collide.
pub fn pr_identity_key(host: Option<&str>, repository: &str, number: u64) -> String {
    let host = host.map(str::trim).filter(|h| !h.is_empty() && !h.eq_ignore_ascii_case("github.com"));
    match host {
        Some(h) => format!("{}/{repository}#{number}", h.to_ascii_lowercase()),
        None => format!("{repository}#{number}"),
    }
}

/// Zero-allocation comparison against a lowercase hyphenated token (`_`/`-` and ASCII case folded).
#[inline]
pub fn pr_token_eq(state: Option<&str>, target: &str) -> bool {
    let Some(raw) = state.map(str::trim) else {
        return target.is_empty();
    };
    let a = raw.as_bytes();
    let b = target.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(&x, &y)| {
        let fx = if x == b'_' { b'-' } else { x.to_ascii_lowercase() };
        fx == y
    })
}

/// Whether a PR `mergeability` or GitHub `mergeStateStatus` token indicates merge conflicts.
#[inline]
pub fn pr_mergeability_is_conflicting(mergeability: Option<&str>) -> bool {
    pr_token_eq(mergeability, "conflicting") || pr_token_eq(mergeability, "dirty")
}

/// Whether a PR `mergeability` or GitHub `mergeStateStatus` token indicates a blocked merge gate.
#[inline]
pub fn pr_mergeability_is_blocked(mergeability: Option<&str>) -> bool {
    pr_token_eq(mergeability, "blocked")
}

/// Whether a PR's mergeability, `rebase_required`, or `base_comparison` indicates it is behind base.
#[inline]
pub fn pr_is_behind(
    mergeability: Option<&str>,
    rebase_required: Option<bool>,
    base_comparison: Option<&str>,
) -> bool {
    rebase_required == Some(true)
        || pr_token_eq(mergeability, "behind")
        || pr_token_eq(base_comparison, "behind")
}

/// Whether a `mergeability` string carries a concrete (non-empty, non-`unknown`) value.
#[inline]
pub fn pr_mergeability_is_known(mergeability: Option<&str>) -> bool {
    mergeability
        .map(str::trim)
        .is_some_and(|m| !m.is_empty() && !m.eq_ignore_ascii_case("unknown"))
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListProjectError {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_title: String,
    #[serde(default)]
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestListResult {
    #[serde(default)]
    pub viewers: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub entries: Vec<PullRequestEntry>,
    #[serde(default)]
    pub errors: Vec<PullRequestListProjectError>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub next_cursors: std::collections::HashMap<String, String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
}

/// What a check's status means, in whichever spelling it came: `action_required` and
/// `action-required` are the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Passed,
    Failed,
    Cancelled,
    /// Waiting for a person, such as an approval on the host.
    ActionRequired,
    Pending,
    Skipped,
    /// Ended without passing or failing.
    Finished,
}

impl CheckOutcome {
    pub fn of(status: &str) -> Self {
        match status.to_ascii_lowercase().replace('_', "-").as_str() {
            "success" | "passed" => Self::Passed,
            "failure" | "failed" | "error" | "timed-out" | "startup-failure" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            "action-required" => Self::ActionRequired,
            "pending" | "queued" | "in-progress" | "running" | "waiting" | "requested"
            | "expected" => Self::Pending,
            "skipped" => Self::Skipped,
            _ => Self::Finished,
        }
    }

    /// Whether the check keeps the pull request from being ready until someone acts on it.
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled | Self::ActionRequired)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Passed => "Passed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::ActionRequired => "Needs action",
            Self::Pending => "Running",
            Self::Skipped => "Skipped",
            Self::Finished => "Finished",
        }
    }
}

impl PullRequestCheck {
    pub fn outcome(&self) -> CheckOutcome {
        CheckOutcome::of(&self.status)
    }

    /// The checks in one word, as the lists of pull requests have it.
    pub fn overall(checks: &[Self]) -> Option<&'static str> {
        let any = |wanted: &[CheckOutcome]| checks.iter().any(|c| wanted.contains(&c.outcome()));
        if checks.is_empty() {
            None
        } else if any(&[CheckOutcome::Failed, CheckOutcome::Cancelled]) {
            Some("failing")
        } else if any(&[CheckOutcome::Pending, CheckOutcome::ActionRequired]) {
            Some("pending")
        } else {
            Some("passing")
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestComment {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub review_state: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCommit {
    #[serde(default)]
    pub sha: String,
    #[serde(default)]
    pub message_headline: String,
    #[serde(default)]
    pub author_name: Option<String>,
    #[serde(default)]
    pub committed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCapabilities {
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub merge_methods: Vec<String>,
    #[serde(default)]
    pub review: Option<PullRequestReviewCapabilities>,
    #[serde(default)]
    pub stacks: Option<bool>,
    #[serde(default)]
    pub stack_actions: Option<bool>,
    #[serde(default)]
    pub stack_auto_merge: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewCapabilities {
    /// Whether a comment can go on a line of the diff.
    #[serde(default)]
    pub inline_comment: bool,
    /// Whether it can go on several lines.
    #[serde(default)]
    pub range_comment: Option<bool>,
    #[serde(default)]
    pub verdicts: Vec<String>,
    #[serde(default)]
    pub reply: bool,
    #[serde(default)]
    pub resolve: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestViewerPermissions {
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub verdicts: Vec<String>,
    #[serde(default)]
    pub comment: Option<bool>,
    #[serde(default)]
    pub resolve: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestPreview {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: Option<String>,
}

/// The part of the pull request a `pullRequests.runAction` answers with that says what the action
/// led to. A merge that succeeded can have only queued the pull request, or turned on auto-merge.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestActionSummary {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub auto_merge_enabled: Option<bool>,
    #[serde(default)]
    pub merge_queue: Option<PullRequestMergeQueueEntry>,
}

/// What came of asking to merge a pull request.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged,
    /// In the host's merge queue, at this position if it said one.
    Queued(Option<u64>),
    /// The host merges it once its requirements are met.
    AutoMerge,
    /// The host took the request without saying whether it merged.
    #[default]
    Requested,
}

impl MergeOutcome {
    pub fn of(summary: Option<&PullRequestActionSummary>) -> Self {
        let Some(summary) = summary else {
            return Self::Requested;
        };
        if summary.state == "merged" {
            Self::Merged
        } else if let Some(entry) = &summary.merge_queue {
            Self::Queued((entry.position > 0).then_some(entry.position as u64))
        } else if summary.auto_merge_enabled == Some(true) {
            Self::AutoMerge
        } else {
            Self::Requested
        }
    }

    pub fn notice(self, number: u64) -> String {
        match self {
            Self::Merged => format!("Merged PR #{number}"),
            Self::Queued(Some(position)) => {
                format!("Merge requested. PR #{number} is number {position} in the merge queue.")
            }
            Self::Queued(None) => format!("Merge requested. PR #{number} is in the merge queue."),
            Self::AutoMerge => {
                format!("Merge requested. PR #{number} merges once its requirements are met.")
            }
            Self::Requested => format!("Merge requested for PR #{number}"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    #[serde(default)]
    pub provider: String,
    /// When the host said so, in milliseconds.
    #[serde(default)]
    pub observed_at: Option<f64>,
    #[serde(default)]
    pub capabilities: Option<PullRequestCapabilities>,
    #[serde(default)]
    pub merge_capabilities: Option<PullRequestMergeCapabilities>,
    #[serde(default)]
    pub viewer_permissions: Option<PullRequestViewerPermissions>,
    #[serde(default)]
    pub stack: Option<PullRequestStackMembership>,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_title: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    #[serde(default)]
    pub mergeability: String,
    #[serde(default)]
    pub rebase_required: Option<bool>,
    #[serde(default)]
    pub base_comparison: Option<String>,
    #[serde(default)]
    pub merge_state_status: Option<String>,
    #[serde(default)]
    pub additions: usize,
    #[serde(default)]
    pub deletions: usize,
    #[serde(default)]
    pub changed_files: usize,
    #[serde(default)]
    pub head_branch: String,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub merged_at: Option<String>,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub reviewers: Vec<PullRequestActor>,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub checks: Vec<PullRequestCheck>,
    #[serde(default)]
    pub review_decision: Option<String>,
    #[serde(default)]
    pub auto_merge_enabled: Option<bool>,
    #[serde(default)]
    pub auto_merge_method: Option<String>,
    /// The host refuses an immediate merge until every thread is resolved; auto-merge can still be armed.
    #[serde(default)]
    pub unresolved_threads_block_merge: Option<bool>,
    #[serde(default)]
    pub merge_queue: Option<PullRequestMergeQueueEntry>,
    #[serde(default)]
    pub merge_queue_removal: Option<PullRequestMergeQueueRemoval>,
}

impl PullRequestDetail {
    pub fn non_merged_queue_removal(&self) -> Option<&PullRequestMergeQueueRemoval> {
        self.merge_queue_removal.as_ref().filter(|rem| {
            rem.reason
                .as_deref()
                .is_none_or(|r| !r.eq_ignore_ascii_case("merged"))
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestActivity {
    #[serde(default)]
    pub comments: Vec<PullRequestComment>,
    #[serde(default)]
    pub comment_count: usize,
    #[serde(default)]
    pub review_threads: Vec<PullRequestReviewThread>,
    #[serde(default)]
    pub commits: Vec<PullRequestCommit>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewThread {
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
    /// `left` for the base's version of the file, `right` for the pull request's.
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub is_resolved: bool,
    #[serde(default)]
    pub is_outdated: bool,
    #[serde(default)]
    pub comments: Vec<PullRequestComment>,
    #[serde(default)]
    pub comment_count: Option<usize>,
    #[serde(default)]
    pub can_resolve: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDiffResult {
    #[serde(default)]
    pub patch: String,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFileViewed {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFilesViewedResult {
    #[serde(default)]
    pub files: Vec<PullRequestFileViewed>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewGuideAttention {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewGuideFile {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewGuideStop {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub attention: Option<PullRequestReviewGuideAttention>,
    #[serde(default)]
    pub files: Vec<PullRequestReviewGuideFile>,
    #[serde(default)]
    pub questions: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewGuide {
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub stops: Vec<PullRequestReviewGuideStop>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "_tag")]
pub enum PullRequestReviewGuideRun {
    #[serde(rename_all = "camelCase")]
    Running {
        #[serde(default)]
        head_sha: String,
        #[serde(default)]
        started_at: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        #[serde(default)]
        head_sha: String,
        #[serde(default)]
        failed_at: String,
        #[serde(default)]
        detail: String,
    },
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewGuideResult {
    #[serde(default)]
    pub guide: Option<PullRequestReviewGuide>,
    #[serde(default)]
    pub run: Option<PullRequestReviewGuideRun>,
    #[serde(default)]
    pub current_head_sha: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestArtifactItem {
    #[serde(default)]
    pub number: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub markdown: Option<String>,
    #[serde(default)]
    pub html_updated_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestArtifacts {
    #[serde(default)]
    pub items: Vec<PullRequestArtifactItem>,
    #[serde(default)]
    pub has_next_page: bool,
    #[serde(default)]
    pub html: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueState {
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueEntry {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_title: String,
    #[serde(default)]
    pub tracker: String,
    /// The tracker's own server. A server that hosts more than one needs it to find the issue.
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub display_key: String,
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    #[serde(default)]
    pub state: IssueState,
    #[serde(default)]
    pub labels: Vec<PullRequestLabel>,
    #[serde(default)]
    pub comment_count: usize,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueListResult {
    #[serde(default)]
    pub entries: Vec<IssueEntry>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueCapabilities {
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub edit: bool,
    #[serde(default)]
    pub comment: bool,
    #[serde(default)]
    pub labels: bool,
    #[serde(default)]
    pub assignees: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueViewerPermissions {
    #[serde(default)]
    pub set_state: bool,
    #[serde(default)]
    pub comment: bool,
    #[serde(default)]
    pub edit: bool,
    #[serde(default)]
    pub labels: bool,
    #[serde(default)]
    pub assignees: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IssueLinkedThread {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub settled: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct IssueLinkedThreadsResult {
    #[serde(default)]
    pub threads: Vec<IssueLinkedThread>,
}

/// Everything `issues.detail` says of one issue that r3 shows.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    #[serde(flatten)]
    pub summary: IssueEntry,
    #[serde(default)]
    pub writable: Option<bool>,
    #[serde(default)]
    pub capabilities: Option<IssueCapabilities>,
    #[serde(default)]
    pub viewer_permissions: Option<IssueViewerPermissions>,
    #[serde(default)]
    pub states: Vec<IssueState>,
    #[serde(default)]
    pub assignees: Vec<PullRequestActor>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
    #[serde(default)]
    pub body: String,
    /// The newest comments, oldest of them first.
    #[serde(default)]
    pub comments: Vec<IssueComment>,
    /// Set when there are comments older than `comments`.
    #[serde(default)]
    pub comments_cursor: Option<String>,
    /// The tracker answered for the issue, but not for its comments.
    #[serde(default)]
    pub comments_unavailable: bool,
    #[serde(default)]
    pub linked_pull_requests: Vec<IssueLinkedPullRequest>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueComment {
    pub id: String,
    #[serde(default)]
    pub author: Option<PullRequestActor>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created_at: String,
    /// A note the issue's customer doesn't see.
    #[serde(default)]
    pub internal: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLinkedPullRequest {
    pub repository: String,
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub is_draft: bool,
    /// Merging it closes the issue, rather than only citing it.
    #[serde(default)]
    pub closes_issue: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowSummary {
    pub name: String,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub triggers: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRun {
    pub run_id: String,
    pub workflow: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowQuestion {
    pub run_id: String,
    pub name: String,
    #[serde(default)]
    pub request: Value,
    #[serde(default)]
    pub asked_at: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowChoice {
    pub value: String,
    pub description: Option<String>,
    /// The workflow only takes this choice with a reason.
    pub require_reason: bool,
}

/// What a workflow's question asks, read from its loosely typed `request`. Mirrors
/// `workflowQuestionAsk` in `packages/client-runtime/src/workflows.ts`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkflowAsk {
    pub title: String,
    pub body: Option<String>,
    pub choices: Vec<WorkflowChoice>,
    /// Label and web address.
    pub links: Vec<(String, String)>,
}

impl WorkflowQuestion {
    pub fn ask(&self) -> WorkflowAsk {
        fn list<'a>(from: &'a Value, key: &str) -> &'a [Value] {
            from.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
        }
        fn text(from: &Value, key: &str) -> Option<String> {
            let text = from.get(key).and_then(Value::as_str)?;
            (!text.trim().is_empty()).then(|| text.to_owned())
        }
        let details = list(&self.request, "choiceDetails");
        let choices = list(&self.request, "choices")
            .iter()
            .filter_map(Value::as_str)
            .map(|value| {
                let detail = details
                    .iter()
                    .find(|d| d.get("value").and_then(Value::as_str) == Some(value));
                WorkflowChoice {
                    value: value.to_owned(),
                    description: detail.and_then(|d| text(d, "description")),
                    require_reason: detail
                        .and_then(|d| d.get("requireReason"))
                        .and_then(Value::as_bool)
                        == Some(true),
                }
            })
            .collect();
        WorkflowAsk {
            title: text(&self.request, "title").unwrap_or_else(|| self.name.clone()),
            body: self.request.get("data").and_then(|data| text(data, "body")),
            choices,
            links: list(&self.request, "links")
                .iter()
                .filter_map(|link| {
                    let url = link.get("url").and_then(Value::as_str)?;
                    Some((text(link, "label")?, super::format::safe_external_url(url)?))
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionProblem {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionFile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub workflows: Vec<String>,
    #[serde(default)]
    pub problems: Vec<WorkflowDefinitionProblem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionFiles {
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub single: bool,
    #[serde(default)]
    pub files: Vec<WorkflowDefinitionFile>,
    #[serde(default)]
    pub problems: Vec<WorkflowDefinitionProblem>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDefinitionChangeResult {
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub problems: Vec<WorkflowDefinitionProblem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRunsSnapshot {
    #[serde(default)]
    pub workflows: Vec<WorkflowSummary>,
    #[serde(default)]
    pub runs: Vec<WorkflowRun>,
    #[serde(default)]
    pub questions: Vec<WorkflowQuestion>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskWebhookEndpoint {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub has_secret: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskWebhookDeliverySummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub received_at: String,
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub body_bytes: u64,
    #[serde(default)]
    pub outcome: String,
    #[serde(default)]
    pub signature_verified: bool,
    #[serde(default)]
    pub pending_window: Option<bool>,
    #[serde(default)]
    pub missing_fields: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskWebhookDelivery {
    #[serde(flatten)]
    pub summary: ScheduledTaskWebhookDeliverySummary,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub headers: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub body_truncated: bool,
    #[serde(default)]
    pub rendered_prompt: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskListWebhookDeliveriesResult {
    #[serde(default)]
    pub deliveries: Vec<ScheduledTaskWebhookDeliverySummary>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskGetWebhookDeliveryResult {
    #[serde(default)]
    pub delivery: ScheduledTaskWebhookDelivery,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub schedule: Value,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub thread_mode: Option<String>,
    #[serde(default)]
    pub send_mode: Option<String>,
    #[serde(default)]
    pub gate_script: Option<String>,
    #[serde(default)]
    pub webhook: Option<ScheduledTaskWebhookEndpoint>,
    #[serde(default)]
    pub next_run_at: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<String>,
    #[serde(default)]
    pub last_run_status: Option<String>,
    #[serde(default)]
    pub last_run_error: Option<String>,
    #[serde(default)]
    pub last_run_queued: Option<bool>,
    #[serde(default)]
    pub last_run_in_progress: Option<bool>,
    #[serde(default)]
    pub run_count: usize,
    #[serde(default)]
    pub blocked_by_policy: Option<String>,
    /// Where it runs. It goes back as it came, unless the user picks another place.
    #[serde(default)]
    pub workspace_strategy: Value,
    #[serde(default)]
    pub model_selection: Option<super::ModelSelection>,
    /// What its agent may do without asking.
    #[serde(default)]
    pub runtime_mode: String,
    #[serde(default)]
    pub interaction_mode: String,
}

impl ScheduledTaskSummary {
    /// Effective thread mode matching `scheduledTaskThreadMode` in `packages/contracts/src/scheduledTask.ts`.
    pub fn effective_thread_mode(&self) -> &str {
        self.thread_mode.as_deref().unwrap_or(if self.thread_id.is_some() {
            "continue"
        } else {
            "new_thread"
        })
    }

    /// Effective send mode matching `scheduledTaskEffectiveSendMode`.
    pub fn effective_send_mode(&self) -> &str {
        if self.effective_thread_mode() == "continue" {
            self.send_mode.as_deref().unwrap_or("queue")
        } else {
            "queue"
        }
    }

    pub fn is_webhook(&self) -> bool {
        self.schedule.get("type").and_then(Value::as_str) == Some("webhook")
            || self.webhook.is_some()
    }

    /// Whether this task continues running in an existing bound thread rather than creating fresh
    /// threads (matching `scheduledTaskThreadMode` in `packages/contracts/src/scheduledTask.ts`).
    pub fn bound_thread_id(&self) -> Option<&str> {
        if self.effective_thread_mode() == "new_thread" {
            None
        } else {
            self.thread_id.as_deref().filter(|id| !id.is_empty())
        }
    }
}

/// Names the days a task runs on, from their numbers with Sunday as `0`. No days means every day.
fn weekdays_label(days: &[Value]) -> String {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let picked: std::collections::BTreeSet<usize> = days
        .iter()
        .filter_map(Value::as_u64)
        .filter_map(|day| usize::try_from(day).ok())
        .filter(|day| *day < NAMES.len())
        .collect();
    if picked.is_empty() || picked.len() == NAMES.len() {
        "Daily".to_owned()
    } else if picked.iter().copied().eq(1..=5) {
        "Weekdays".to_owned()
    } else {
        picked.into_iter().map(|day| NAMES[day]).collect::<Vec<_>>().join(", ")
    }
}

impl ScheduledTaskSummary {
    pub fn schedule_label(&self) -> String {
        let Some(obj) = self.schedule.as_object() else {
            return "Scheduled".to_owned();
        };
        match obj.get("type").and_then(Value::as_str) {
            Some("interval") => {
                let ms = obj.get("everyMs").and_then(Value::as_u64).unwrap_or(60_000);
                let mins = (ms / 60_000).max(1);
                match mins {
                    1 => "Every minute".to_owned(),
                    60 => "Every hour".to_owned(),
                    1440 => "Every day".to_owned(),
                    _ if mins % 1440 == 0 => format!("Every {} days", mins / 1440),
                    _ if mins % 60 == 0 => format!("Every {} hours", mins / 60),
                    _ => format!("Every {mins} minutes"),
                }
            }
            Some("fixed_time") => {
                let tod = obj
                    .get("timeOfDay")
                    .and_then(Value::as_str)
                    .unwrap_or("09:00");
                let days = obj.get("weekdays").and_then(Value::as_array);
                format!("{} at {tod}", weekdays_label(days.map(Vec::as_slice).unwrap_or_default()))
            }
            Some("once") => {
                let at = obj.get("runAt").and_then(Value::as_str);
                at.map_or_else(|| "Once".to_owned(), |at| format!("Once, {}", super::format::format_day_and_time(at)))
            }
            Some("webhook") => "On a webhook".to_owned(),
            _ => "Scheduled".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskListResult {
    #[serde(default)]
    pub tasks: Vec<ScheduledTaskSummary>,
    #[serde(default)]
    pub time_zone: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTokenTotals {
    #[serde(default)]
    pub uncached_input_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
}

impl UsageTokenTotals {
    pub fn total_input(&self) -> u64 {
        self.uncached_input_tokens + self.cached_input_tokens + self.cache_creation_tokens
    }

    pub fn total_tokens(&self) -> u64 {
        self.total_input() + self.output_tokens
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCategoryCost {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default)]
    pub output: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    #[serde(default)]
    pub day: String,
    #[serde(default)]
    pub hour_start: Option<String>,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub totals: UsageTokenTotals,
    #[serde(default)]
    pub cost_usd: f64,
    /// The part of `cost_usd` from sessions T3 Code is known to have run. Absent when there is none.
    #[serde(default)]
    pub t3_cost_usd: Option<f64>,
    #[serde(default)]
    pub cache_savings_usd: f64,
    #[serde(default)]
    pub category_cost_usd: Option<UsageCategoryCost>,
    #[serde(default)]
    pub fast_cost_usd: Option<f64>,
    #[serde(default)]
    pub ultrafast_cost_usd: Option<f64>,
    #[serde(default)]
    pub speed_premium_usd: Option<f64>,
    #[serde(default)]
    pub cost_source: Option<String>,
    #[serde(default)]
    pub records: u64,
    #[serde(default)]
    pub unpriced_records: u64,
    #[serde(default)]
    pub unpriced_tokens: Option<u64>,
    #[serde(default)]
    pub sessions: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSourceFingerprint {
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub resolved_home_path: String,
    #[serde(default)]
    pub volume_id: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    #[serde(default)]
    pub fingerprint: UsageSourceFingerprint,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub scanned_files: u64,
    #[serde(default)]
    pub skipped_files: u64,
    #[serde(default)]
    pub malformed_records: u64,
    #[serde(default)]
    pub distinct_sessions: u64,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub refreshing: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UsagePricing {}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    #[serde(default)]
    pub contract_version: u32,
    #[serde(default)]
    pub read_at: String,
    #[serde(default)]
    pub time_zone: String,
    #[serde(default)]
    pub since_day: String,
    #[serde(default)]
    pub until_day: String,
    #[serde(default)]
    pub buckets: Vec<UsageBucket>,
    #[serde(default)]
    pub sources: Vec<UsageSource>,
    #[serde(default)]
    pub access_requests: Vec<serde::de::IgnoredAny>,
    #[serde(default)]
    pub pricing: Option<UsagePricing>,
    #[serde(default)]
    pub scan_duration_ms: u64,
}

impl UsageSummary {
    pub fn distinct_sessions(&self) -> u64 {
        self.sources.iter().map(|s| s.distinct_sessions).sum()
    }

    pub fn has_missing_sources(&self) -> bool {
        !self.access_requests.is_empty()
            || self
                .sources
                .iter()
                .any(|s| matches!(s.status.as_str(), "failed" | "partial"))
    }

    pub fn has_refreshing_source(&self) -> bool {
        self.sources.iter().any(|s| s.refreshing == Some(true))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageWindowBounds {
    pub since_day: String,
    pub until_day: String,
    pub time_zone: String,
    pub resolution: String,
    pub since_time: Option<String>,
    pub until_time: Option<String>,
}

impl UsageWindowBounds {
    pub fn matches(&self, summary: &UsageSummary) -> bool {
        summary.since_day == self.since_day
            && summary.until_day == self.until_day
            && summary.time_zone == self.time_zone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_entry_kind_round_trips_compactly() {
        let dir: ProjectEntry = serde_json::from_str(
            r#"{"path":"src","kind":"directory","parentPath":null}"#,
        )
        .unwrap();
        assert!(dir.kind.is_dir());
        assert_eq!(dir.kind, "directory");
        assert_eq!(dir.kind.as_str(), "directory");

        let file: ProjectEntry = serde_json::from_str(
            r#"{"path":"src/main.rs","kind":"file","parentPath":"src"}"#,
        )
        .unwrap();
        assert!(!file.kind.is_dir());
        assert_eq!(file.kind, "file");
        assert_eq!(serde_json::to_string(&dir.kind).unwrap(), "\"directory\"");
        assert_eq!(serde_json::to_string(&file.kind).unwrap(), "\"file\"");
    }
}

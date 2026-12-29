#![forbid(unsafe_code)]

//! App-global Master Control Center stream, Option D Split Rail state, inline approval expansion,
//! waiting-thread & preview prefetch queue, on-demand `+ New work` / `↪ Reply` composer banners,
//! keyboard triage (`j`/`k`/`r`/`e`/`Enter`), PR/CI high-signal flip detection, and metadata-only
//! local journal (`master-stream.json`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::attention::AttentionItem;
use super::work_news::{EnvThreadKey, Why};
use super::{ActiveModal, AppState, Reach, WorkspaceTab};
use crate::client::ClientCommand;
use crate::protocol::{
    ModelSelection, PullRequestEntry, ThreadShell, TimelineItem, is_runtime_request_pending,
    parse_iso8601_utc_ms, single_line_title,
};
use crate::storage::{app_file_path, load_json_from, write_private_atomic};
use crate::tracked::TrackedVec;

const MASTER_STREAM_FILE: &str = "master-stream.json";
const MAX_FEED_ENTRIES: usize = 250;
const FEED_RETENTION_MS: i64 = 14 * 24 * 60 * 60 * 1000;
const MAX_CONCURRENT_PREFETCHES: usize = 4;

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn norm_env_id(env_id: &str) -> String {
    let trimmed = env_id.trim();
    if trimmed.is_empty() {
        "local".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MasterStreamFilter {
    #[default]
    All,
    Actionable,
    Chat,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MasterRightTab {
    #[default]
    NeedsYou,
    Peek,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MasterCompactTab {
    #[default]
    Stream,
    NeedsYou,
    Peek,
}

#[derive(Clone, Debug)]
pub enum NeedsYouSlot {
    Live(AttentionItem),
    ResolvedPlaceholder { stable_key: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MasterPeekTarget {
    Thread { env_id: String, thread_id: String },
    Diff { env_id: String, thread_id: String },
    Recap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrFlipKind {
    ChecksFailed,
    ReadyToMerge,
    ChangesRequested,
    Merged,
}

impl PrFlipKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ChecksFailed => "CI failed",
            Self::ReadyToMerge => "Ready to merge",
            Self::ChangesRequested => "Changes requested",
            Self::Merged => "Merged",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MasterFeedKind {
    Finished {
        #[serde(default)]
        run_id: Option<String>,
        #[serde(default = "default_one")]
        count: u32,
        #[serde(default)]
        group_id: Option<String>,
        #[serde(default)]
        group_name: Option<String>,
    },
    Failed {
        #[serde(default)]
        run_id: Option<String>,
    },
    PlanReady {
        #[serde(default)]
        run_id: Option<String>,
    },
    Launched {
        #[serde(default)]
        batch_id: Option<String>,
        #[serde(default)]
        group_id: Option<String>,
        #[serde(default)]
        group_name: Option<String>,
    },
    PrChanged {
        repository: String,
        number: u64,
        change: PrFlipKind,
    },
}

fn default_one() -> u32 {
    1
}

/// Metadata-only entry persisted in `master-stream.json` (never stores secrets or message prose).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterFeedEntry {
    pub id: String,
    pub env_id: String,
    pub thread_id: String,
    pub kind: MasterFeedKind,
    pub happened_ms: i64,
    /// Anchor to the Master turn index (message count) when this event arrived so events stay
    /// interleaved chronologically between Master turns.
    #[serde(default)]
    pub after_master_msg_id: Option<String>,
    /// Whether this entry has already been included in a `<r3_master_context>` delta digest.
    #[serde(default)]
    pub disclosed_to_master: bool,
    /// Whether a newer entry for the same `(env_id, thread_id)` superseded this card.
    #[serde(default)]
    pub superseded: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct PersistedMasterStream {
    #[serde(default)]
    entries: Vec<MasterFeedEntry>,
}

/// Frozen snapshot of a visible stream row captured on the user's first keystroke into Master.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MasterStreamRef {
    pub env_id: String,
    pub thread_id: String,
    pub title: String,
    pub kind_label: String,
    pub pr_number: Option<u64>,
    pub happened_ms: i64,
}

/// Configuration for deterministic 0-token thread launches via the on-demand `+ New work` bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MasterLaunchDraft {
    pub env_id: Option<String>,
    pub project_id: Option<String>,
    pub use_worktree: bool,
    pub base_ref: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub runtime_mode: Option<String>,
    pub batch_models: Vec<ModelSelection>,
}

/// Target for direct 0-token reply/steer to any work thread on any connected server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MasterReplyTarget {
    pub env_id: String,
    pub thread_id: String,
    pub title: String,
    pub active_run_id: Option<String>,
    pub steer: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MasterComposerMode {
    #[default]
    Master,
    NewWork(MasterLaunchDraft),
    ReplyThread(MasterReplyTarget),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrSignalSnapshot {
    checks_failed: bool,
    ready_to_merge: bool,
    changes_requested: bool,
    merged: bool,
}

impl PrSignalSnapshot {
    fn from_entry(pr: &PullRequestEntry) -> Self {
        let merged = pr.state.eq_ignore_ascii_case("merged");
        let is_open = pr.state.eq_ignore_ascii_case("open");
        let checks_failed = matches!(
            pr.checks_state.as_deref(),
            Some("failing" | "failed" | "error" | "failure")
        );
        let changes_requested = matches!(
            pr.review_decision.as_deref(),
            Some("changes-requested" | "changes_requested" | "CHANGES_REQUESTED")
        );
        let approved = matches!(
            pr.review_decision.as_deref(),
            Some("approved" | "APPROVED")
        );
        let checks_green = matches!(
            pr.checks_state.as_deref(),
            Some("passing" | "passed" | "success" | "neutral" | "none")
        ) || pr.checks_state.is_none();
        let ready_to_merge = is_open && !pr.is_draft && approved && checks_green && !checks_failed;
        Self {
            checks_failed,
            ready_to_merge,
            changes_requested,
            merged,
        }
    }
}

/// App-global Master Control Center state (lives directly on `AppState`, never swapped away when
/// focusing another server).
pub struct MasterFeedState {
    pub entries: TrackedVec<MasterFeedEntry>,
    pub filter: MasterStreamFilter,
    pub right_tab: MasterRightTab,
    pub compact_tab: MasterCompactTab,
    pub peek_target: Option<MasterPeekTarget>,
    pub composer_mode: MasterComposerMode,
    pub working_popover_open: bool,
    /// User-dragged right split rail width (`None` uses smart responsive width).
    pub split_rail_width: Option<f32>,
    /// Expanded collapsed-receipt (`QuietBundle`) IDs in the Calm Inbox stream.
    pub expanded_quiet_bundles: HashSet<String>,
    /// Threads already preview-prefetched for a given `(env_id, thread_id, run_or_updated_key)`.
    preview_prefetched: HashSet<(String, String, String)>,
    /// Inline expanded approvals (explicitly toggled open by the user).
    pub expanded_approvals: HashSet<String>,
    /// Inline collapsed approvals (explicitly collapsed so auto-expand doesn't fight the user).
    pub collapsed_approvals: HashSet<String>,
    /// Hover-freeze on the Needs You rail so newly arriving blockers never shift buttons under
    /// the user's pointer.
    pub needs_you_hover_frozen: bool,
    pub frozen_needs_you_keys: Vec<String>,
    /// Visible stream references frozen at the user's first keystroke into Master composer.
    pub frozen_visible_refs: Option<Vec<MasterStreamRef>>,
    /// Number of Master messages when the last full workspace snapshot was injected (used to
    /// switch subsequent turns to compact delta digests until compaction/reset).
    pub last_full_snapshot_msg_count: Option<usize>,
    /// Count of `TimelineItem::Compaction` items seen on Home Master at last full snapshot.
    pub last_compaction_count: usize,
    /// Bounded queue of `(env_id, thread_id)` waiting on user action that need snapshot hydration.
    pub prefetch_queue: VecDeque<(String, String)>,
    pub prefetch_in_flight: HashSet<(String, String)>,
    pub prefetch_retries: HashMap<(String, String), u8>,
    /// Owning environment ID for each staged Master composer attachment (`local_id -> env_id`).
    pub attachment_envs: HashMap<String, String>,
    /// Which environments have already had their initial unread shells seeded.
    seeded_envs: HashSet<String>,
    /// Last known PR high-signal states for emitting real transitions only.
    pr_snapshots: HashMap<(String, String, u64), PrSignalSnapshot>,
    pr_seeded_envs: HashSet<String>,
    /// Local counter for monotonic ordering & memo invalidation.
    pub rev: u64,
    dirty: bool,
    last_save: Option<Instant>,
    pub persist_enabled: bool,
}

impl Default for MasterFeedState {
    fn default() -> Self {
        Self {
            entries: TrackedVec::default(),
            filter: MasterStreamFilter::All,
            right_tab: MasterRightTab::NeedsYou,
            compact_tab: MasterCompactTab::Stream,
            peek_target: None,
            composer_mode: MasterComposerMode::Master,
            working_popover_open: false,
            split_rail_width: None,
            expanded_quiet_bundles: HashSet::new(),
            preview_prefetched: HashSet::new(),
            expanded_approvals: HashSet::new(),
            collapsed_approvals: HashSet::new(),
            needs_you_hover_frozen: false,
            frozen_needs_you_keys: Vec::new(),
            frozen_visible_refs: None,
            last_full_snapshot_msg_count: None,
            last_compaction_count: 0,
            prefetch_queue: VecDeque::new(),
            prefetch_in_flight: HashSet::new(),
            prefetch_retries: HashMap::new(),
            attachment_envs: HashMap::new(),
            seeded_envs: HashSet::new(),
            pr_snapshots: HashMap::new(),
            pr_seeded_envs: HashSet::new(),
            rev: 0,
            dirty: false,
            last_save: None,
            persist_enabled: false,
        }
    }
}

impl MasterFeedState {
    pub fn load_persisted() -> Self {
        let mut st = Self {
            persist_enabled: true,
            ..Self::default()
        };
        if let Some(path) = app_file_path(MASTER_STREAM_FILE)
            && let Some(saved) = load_json_from::<PersistedMasterStream>(&path)
        {
            st.entries = TrackedVec::from(saved.entries);
            st.prune(now_epoch_ms());
        }
        st
    }

    pub fn bump(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.bump();
    }

    pub fn flush(&mut self, force: bool) {
        if !self.persist_enabled || !self.dirty {
            return;
        }
        if !force && self.last_save.is_some_and(|t| t.elapsed().as_secs() < 15) {
            return;
        }
        self.prune(now_epoch_ms());
        self.last_save = Some(Instant::now());
        if let Some(path) = app_file_path(MASTER_STREAM_FILE) {
            // Strip prompt-derived `group_name` before persisting so `master-stream.json` stores
            // strictly metadata (ids, kinds, timestamps) and zero prompt prose.
            let entries: Vec<MasterFeedEntry> = self
                .entries
                .as_slice()
                .iter()
                .cloned()
                .map(|mut e| {
                    match &mut e.kind {
                        MasterFeedKind::Finished { group_name, .. }
                        | MasterFeedKind::Launched { group_name, .. } => {
                            *group_name = None;
                        }
                        _ => {}
                    }
                    e
                })
                .collect();
            let payload = PersistedMasterStream { entries };
            if let Ok(bytes) = serde_json::to_vec(&payload)
                && write_private_atomic(&path, &bytes).is_ok()
            {
                self.dirty = false;
            }
        }
    }

    /// Resets all in-memory Master stream state (used when clearing warm caches or signing out so
    /// a subsequent flush never re-persists cleared journal data).
    pub fn clear_all(&mut self) {
        self.entries = TrackedVec::default();
        self.seeded_envs.clear();
        self.pr_seeded_envs.clear();
        self.pr_snapshots.clear();
        self.prefetch_queue.clear();
        self.prefetch_in_flight.clear();
        self.prefetch_retries.clear();
        self.attachment_envs.clear();
        self.expanded_approvals.clear();
        self.collapsed_approvals.clear();
        self.expanded_quiet_bundles.clear();
        self.preview_prefetched.clear();
        self.needs_you_hover_frozen = false;
        self.frozen_needs_you_keys.clear();
        self.frozen_visible_refs = None;
        self.last_full_snapshot_msg_count = None;
        self.last_compaction_count = 0;
        self.peek_target = None;
        self.composer_mode = MasterComposerMode::Master;
        self.dirty = false;
        self.bump();
    }

    pub fn forget_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        let before = self.entries.len();
        self.entries.retain(|e| e.env_id != env);
        self.seeded_envs.remove(&env);
        self.pr_seeded_envs.remove(&env);
        self.pr_snapshots.retain(|(e, _, _), _| e != &env);
        self.prefetch_queue.retain(|(e, _)| e != &env);
        self.prefetch_in_flight.retain(|(e, _)| e != &env);
        self.prefetch_retries.retain(|(e, _), _| e != &env);
        self.attachment_envs.retain(|_, e| e != &env);
        self.preview_prefetched.retain(|(e, _, _)| e != &env);
        self.frozen_visible_refs = None;
        if matches!(
            &self.peek_target,
            Some(MasterPeekTarget::Thread { env_id: e, .. } | MasterPeekTarget::Diff { env_id: e, .. })
                if e == &env
        ) {
            self.peek_target = None;
        }
        match &self.composer_mode {
            MasterComposerMode::ReplyThread(t) if t.env_id == env => {
                self.composer_mode = MasterComposerMode::Master;
            }
            MasterComposerMode::NewWork(d)
                if d.env_id.as_deref().map(norm_env_id).as_deref() == Some(env.as_str()) =>
            {
                self.composer_mode = MasterComposerMode::Master;
            }
            _ => {}
        }
        if self.entries.len() != before {
            self.mark_dirty();
        } else {
            self.bump();
        }
    }

    fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(FEED_RETENTION_MS);
        self.entries.retain(|e| e.happened_ms >= cutoff);
        if self.entries.len() > MAX_FEED_ENTRIES {
            let drop_n = self.entries.len() - MAX_FEED_ENTRIES;
            let mut next = self.entries.as_slice()[drop_n..].to_vec();
            next.shrink_to_fit();
            self.entries = TrackedVec::from(next);
        }
    }

    pub fn is_approval_expanded(&self, stable_key: &str, is_first_pending: bool) -> bool {
        if self.collapsed_approvals.contains(stable_key) {
            return false;
        }
        is_first_pending || self.expanded_approvals.contains(stable_key)
    }

    pub fn toggle_approval_expanded(&mut self, stable_key: String, currently_expanded: bool) {
        if currently_expanded {
            self.expanded_approvals.remove(&stable_key);
            self.collapsed_approvals.insert(stable_key);
        } else {
            self.collapsed_approvals.remove(&stable_key);
            self.expanded_approvals.insert(stable_key);
        }
        self.bump();
    }

    pub fn toggle_quiet_bundle(&mut self, id: String) {
        if !self.expanded_quiet_bundles.remove(&id) {
            self.expanded_quiet_bundles.insert(id);
        }
        self.bump();
    }

    pub fn record_launch(
        &mut self,
        env_id: &str,
        thread_id: &str,
        batch_id: Option<String>,
        group_id: Option<String>,
        group_name: Option<String>,
        after_master_msg_id: Option<String>,
    ) {
        let env = norm_env_id(env_id);
        let now_ms = now_epoch_ms();
        let entry = MasterFeedEntry {
            id: format!("launch/{env}/{thread_id}/{}", Uuid::new_v4()),
            env_id: env,
            thread_id: thread_id.to_owned(),
            kind: MasterFeedKind::Launched {
                batch_id,
                group_id,
                group_name,
            },
            happened_ms: now_ms,
            after_master_msg_id,
            disclosed_to_master: false,
            superseded: false,
        };
        self.entries.push(entry);
        self.prune(now_ms);
        self.mark_dirty();
    }
}

pub(crate) fn forget_master_stream_env_on_disk(env_id: &str) {
    let env = norm_env_id(env_id);
    if let Some(path) = app_file_path(MASTER_STREAM_FILE)
        && let Some(mut saved) = load_json_from::<PersistedMasterStream>(&path)
    {
        let before = saved.entries.len();
        saved.entries.retain(|e| e.env_id != env);
        if saved.entries.len() != before
            && let Ok(bytes) = serde_json::to_vec(&saved)
        {
            let _ = write_private_atomic(&path, &bytes);
        }
    }
}

impl AppState {
    /// Returns the ID of the last non-local message on the Home Master thread, used to anchor
    /// newly arriving work events cleanly between Master turns without jumping during streaming.
    pub(crate) fn latest_master_turn_anchor(&self) -> Option<String> {
        let items = self.home_master_timeline_slice();
        items
            .iter()
            .rev()
            .find_map(|item| match item {
                TimelineItem::UserMessage { id, .. } | TimelineItem::AssistantMessage { id, .. }
                    if !id.starts_with("local-") =>
                {
                    Some(id.clone())
                }
                _ => None,
            })
    }

    /// Records a unified `WorkNewsEngine` transition into the Master live stream.
    pub(super) fn record_master_work_news(&mut self, key: &EnvThreadKey, why: Why) {
        // Suppress the Master thread's own Finished/PlanReady events so Master never announces
        // itself in its own work stream (blocking subagent asks remain surfaced via attention_items).
        if self.is_master_on(&key.env_id, &key.thread_id) {
            return;
        }
        let Some(thread) = self.thread_in_env(&key.env_id, &key.thread_id).cloned() else {
            return;
        };
        if thread.deleted_at.is_some() || thread.is_archived() || !thread.is_listed() {
            return;
        }
        // Trigger bounded snapshot hydration whenever a thread enters waiting-on-user so inline
        // approvals and questions display full commands/options within ~100ms.
        if why == Why::NeedsYou && thread.is_waiting_on_user() {
            self.enqueue_master_waiting_prefetch(&key.env_id, &key.thread_id);
        }
        // NeedsYou is live derived state in the Split Rail (never logged as a stale Approve button
        // in scrollback), except terminal Failures which belong in history too.
        let run_id = thread.latest_run_id.as_deref().map(str::to_owned);
        let happened_ms = thread
            .latest_run_completed_at
            .as_deref()
            .and_then(parse_iso8601_utc_ms)
            .unwrap_or_else(now_epoch_ms);
        let anchor = self.latest_master_turn_anchor();

        let new_kind = match why {
            Why::NeedsYou => {
                if thread.needs_attention() && !thread.is_waiting_on_user() && !thread.is_busy() {
                    MasterFeedKind::Failed {
                        run_id: run_id.clone(),
                    }
                } else {
                    self.master_feed.bump();
                    return;
                }
            }
            Why::PlanReady => MasterFeedKind::PlanReady {
                run_id: run_id.clone(),
            },
            Why::Finished => MasterFeedKind::Finished {
                run_id: run_id.clone(),
                count: 1,
                group_id: thread.group.as_ref().map(|g| g.id.clone()),
                group_name: thread.group.as_ref().map(|g| g.name.clone()),
            },
        };

        // Coalesce repeated finishes of the same thread within the same turn band ("finished ×2").
        if let MasterFeedKind::Finished {
            run_id: ref new_run,
            ..
        } = new_kind
            && let Some(existing) = self.master_feed.entries.iter_mut().rev().find(|e| {
                !e.superseded
                    && e.env_id == key.env_id
                    && e.thread_id == key.thread_id
                    && e.after_master_msg_id == anchor
                    && matches!(e.kind, MasterFeedKind::Finished { .. })
            })
            && let MasterFeedKind::Finished {
                run_id: ref mut prev_run,
                ref mut count,
                ref mut group_id,
                ref mut group_name,
            } = existing.kind
        {
            if new_run.is_some() && prev_run == new_run {
                return;
            }
            *prev_run = new_run.clone();
            *count = count.saturating_add(1);
            if group_id.is_none() {
                *group_id = thread.group.as_ref().map(|g| g.id.clone());
                *group_name = thread.group.as_ref().map(|g| g.name.clone());
            }
            existing.happened_ms = happened_ms.max(existing.happened_ms);
            existing.after_master_msg_id = anchor;
            existing.disclosed_to_master = false;
            self.master_feed.mark_dirty();
            return;
        }

        // Deduplicate exact `(env_id, thread_id, run_id, variant)` arrivals.
        if let Some(ref rid) = run_id
            && self.master_feed.entries.iter().any(|e| {
                e.env_id == key.env_id
                    && e.thread_id == key.thread_id
                    && match (&e.kind, &new_kind) {
                        (
                            MasterFeedKind::Finished { run_id: Some(r), .. },
                            MasterFeedKind::Finished { .. },
                        )
                        | (
                            MasterFeedKind::Failed { run_id: Some(r) },
                            MasterFeedKind::Failed { .. },
                        )
                        | (
                            MasterFeedKind::PlanReady { run_id: Some(r) },
                            MasterFeedKind::PlanReady { .. },
                        ) => r == rid,
                        _ => false,
                    }
            })
        {
            return;
        }

        // Supersede older unhandled entries for this thread so one noisy thread never stacks rows.
        for e in self.master_feed.entries.iter_mut() {
            if e.env_id == key.env_id
                && e.thread_id == key.thread_id
                && !e.superseded
                && !matches!(e.kind, MasterFeedKind::PrChanged { .. })
            {
                e.superseded = true;
            }
        }

        let id = format!(
            "{}/{}/{}/{}",
            key.env_id,
            key.thread_id,
            run_id.as_deref().unwrap_or("ev"),
            happened_ms
        );
        self.master_feed.entries.push(MasterFeedEntry {
            id,
            env_id: key.env_id.clone(),
            thread_id: key.thread_id.clone(),
            kind: new_kind,
            happened_ms,
            after_master_msg_id: anchor,
            disclosed_to_master: false,
            superseded: false,
        });
        self.master_feed.prune(now_epoch_ms());
        self.master_feed.mark_dirty();
        if self.is_master_page_active() {
            self.prefetch_recent_master_previews();
        }
    }

    /// Seeds the Master stream once per environment on initial live shell load with unread finished,
    /// plan-ready, or failed inbox threads (so Master isn't empty on fresh launch while never
    /// replaying settled history). Also triggers bounded prefetch for currently waiting threads.
    pub(super) fn seed_master_stream_for_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let threads: Vec<ThreadShell> = if is_focused {
            self.threads.as_slice().to_vec()
        } else if let Some(other) = self.other_servers.get(&env) {
            if other.reach != Reach::Live {
                return;
            }
            other.threads.as_slice().to_vec()
        } else {
            return;
        };

        // Always enqueue bounded prefetch for any waiting thread whose timeline isn't hydrated yet.
        for thr in &threads {
            if thr.deleted_at.is_none()
                && !thr.is_archived()
                && thr.is_waiting_on_user()
                && !self.has_hydrated_request_for(&env, thr)
            {
                self.enqueue_master_waiting_prefetch(&env, &thr.id);
            }
        }

        if !self.master_feed.seeded_envs.insert(env.clone()) {
            return;
        }

        let anchor = self.latest_master_turn_anchor();
        let mut added = false;
        let mut candidates: Vec<&ThreadShell> = threads
            .iter()
            .filter(|t| {
                t.deleted_at.is_none()
                    && t.is_listed()
                    && t.is_in_inbox()
                    && !self.is_master_on(&env, &t.id)
                    && !t.is_working_or_waiting()
            })
            .collect();
        candidates.sort_by(|a, b| b.inbox_sort_timestamp().cmp(a.inbox_sort_timestamp()));
        let mut seeded: Vec<&ThreadShell> = candidates.into_iter().take(12).collect();
        // Append oldest-to-newest so chronological order and front-pruning stay consistent.
        seeded.reverse();

        for thr in seeded {
            if self
                .master_feed
                .entries
                .iter()
                .any(|e| !e.superseded && e.env_id == env && e.thread_id == thr.id)
            {
                continue;
            }
            let unread = if is_focused {
                self.is_thread_unread(thr)
            } else if let Some(other) = self.other_servers.get(&env) {
                self.is_unseen_elsewhere(other, thr)
            } else {
                false
            };
            let run_id = thr.latest_run_id.as_deref().map(str::to_owned);
            let happened_ms = thr
                .latest_run_completed_at
                .as_deref()
                .and_then(parse_iso8601_utc_ms)
                .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                .unwrap_or_else(now_epoch_ms);
            let kind = if thr.has_actionable_plan() {
                Some(MasterFeedKind::PlanReady { run_id })
            } else if thr.needs_attention() {
                Some(MasterFeedKind::Failed { run_id })
            } else if unread && thr.latest_run_completed_at.is_some() && thr.latest_run_quiet != Some(true) {
                Some(MasterFeedKind::Finished {
                    run_id,
                    count: 1,
                    group_id: thr.group.as_ref().map(|g| g.id.clone()),
                    group_name: thr.group.as_ref().map(|g| g.name.clone()),
                })
            } else {
                None
            };
            if let Some(kind) = kind {
                self.master_feed.entries.push(MasterFeedEntry {
                    id: format!("seed/{env}/{}/{happened_ms}", thr.id),
                    env_id: env.clone(),
                    thread_id: thr.id.clone(),
                    kind,
                    happened_ms,
                    after_master_msg_id: anchor.clone(),
                    disclosed_to_master: false,
                    superseded: false,
                });
                added = true;
            }
        }
        if added {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        }
        self.prefetch_recent_master_previews();
    }

    /// Detects high-signal PR/CI flips (`ChecksFailed`, `ReadyToMerge`, `ChangesRequested`,
    /// `Merged`) and emits cards into the Master stream. Never fires on the initial PR load.
    pub(super) fn observe_master_pr_changes(&mut self, env_id: &str, prs: &[PullRequestEntry]) {
        let env = norm_env_id(env_id);
        let first_load = self.master_feed.pr_seeded_envs.insert(env.clone());
        let anchor = self.latest_master_turn_anchor();
        let mut added = false;

        for pr in prs {
            let key = (env.clone(), pr.repository.clone(), pr.number);
            let next = PrSignalSnapshot::from_entry(pr);
            let prev = self.master_feed.pr_snapshots.insert(key, next);
            if first_load {
                continue;
            }
            let Some(prev) = prev else { continue };
            let flip = if next.merged && !prev.merged {
                Some(PrFlipKind::Merged)
            } else if next.checks_failed && !prev.checks_failed {
                Some(PrFlipKind::ChecksFailed)
            } else if next.changes_requested && !prev.changes_requested {
                Some(PrFlipKind::ChangesRequested)
            } else if next.ready_to_merge && !prev.ready_to_merge {
                Some(PrFlipKind::ReadyToMerge)
            } else {
                None
            };
            let Some(change) = flip else { continue };
            let thread_id = self
                .find_thread_for_pr(&env, &pr.repository, pr.number)
                .unwrap_or_else(|| format!("pr:{}:{}", pr.repository, pr.number));
            let now_ms = now_epoch_ms();
            self.master_feed.entries.push(MasterFeedEntry {
                id: format!("pr/{env}/{}/{}/{:?}/{now_ms}", pr.repository, pr.number, change),
                env_id: env.clone(),
                thread_id,
                kind: MasterFeedKind::PrChanged {
                    repository: pr.repository.clone(),
                    number: pr.number,
                    change,
                },
                happened_ms: now_ms,
                after_master_msg_id: anchor.clone(),
                disclosed_to_master: false,
                superseded: false,
            });
            added = true;
        }
        if added {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        }
        self.prefetch_recent_master_previews();
    }

    fn find_thread_for_pr(&self, env_id: &str, repo: &str, number: u64) -> Option<String> {
        let is_focused = norm_env_id(&self.environment.environment_id) == norm_env_id(env_id);
        let threads: &[ThreadShell] = if is_focused {
            self.threads.as_slice()
        } else {
            self.other_servers
                .get(env_id)
                .map(|o| o.threads.as_slice())
                .unwrap_or(&[])
        };
        threads
            .iter()
            .find(|t| {
                t.active_pull_requests()
                    .iter()
                    .any(|p| p.number == number && p.repository.eq_ignore_ascii_case(repo))
            })
            .map(|t| t.id.clone())
    }

    /// Checks whether `thread`'s current pending runtime request is already hydrated in memory.
    fn has_hydrated_request_for(&self, env_id: &str, thread: &ThreadShell) -> bool {
        let expected_id = thread
            .pending_runtime_request
            .as_ref()
            .map(|r| r.request_id.as_str())
            .filter(|id| !id.is_empty());
        let slice = self.timeline_slice_in_env(env_id, &thread.id);
        if slice.is_empty() {
            return false;
        }
        let Some(req_id) = expected_id else {
            return true;
        };
        slice.iter().any(|item| match item {
            TimelineItem::ApprovalRequest(req) => {
                req.request_id == req_id && is_runtime_request_pending(&req.status)
            }
            TimelineItem::UserInputRequest {
                request_id, status, ..
            } => request_id == req_id && is_runtime_request_pending(status),
            TimelineItem::SecretRequest(req) => {
                req.id == req_id && is_runtime_request_pending(&req.status)
            }
            _ => false,
        })
    }

    /// Queues a bounded off-WS `/bounded` snapshot prefetch for a waiting thread on any connected
    /// server (focused or pooled) so inline approval/question cards hydrate immediately.
    pub(crate) fn enqueue_master_waiting_prefetch(&mut self, env_id: &str, thread_id: &str) {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        if self.master_feed.prefetch_in_flight.contains(&key)
            || self.master_feed.prefetch_queue.contains(&key)
        {
            return;
        }
        self.master_feed.prefetch_queue.push_back(key);
        self.drain_master_waiting_prefetches();
    }

    /// Lazily prefetches bounded snapshots for up to 6 recent unhandled Finished / PlanReady /
    /// Failed stream cards that lack both a loaded timeline and a shell message preview so cards
    /// display rich 2-line human takeaways automatically without manual clicks.
    pub(crate) fn prefetch_recent_master_previews(&mut self) {
        let mut to_fetch: Vec<(String, String, String)> = Vec::new();
        for entry in self.master_feed.entries.iter().rev() {
            if to_fetch.len() >= 6 {
                break;
            }
            if entry.superseded || matches!(entry.kind, MasterFeedKind::PrChanged { .. }) {
                continue;
            }
            let Some(thr) = self.thread_in_env(&entry.env_id, &entry.thread_id) else {
                continue;
            };
            if thr.deleted_at.is_some() || thr.is_archived() || thr.is_settled() {
                continue;
            }
            if !self.timeline_slice_in_env(&entry.env_id, &entry.thread_id).is_empty() {
                continue;
            }
            if thr
                .latest_visible_message
                .as_deref()
                .is_some_and(|m| !m.text.trim().is_empty())
            {
                continue;
            }
            let env = norm_env_id(&entry.env_id);
            let stamp = thr
                .latest_run_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&thr.updated_at)
                .to_owned();
            let dedup = (env.clone(), entry.thread_id.clone(), stamp);
            if self.master_feed.preview_prefetched.contains(&dedup)
                || to_fetch.iter().any(|(e, t, _)| e == &env && t == &entry.thread_id)
            {
                continue;
            }
            to_fetch.push(dedup);
        }
        for (env, tid, stamp) in to_fetch {
            self.master_feed
                .preview_prefetched
                .insert((env.clone(), tid.clone(), stamp));
            self.enqueue_master_waiting_prefetch(&env, &tid);
        }
    }

    /// Returns cached `(additions, deletions)` diff stats for a thread when available from its
    /// linked pull request metadata or loaded git diff patch (zero extra RPC cost).
    pub fn thread_diff_stats_in_env(&self, env_id: &str, thread_id: &str) -> Option<(usize, usize)> {
        let env = norm_env_id(env_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if let Some(thr) = self.thread_in_env(&env, thread_id)
            && let Some(linked) = thr.active_pull_requests().into_iter().next()
        {
            let prs: &[PullRequestEntry] = if is_focused {
                self.pull_requests.as_slice()
            } else {
                self.other_servers
                    .get(&env)
                    .map(|o| o.live.pull_requests.as_slice())
                    .unwrap_or(&[])
            };
            if let Some(pr) = prs.iter().find(|p| {
                p.number == linked.number && p.repository.eq_ignore_ascii_case(&linked.repository)
            }) && (pr.additions > 0 || pr.deletions > 0)
            {
                return Some((pr.additions as usize, pr.deletions as usize));
            }
        }
        if is_focused && let Some(patch) = self.thread_diffs.get(thread_id) {
            let mut adds = 0usize;
            let mut dels = 0usize;
            for line in patch.lines() {
                if line.starts_with('+') && !line.starts_with("+++") {
                    adds += 1;
                } else if line.starts_with('-') && !line.starts_with("---") {
                    dels += 1;
                }
            }
            if adds > 0 || dels > 0 {
                return Some((adds, dels));
            }
        }
        None
    }

    pub(crate) fn finish_master_waiting_prefetch(&mut self, env_id: &str, thread_id: &str) {
        self.finish_master_waiting_prefetch_inner(env_id, thread_id, false);
    }

    pub(crate) fn fail_master_waiting_prefetch(&mut self, env_id: &str, thread_id: &str) {
        self.finish_master_waiting_prefetch_inner(env_id, thread_id, true);
    }

    fn finish_master_waiting_prefetch_inner(
        &mut self,
        env_id: &str,
        thread_id: &str,
        failed: bool,
    ) {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        let removed = self.master_feed.prefetch_in_flight.remove(&key);
        if failed {
            let still_waiting = self
                .thread_in_env(&key.0, &key.1)
                .is_some_and(ThreadShell::is_waiting_on_user);
            let queued = self.master_feed.prefetch_queue.contains(&key);
            let attempts = self.master_feed.prefetch_retries.entry(key.clone()).or_insert(0);
            if *attempts < 2 && still_waiting && !queued {
                *attempts += 1;
                self.master_feed.prefetch_queue.push_back(key);
            }
        } else {
            self.master_feed.prefetch_retries.remove(&key);
        }
        if removed || failed {
            self.master_feed.bump();
            self.drain_master_waiting_prefetches();
        }
    }

    /// Releases any in-flight or queued prefetch slots belonging to `env_id` (called on disconnect
    /// or session reset so dropped RPCs never permanently exhaust the 4 concurrent slots).
    pub(crate) fn clear_master_prefetches_for_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        let before = self.master_feed.prefetch_in_flight.len() + self.master_feed.prefetch_queue.len();
        self.master_feed.prefetch_in_flight.retain(|(e, _)| e != &env);
        self.master_feed.prefetch_queue.retain(|(e, _)| e != &env);
        self.master_feed.prefetch_retries.retain(|(e, _), _| e != &env);
        if self.master_feed.prefetch_in_flight.len() + self.master_feed.prefetch_queue.len() != before
        {
            self.master_feed.bump();
            self.drain_master_waiting_prefetches();
        }
    }

    pub(crate) fn drain_master_waiting_prefetches(&mut self) {
        while self.master_feed.prefetch_in_flight.len() < MAX_CONCURRENT_PREFETCHES {
            let Some(key) = self.master_feed.prefetch_queue.pop_front() else {
                break;
            };
            let (env_id, thread_id) = &key;
            let sent = self.send_to_env(
                env_id,
                ClientCommand::PrefetchThreadSnapshot(thread_id.clone()),
            );
            if sent {
                self.master_feed.prefetch_in_flight.insert(key);
            }
        }
    }

    /// Looks up a thread shell on either the focused environment or a pooled `OtherServer`.
    pub fn thread_in_env(&self, env_id: &str, thread_id: &str) -> Option<&ThreadShell> {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.thread_by_id(thread_id)
        } else {
            self.other_servers.get(&env).and_then(|o| o.thread(thread_id))
        }
    }

    /// Looks up a thread's best available timeline slice (`timelines` or `cached_thread_pages`) on
    /// either the focused environment or a pooled `OtherServer`.
    pub fn timeline_slice_in_env(&self, env_id: &str, thread_id: &str) -> &[TimelineItem] {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.timelines
                .get(thread_id)
                .map(TrackedVec::as_slice)
                .or_else(|| {
                    self.cached_thread_pages
                        .get(thread_id)
                        .map(|p| p.items.as_slice())
                })
                .unwrap_or(&[])
        } else {
            self.other_servers
                .get(&env)
                .and_then(|o| {
                    o.live
                        .timelines
                        .get(thread_id)
                        .map(TrackedVec::as_slice)
                        .or_else(|| {
                            o.live
                                .cached_thread_pages
                                .get(thread_id)
                                .map(|p| p.items.as_slice())
                        })
                })
                .unwrap_or(&[])
        }
    }

    /// Human-readable server label for an environment ID.
    pub fn env_label_for(&self, env_id: &str) -> String {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            let lbl = single_line_title(&self.environment.label);
            if lbl.is_empty() { "Local".to_owned() } else { lbl }
        } else if let Some(other) = self.other_servers.get(&env) {
            let lbl = single_line_title(&other.label);
            if lbl.is_empty() { env } else { lbl }
        } else {
            env
        }
    }

    /// Project title for `(env_id, project_id)`.
    pub fn project_title_in_env(&self, env_id: &str, project_id: &str) -> String {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.project_for(project_id)
                .map(|p| single_line_title(&p.title))
                .unwrap_or_default()
        } else if let Some(other) = self.other_servers.get(&env) {
            let t = single_line_title(other.project_title(project_id));
            if t == "No project" { String::new() } else { t }
        } else {
            String::new()
        }
    }

    /// Whether the user has `orchestration:operate` on `env_id`.
    pub fn can_operate_in_env(&self, env_id: &str) -> bool {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.can("orchestration:operate")
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(super::OtherServer::can_organize)
        }
    }

    /// Whether the user can answer runtime requests on `env_id`.
    pub fn can_respond_in_env(&self, env_id: &str) -> bool {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.can_respond()
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(super::OtherServer::can_organize)
        }
    }

    /// Returns the active target environment ID for the Master composer (used to route attachments
    /// and preflight authorization consistently across `Master`, `NewWork`, and `ReplyThread`).
    pub fn master_active_target_env(&self) -> String {
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => draft
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| self.home_master_env_id()),
            MasterComposerMode::ReplyThread(target) => norm_env_id(&target.env_id),
            MasterComposerMode::Master => self.home_master_env_id(),
        }
    }

    /// Returns the live ordered `AttentionItem` list for the Option D Needs You rail, applying
    /// hover-freeze so newly arrived items append at the bottom while the pointer hovers over the
    /// rail instead of shifting existing Approve/Deny buttons under the cursor.
    #[cfg(test)]
    pub fn master_needs_you_items(&self) -> Vec<AttentionItem> {
        self.master_needs_you_slots()
            .into_iter()
            .filter_map(|slot| match slot {
                NeedsYouSlot::Live(item) => Some(item),
                NeedsYouSlot::ResolvedPlaceholder { .. } => None,
            })
            .collect()
    }

    /// Hover-frozen slot list that preserves resolved items as inert placeholders while the pointer
    /// remains over the Needs You rail so subsequent approvals never slide upward under a click.
    pub fn master_needs_you_slots(&self) -> Vec<NeedsYouSlot> {
        let raw = self.attention_items();
        if !self.master_feed.needs_you_hover_frozen {
            return raw.into_iter().map(NeedsYouSlot::Live).collect();
        }
        let focused = norm_env_id(&self.environment.environment_id);
        let mut by_key: HashMap<String, AttentionItem> = raw
            .into_iter()
            .map(|item| (item.stable_key(&focused), item))
            .collect();
        let mut ordered = Vec::with_capacity(self.master_feed.frozen_needs_you_keys.len() + by_key.len());
        for key in &self.master_feed.frozen_needs_you_keys {
            if let Some(item) = by_key.remove(key) {
                ordered.push(NeedsYouSlot::Live(item));
            } else {
                ordered.push(NeedsYouSlot::ResolvedPlaceholder {
                    stable_key: key.clone(),
                });
            }
        }
        // Any brand-new items arriving while hovering append safely at the bottom.
        let mut rest: Vec<AttentionItem> = by_key.into_values().collect();
        rest.sort_by_key(|a| a.stable_key(&focused));
        ordered.extend(rest.into_iter().map(NeedsYouSlot::Live));
        ordered
    }

    /// Updates pointer hover-freeze state for the Needs You rail.
    pub fn set_master_needs_you_hovered(&mut self, hovered: bool) {
        if self.master_feed.needs_you_hover_frozen == hovered {
            return;
        }
        self.master_feed.needs_you_hover_frozen = hovered;
        if hovered {
            let focused = norm_env_id(&self.environment.environment_id);
            self.master_feed.frozen_needs_you_keys = self
                .attention_items()
                .iter()
                .map(|item| item.stable_key(&focused))
                .collect();
        } else {
            self.master_feed.frozen_needs_you_keys.clear();
        }
        self.master_feed.bump();
    }

    /// Collects all currently working threads across focused and live pooled environments for the
    /// Master header Ambient Live Bar and Working popover.
    pub fn master_working_threads(&self) -> Vec<(String, String, ThreadShell)> {
        let mut out = Vec::new();
        let focused = norm_env_id(&self.environment.environment_id);
        let focused_label = self.env_label_for(&focused);
        for t in self.threads.iter() {
            if t.deleted_at.is_none()
                && !t.is_archived()
                && t.is_listed()
                && !self.is_master_on(&focused, &t.id)
                && self.is_thread_effectively_busy(&t.id)
            {
                out.push((focused.clone(), focused_label.clone(), t.clone()));
            }
        }
        for other in self.other_servers.list() {
            if other.reach != Reach::Live {
                continue;
            }
            let env = norm_env_id(&other.id);
            let label = single_line_title(&other.label);
            for t in other.threads.iter() {
                if t.deleted_at.is_none()
                    && !t.is_archived()
                    && t.is_listed()
                    && !self.is_master_on(&env, &t.id)
                    && t.is_working_or_waiting()
                {
                    out.push((env.clone(), label.clone(), t.clone()));
                }
            }
        }
        out
    }

    /// Returns whether an entry is already handled (settled, archived, snoozed, or visited after
    /// its completion timestamp) via authoritative server-synced `ThreadShell` state.
    pub fn is_master_entry_handled(&self, entry: &MasterFeedEntry) -> bool {
        let Some(thr) = self.thread_in_env(&entry.env_id, &entry.thread_id) else {
            return matches!(entry.kind, MasterFeedKind::Finished { .. } | MasterFeedKind::Failed { .. });
        };
        if thr.deleted_at.is_some() || thr.is_archived() || thr.is_settled() || thr.is_snoozed() {
            return true;
        }
        match &entry.kind {
            MasterFeedKind::PlanReady { .. } => !thr.has_actionable_plan(),
            MasterFeedKind::Launched { .. } => !thr.is_working_or_waiting(),
            MasterFeedKind::Finished { .. } => {
                let is_focused =
                    norm_env_id(&self.environment.environment_id) == norm_env_id(&entry.env_id);
                if is_focused {
                    !self.is_thread_unread(thr)
                } else if let Some(other) = self.other_servers.get(&entry.env_id) {
                    !self.is_unseen_elsewhere(other, thr)
                } else {
                    false
                }
            }
            MasterFeedKind::Failed { .. } => !thr.needs_attention(),
            MasterFeedKind::PrChanged { change, .. } => matches!(change, PrFlipKind::Merged),
        }
    }

    /// Captures the visible Master stream rows on the user's first keystroke so implicit references
    /// like "reply to that one" or "merge those two" stay stable even if another thread finishes
    /// while the user is still typing.
    pub(crate) fn maybe_freeze_master_refs_on_input(&mut self) {
        if self.master.input.text.trim().is_empty() {
            self.master_feed.frozen_visible_refs = None;
            return;
        }
        if self.master_feed.frozen_visible_refs.is_some() {
            return;
        }
        let refs = self.current_visible_master_refs();
        self.master_feed.frozen_visible_refs = Some(refs);
    }

    pub(crate) fn current_visible_master_refs(&self) -> Vec<MasterStreamRef> {
        let mut refs = Vec::new();
        for entry in self.master_feed.entries.iter().rev() {
            if entry.superseded {
                continue;
            }
            if refs.len() >= 10 {
                break;
            }
            let title = self
                .thread_in_env(&entry.env_id, &entry.thread_id)
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| entry.thread_id.clone());
            let pr_number = match &entry.kind {
                MasterFeedKind::PrChanged { number, .. } => Some(*number),
                _ => self
                    .thread_in_env(&entry.env_id, &entry.thread_id)
                    .and_then(|t| t.active_pull_requests().first().map(|p| p.number)),
            };
            let kind_label = match &entry.kind {
                MasterFeedKind::Finished { count, .. } if *count > 1 => {
                    format!("finished x{count}")
                }
                MasterFeedKind::Finished { .. } => "finished".to_owned(),
                MasterFeedKind::Failed { .. } => "failed".to_owned(),
                MasterFeedKind::PlanReady { .. } => "plan_ready".to_owned(),
                MasterFeedKind::Launched { .. } => "launched".to_owned(),
                MasterFeedKind::PrChanged { change, .. } => change.label().to_owned(),
            };
            refs.push(MasterStreamRef {
                env_id: entry.env_id.clone(),
                thread_id: entry.thread_id.clone(),
                title,
                kind_label,
                pr_number,
                happened_ms: entry.happened_ms,
            });
        }
        refs
    }

    /// Switches the Option D Right Split Rail to Peek a specific thread, diff, or Morning Recap.
    pub fn master_peek_thread(&mut self, env_id: String, thread_id: String) {
        let env = norm_env_id(&env_id);
        self.master_feed.peek_target = Some(MasterPeekTarget::Thread {
            env_id: env.clone(),
            thread_id: thread_id.clone(),
        });
        self.master_feed.right_tab = MasterRightTab::Peek;
        self.master_feed.compact_tab = MasterCompactTab::Peek;
        self.master_feed.needs_you_hover_frozen = false;
        self.master_feed.frozen_needs_you_keys.clear();
        if self.timeline_slice_in_env(&env, &thread_id).is_empty() {
            self.enqueue_master_waiting_prefetch(&env, &thread_id);
        }
        self.master_feed.bump();
    }

    pub fn master_peek_diff(&mut self, env_id: String, thread_id: String) {
        let env = norm_env_id(&env_id);
        self.master_feed.peek_target = Some(MasterPeekTarget::Diff {
            env_id: env.clone(),
            thread_id: thread_id.clone(),
        });
        self.master_feed.right_tab = MasterRightTab::Peek;
        self.master_feed.compact_tab = MasterCompactTab::Peek;
        self.master_feed.needs_you_hover_frozen = false;
        self.master_feed.frozen_needs_you_keys.clear();
        if norm_env_id(&self.environment.environment_id) == env
            && !self.thread_diffs.contains_key(&thread_id)
        {
            let cwd = self.thread_by_id(&thread_id).and_then(|t| {
                t.worktree_path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        self.project_for(&t.project_id)
                            .map(|p| p.workspace_root.as_str())
                            .filter(|s| !s.trim().is_empty())
                    })
                    .map(str::to_owned)
            });
            self.send_live(ClientCommand::LoadThreadDiff {
                thread_id: thread_id.clone(),
                scope: crate::protocol::DiffScope::default(),
                cwd,
                last_turn: 0,
            });
        }
        if self.timeline_slice_in_env(&env, &thread_id).is_empty() {
            self.enqueue_master_waiting_prefetch(&env, &thread_id);
        }
        self.master_feed.bump();
    }

    pub fn master_peek_recap(&mut self) {
        self.master_feed.peek_target = Some(MasterPeekTarget::Recap);
        self.master_feed.right_tab = MasterRightTab::Peek;
        self.master_feed.compact_tab = MasterCompactTab::Peek;
        self.master_feed.needs_you_hover_frozen = false;
        self.master_feed.frozen_needs_you_keys.clear();
        self.master_feed.bump();
    }

    pub fn master_set_right_tab(&mut self, tab: MasterRightTab) {
        self.master_feed.right_tab = tab;
        self.master_feed.compact_tab = match tab {
            MasterRightTab::NeedsYou => MasterCompactTab::NeedsYou,
            MasterRightTab::Peek => MasterCompactTab::Peek,
        };
        if tab != MasterRightTab::NeedsYou {
            self.master_feed.needs_you_hover_frozen = false;
            self.master_feed.frozen_needs_you_keys.clear();
        }
        self.master_feed.bump();
    }

    pub fn master_set_compact_tab(&mut self, tab: MasterCompactTab) {
        self.master_feed.compact_tab = tab;
        match tab {
            MasterCompactTab::NeedsYou => self.master_feed.right_tab = MasterRightTab::NeedsYou,
            MasterCompactTab::Peek => self.master_feed.right_tab = MasterRightTab::Peek,
            MasterCompactTab::Stream => {}
        }
        if tab != MasterCompactTab::NeedsYou {
            self.master_feed.needs_you_hover_frozen = false;
            self.master_feed.frozen_needs_you_keys.clear();
        }
        self.master_feed.bump();
    }

    pub fn master_set_filter(&mut self, filter: MasterStreamFilter) {
        self.master_feed.filter = filter;
        self.master_feed.bump();
    }

    /// Enters on-demand deterministic `+ New work` banner mode inside Master (0 tokens).
    pub fn enter_master_new_work_mode(&mut self) {
        let env_id = self.home_master_env_id();
        let default_proj = self
            .projects_in_env(&env_id)
            .into_iter()
            .find(|p| p.archived_at.is_none() && !self.is_project_scratch(p))
            .map(|p| p.id.clone());
        let draft = match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(existing) => existing.clone(),
            _ => MasterLaunchDraft {
                env_id: Some(env_id),
                project_id: default_proj,
                use_worktree: self.new_thread_worktree,
                base_ref: None,
                model_selection: self.master.pending_model_selection.clone(),
                runtime_mode: Some(self.new_thread_runtime_mode.clone()),
                batch_models: Vec::new(),
            },
        };
        self.master_feed.composer_mode = MasterComposerMode::NewWork(draft);
        self.master.input.focused = true;
        self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
        self.master_feed.bump();
    }

    /// Ordered `(env_id, thread_id, row_key)` list of visible actionable stream cards for `j`/`k`
    /// keyboard triage in the Calm Inbox stream.
    pub fn master_triage_targets(&self) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for entry in self.master_feed.entries.iter() {
            if entry.superseded {
                continue;
            }
            if matches!(
                entry.kind,
                MasterFeedKind::PrChanged {
                    change: PrFlipKind::Merged,
                    ..
                }
            ) {
                continue;
            }
            let Some(thr) = self.thread_in_env(&entry.env_id, &entry.thread_id) else {
                continue;
            };
            if self.is_master_entry_handled(entry) && (thr.is_settled() || thr.is_archived()) {
                continue;
            }
            let env = norm_env_id(&entry.env_id);
            if seen.insert((env.clone(), entry.thread_id.clone())) {
                out.push((
                    env,
                    entry.thread_id.clone(),
                    format!("master-event/{}", entry.id),
                ));
            }
        }
        out
    }

    /// Steps the Peek selection through visible Master stream cards (`+1` = down / `j`, `-1` = up / `k`),
    /// returning the target virtual row key to scroll into view.
    pub fn step_master_peek(&mut self, delta: isize) -> Option<String> {
        let targets = self.master_triage_targets();
        if targets.is_empty() {
            return None;
        }
        let current = match &self.master_feed.peek_target {
            Some(
                MasterPeekTarget::Thread { env_id, thread_id }
                | MasterPeekTarget::Diff { env_id, thread_id },
            ) => targets
                .iter()
                .position(|(e, t, _)| e == env_id && t == thread_id),
            _ => None,
        };
        let next_idx = match current {
            Some(idx) => {
                let len = targets.len() as isize;
                ((idx as isize + delta).rem_euclid(len)) as usize
            }
            None => {
                if delta >= 0 {
                    targets.len() - 1
                } else {
                    0
                }
            }
        };
        let (env, tid, row_key) = targets[next_idx].clone();
        self.master_peek_thread(env, tid);
        Some(row_key)
    }

    /// Handles single-key Master Control Center triage (`j`/`k`/`Down`/`Up` to peek cards, `r` to
    /// reply directly, `e` to settle & advance, `Enter` to open) when no text input is focused.
    pub fn handle_master_triage_key(&mut self, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
        if !self.is_master_page_active()
            || self.is_any_text_input_focused()
            || self.is_terminal_focused()
            || self.master_feed.working_popover_open
            || self.master.switch_menu_open
            || self.is_master_model_picker_open()
            || ev.mods.cmd
            || ev.mods.ctrl
            || ev.mods.alt
        {
            return false;
        }
        let peek_pair = match &self.master_feed.peek_target {
            Some(
                MasterPeekTarget::Thread { env_id, thread_id }
                | MasterPeekTarget::Diff { env_id, thread_id },
            ) => Some((env_id.clone(), thread_id.clone())),
            _ => None,
        };
        match ev.key {
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "j" => {
                if let Some(row) = self.step_master_peek(1) {
                    tx.scroll_into_view(row);
                }
                true
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "k" => {
                if let Some(row) = self.step_master_peek(-1) {
                    tx.scroll_into_view(row);
                }
                true
            }
            rune::Key::Down if !ev.mods.shift => {
                if let Some(row) = self.step_master_peek(1) {
                    tx.scroll_into_view(row);
                }
                true
            }
            rune::Key::Up if !ev.mods.shift => {
                if let Some(row) = self.step_master_peek(-1) {
                    tx.scroll_into_view(row);
                }
                true
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "r" => {
                if let Some((env, tid)) = peek_pair {
                    self.enter_master_reply_mode(env, tid);
                    self.apply_pending_layout_effects(tx);
                    return true;
                }
                false
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "e" => {
                if let Some((env, tid)) = peek_pair {
                    let targets = self.master_triage_targets();
                    let next_target = targets
                        .iter()
                        .position(|(e, t, _)| e == &env && t == &tid)
                        .and_then(|idx| {
                            targets
                                .get(idx + 1)
                                .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
                        })
                        .map(|(e, t, _)| (e.clone(), t.clone()));
                    self.settle_from_master(&env, &tid);
                    if let Some((ne, nt)) = next_target {
                        self.master_peek_thread(ne, nt);
                    }
                    return true;
                }
                false
            }
            rune::Key::Enter if !ev.mods.shift => {
                if let Some((env, tid)) = peek_pair {
                    if !tx.key_repeat() {
                        self.open_thread_from_master(&env, &tid, tx);
                    }
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    /// Retasks the Master composer to send a direct 0-token follow-up (or steer) to `(env_id, thread_id)`.
    pub fn enter_master_reply_mode(&mut self, env_id: String, thread_id: String) {
        let env = norm_env_id(&env_id);
        let thread = self.thread_in_env(&env, &thread_id);
        let title = thread
            .map(|t| single_line_title(&t.title))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Thread".to_owned());
        let active_run_id = thread
            .and_then(|t| t.active_run_id.as_deref())
            .map(str::to_owned);
        let steer = active_run_id.is_some();
        self.master_feed.composer_mode = MasterComposerMode::ReplyThread(MasterReplyTarget {
            env_id: env,
            thread_id,
            title,
            active_run_id,
            steer,
        });
        self.master.input.focused = true;
        self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
        self.master_feed.bump();
    }

    pub fn reset_master_composer_mode(&mut self) {
        if !matches!(self.master_feed.composer_mode, MasterComposerMode::Master) {
            self.master_feed.composer_mode = MasterComposerMode::Master;
            self.master_feed.bump();
        }
    }

    pub fn projects_in_env(&self, env_id: &str) -> Vec<crate::protocol::ProjectShell> {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.projects.as_slice().to_vec()
        } else {
            self.other_servers
                .get(&env)
                .map(|o| o.projects.as_slice().to_vec())
                .unwrap_or_default()
        }
    }

    /// Toggles the `master_home_mode` Settings -> General preference.
    pub fn toggle_master_home_mode(&mut self) {
        self.persisted.master_home_mode = !self.persisted.master_home_mode;
        self.save_persisted();
        self.master_feed.bump();
    }

    /// Opens Master Control Center (`WorkspaceTab::Master`) in the main window, docking any
    /// detached HUD and hiding the companion chatbox.
    pub fn open_master_home(&mut self, tx: &mut rune::Tx) {
        if self.needs_connection() {
            self.open_modal(ActiveModal::Connect);
            return;
        }
        self.clear_active_tooltip();
        if self.active_tab == WorkspaceTab::Master {
            self.master.input.focused = true;
            tx.focus(super::MASTER_INPUT_KEY, false);
            return;
        }
        self.switch_tab(WorkspaceTab::Master);
        self.apply_pending_layout_effects(tx);
    }
}

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rune::Image;
use rune_kit::diff::{Annotation, DiffMode, DiffState, LineRef, Side};

use crate::client::MessageDraft;
use crate::protocol::{
    AssistantCitation, ChatAttachmentSummary, IssueEntry, ModelSelection, PullRequestActivity,
    PullRequestDetail,
    PullRequestEntry, PullRequestStack, PullRequestStackHead,
    PullRequestStackLayer, PullRequestStackMembership, ResolvedThreadPr, ThreadShell, TimelineItem,
    assistant_citations_to_plain_text, has_line_notes, line_notes_to_plain_text,
};

use super::AppState;

#[derive(Clone, Debug)]
pub struct TerminalCommand {
    pub thread_id: String,
    pub expected_cwd: String,
    /// What is typed, with the Enter at its end.
    pub input: String,
}

/// Structured passage selected by the user inside an assistant message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedAssistantPassage {
    pub message_id: String,
    pub thread_id: String,
    pub text: String,
    pub prefix: String,
    pub suffix: String,
    pub start: usize,
    pub end: usize,
    pub marks: Vec<rune::TextMark>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechDestination {
    MainComposer,
    CitationEditor,
    MasterComposer,
    MasterNewWork,
    PrComposer,
}

pub struct DictationSession {
    pub id: u64,
    pub thread: Option<String>,
    pub destination: SpeechDestination,
}

/// Which composer owns the inline citation comment editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CitationTarget {
    MainComposer,
    SideChat(String),
}

/// Floating inline citation comment editor anchored over the highlighted text or chip.
#[derive(Clone, Debug)]
pub struct CitationCommentEditorState {
    pub target: CitationTarget,
    pub citation: AssistantCitation,
    pub edit_index: Option<usize>,
    pub anchor_rect: [f32; 4],
    pub marks: Vec<rune::TextMark>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PrLinkHoverState {
    pub url: String,
    pub key: String,
    pub host: String,
    pub repository: String,
    pub number: u64,
    pub rect: [f32; 4],
}

/// Hover-intent open delay and close grace-period state machine shared by floating hover cards
/// (sidebar thread/PR hover card and inline markdown PR-link preview card).
#[derive(Clone, Debug)]
pub struct HoverCardTimer<T> {
    pub active: Option<T>,
    pub pending: Option<T>,
    pub open_at: Option<f64>,
    /// Pointer is over an immediate/boolean trigger surface (e.g. PR badge or inline PR link).
    pub trigger_over: bool,
    /// Pointer is over a keyed secondary trigger surface (e.g. sidebar thread row), tracked by
    /// value so rapid row-to-row leave/enter ordering never clobbers the newly hovered row.
    pub hovered_target: Option<T>,
    /// Pointer is over the floating hover card itself.
    pub card_over: bool,
    pub close_pending: bool,
    pub close_at: Option<f64>,
}

impl<T> Default for HoverCardTimer<T> {
    fn default() -> Self {
        Self {
            active: None,
            pending: None,
            open_at: None,
            trigger_over: false,
            hovered_target: None,
            card_over: false,
            close_pending: false,
            close_at: None,
        }
    }
}

impl<T> HoverCardTimer<T> {
    pub fn cancel_open(&mut self) {
        self.pending = None;
        self.open_at = None;
    }

    pub fn cancel_close(&mut self) {
        self.close_pending = false;
        self.close_at = None;
    }

    pub fn schedule_close(&mut self) {
        self.close_pending = true;
        self.close_at = None;
    }

    pub fn dismiss(&mut self) {
        self.active = None;
        self.pending = None;
        self.open_at = None;
        self.trigger_over = false;
        self.hovered_target = None;
        self.card_over = false;
        self.close_pending = false;
        self.close_at = None;
    }

    /// Immediately opens `target` and marks the boolean trigger surface as hovered
    /// (e.g. hovering a sidebar row's PR badge).
    pub fn open_now(&mut self, target: T) {
        self.active = Some(target);
        self.trigger_over = true;
        self.cancel_open();
        self.cancel_close();
    }

    /// Enters a boolean trigger surface (e.g. an inline PR link). Switches immediately when a card
    /// is already open; otherwise queues a delayed open and returns `true`.
    pub fn enter_trigger(&mut self, target: T) -> bool {
        self.trigger_over = true;
        self.cancel_close();
        if self.active.is_some() {
            self.active = Some(target);
            self.cancel_open();
            false
        } else {
            self.pending = Some(target);
            self.open_at = None;
            true
        }
    }

    /// Leaves the boolean trigger surface. Returns `true` when a delayed close was queued.
    pub fn leave_trigger(&mut self) -> bool {
        self.trigger_over = false;
        self.cancel_open();
        if self.active.is_some() && !self.card_over {
            self.schedule_close();
            true
        } else {
            false
        }
    }

    /// Leaves the immediate boolean trigger surface only if it matches `target` (e.g. PR badge).
    pub fn leave_immediate_trigger<Q>(&mut self, target: &Q)
    where
        T: std::borrow::Borrow<Q>,
        Q: PartialEq + ?Sized,
    {
        if self
            .active
            .as_ref()
            .is_some_and(|a| std::borrow::Borrow::borrow(a) == target)
        {
            self.trigger_over = false;
            if !self.card_over
                && !self
                    .hovered_target
                    .as_ref()
                    .is_some_and(|h| std::borrow::Borrow::borrow(h) == target)
            {
                self.schedule_close();
            }
        }
    }

    /// Enters a keyed trigger surface (e.g. a sidebar thread row). Switches immediately if another
    /// card is already open; otherwise queues a delayed open and returns `true`.
    pub fn enter_target(&mut self, target: T) -> bool
    where
        T: Clone + PartialEq,
    {
        self.hovered_target = Some(target.clone());
        self.cancel_close();
        if self.active.as_ref() == Some(&target) {
            self.cancel_open();
            false
        } else if self.active.is_some() {
            self.active = Some(target);
            self.cancel_open();
            false
        } else {
            self.pending = Some(target);
            self.open_at = None;
            true
        }
    }

    /// Leaves a keyed trigger surface (e.g. a sidebar thread row).
    pub fn leave_target<Q>(&mut self, target: &Q)
    where
        T: std::borrow::Borrow<Q>,
        Q: PartialEq + ?Sized,
    {
        if self
            .hovered_target
            .as_ref()
            .is_some_and(|h| std::borrow::Borrow::borrow(h) == target)
        {
            self.hovered_target = None;
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|p| std::borrow::Borrow::borrow(p) == target)
        {
            self.cancel_open();
        }
        if self
            .active
            .as_ref()
            .is_some_and(|a| std::borrow::Borrow::borrow(a) == target)
            && !self.trigger_over
            && !self.card_over
        {
            self.schedule_close();
        }
    }

    pub fn pointer_on_active(&self) -> bool
    where
        T: PartialEq,
    {
        self.trigger_over
            || self.card_over
            || (self.active.is_some() && self.hovered_target == self.active)
    }

    pub fn set_card_over(&mut self, hovered: bool)
    where
        T: PartialEq,
    {
        self.card_over = hovered;
        if hovered {
            self.cancel_close();
        } else if self.active.is_some() && !self.pointer_on_active() {
            self.schedule_close();
        }
    }

    /// Advances open-delay and close-grace timers at wall-clock time `t` (seconds).
    /// Schedules wakeups on `tx` when provided. Returns `true` when `active` changed.
    pub fn poll(
        &mut self,
        t: f64,
        open_delay: f64,
        close_delay: f64,
        mut tx: Option<&mut rune::Tx>,
    ) -> bool
    where
        T: Clone + PartialEq,
    {
        let mut dirty = false;
        if let Some(pending) = self.pending.clone() {
            let still_hovered =
                self.trigger_over || self.hovered_target.as_ref() == Some(&pending);
            if !still_hovered {
                self.cancel_open();
            } else if let Some(open_at) = self.open_at {
                if t >= open_at {
                    self.active = Some(pending);
                    self.cancel_open();
                    dirty = true;
                } else if let Some(tx) = tx.as_deref_mut() {
                    let max_ms = (open_delay * 1000.0).ceil() + 40.0;
                    let rem_ms = ((open_at - t) * 1000.0).ceil().clamp(16.0, max_ms) as u64;
                    tx.wake_after(std::time::Duration::from_millis(rem_ms));
                }
            } else {
                self.open_at = Some(t + open_delay);
                if let Some(tx) = tx.as_deref_mut() {
                    let wake_ms = (open_delay * 1000.0).ceil() as u64 + 10;
                    tx.wake_after(std::time::Duration::from_millis(wake_ms));
                }
            }
        }

        if self.active.is_none() || self.pointer_on_active() {
            self.cancel_close();
            return dirty;
        }
        if self.close_pending {
            self.close_pending = false;
            self.close_at = Some(t + close_delay);
            if let Some(tx) = tx.as_deref_mut() {
                let wake_ms = (close_delay * 1000.0).ceil() as u64 + 10;
                tx.wake_after(std::time::Duration::from_millis(wake_ms));
            }
        } else if let Some(deadline) = self.close_at {
            if t >= deadline {
                self.dismiss();
                dirty = true;
            } else if let Some(tx) = tx {
                let max_ms = (close_delay * 1000.0).ceil() + 40.0;
                let rem_ms = ((deadline - t) * 1000.0).ceil().clamp(16.0, max_ms) as u64;
                tx.wake_after(std::time::Duration::from_millis(rem_ms));
            }
        }
        dirty
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadHistoryState {
    pub cursor: Option<String>,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded_earlier_pages: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavEntry {
    Master(Vec<super::MasterSheetKind>),
    Thread(String),
    PullRequests,
    Automations,
    Usage,
    Panel(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RefreshTarget {
    PrPage,
    PrDetail,
    Diff,
    Files,
    Vcs,
    Usage,
    Automations,
    Providers,
    CloudEnvironments,
    LocalServers,
    SshHosts,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RefreshSpinEntry {
    pub in_flight: bool,
    pub spin_pending: bool,
    pub spin_until: Option<f64>,
    pub in_flight_deadline: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrViewTab {
    #[default]
    Conversation,
    Files,
    Checks,
    Commits,
}

impl PrViewTab {
    /// The tabs as the Pull requests page and the right panel both list them.
    pub const ALL: [Self; 4] = [Self::Conversation, Self::Files, Self::Checks, Self::Commits];

    pub fn label(self) -> &'static str {
        match self {
            Self::Conversation => "Conversation",
            Self::Files => "Files",
            Self::Checks => "Checks",
            Self::Commits => "Commits",
        }
    }
}

/// Lightweight summary of a loaded PR diff kept after `parse_diff` populates `diff_state`,
/// avoiding retaining the raw multi-megabyte unified patch string in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrDiffMeta {
    pub truncated: bool,
    pub has_more: bool,
}

#[derive(Debug)]
pub struct OpenPullRequestView {
    pub message_input: rune::TextEdit,
    pub message_attachments: Vec<ComposerAttachment>,
    pub message_drop_hover: bool,
    pub message_model: Option<ModelSelection>,
    pub message_interaction_mode: Option<String>,
    pub message_runtime_mode: Option<String>,
    /// When `true` and a linked thread exists, Send starts a new worktree thread on the PR head
    /// branch instead of messaging the existing linked thread.
    pub message_new_thread: bool,
    pub key: String,
    /// Owning environment ID (`None` = currently focused environment).
    pub environment_id: Option<String>,
    pub thread_id: Option<String>,
    pub project_id: String,
    pub host: Option<String>,
    pub repository: String,
    pub number: u64,
    pub url: String,
    pub fallback_title: Option<String>,
    pub fallback_state: Option<String>,
    pub loading: bool,
    pub activity_requested: bool,
    pub diff_requested: bool,
    pub stack_requested: bool,
    pub stack_loaded: bool,
    pub stack_error: Option<String>,
    pub error: Option<String>,
    pub detail: Option<PullRequestDetail>,
    pub detail_loaded_at: Option<Instant>,
    pub stack: Option<PullRequestStack>,
    pub activity: Option<PullRequestActivity>,
    pub activity_loaded_at: Option<Instant>,
    pub activity_error: Option<String>,
    /// Marked when `PullRequestsChanged` or an explicit action invalidated cached detail.
    pub invalidated: bool,
    /// `true` while this cached view only came from a passive hover prefetch (suppresses eager
    /// `pullRequests.stack` RPCs until the user opens the PR or an action rechecks it).
    pub prefetched_only: bool,
    /// How many of the comments show before "Show more".
    pub comments_shown: usize,
    pub diff: Option<PrDiffMeta>,
    pub diff_error: Option<String>,
    pub diff_state: DiffState,
    /// Monotonic counter bumped whenever the PR head SHA changes or a manual refresh reloads head-scoped data.
    pub head_generation: u64,
    pub viewed_files: HashSet<String>,
    pub pending_viewed_overrides: HashMap<String, bool>,
    pub files_viewed_requested: bool,
    pub review_guide_requested: bool,
    pub review_guide_loading: bool,
    pub review_guide: Option<crate::protocol::PullRequestReviewGuideResult>,
    pub review_guide_error: Option<String>,
    pub review_guide_next_poll: Option<Instant>,
    pub review_guide_poll_attempts: u8,
    pub artifacts_requested: bool,
    pub artifacts_loading: bool,
    pub artifacts_page: u32,
    pub artifacts: Option<crate::protocol::PullRequestArtifacts>,
    pub artifacts_error: Option<String>,
    pub tab: PrViewTab,
    pub merge_method: String,
    pub action_busy: Option<String>,
}

impl OpenPullRequestView {
    /// How many comments show at first, and how many more each "Show more" adds.
    pub const COMMENTS_PAGE: usize = 40;

    /// Canonical web URL for this pull request, preferring freshly loaded detail over the seed URL.
    pub fn link_url(&self) -> Option<&str> {
        self.detail
            .as_ref()
            .map(|d| d.url.trim())
            .filter(|u| !u.is_empty())
            .or_else(|| Some(self.url.trim()).filter(|u| !u.is_empty()))
    }

    /// A view of a pull request that nothing has loaded yet.
    pub(super) fn new(
        project_id: String,
        host: Option<String>,
        repository: String,
        number: u64,
        url: String,
    ) -> Self {
        Self {
            message_input: crate::composer_md::new_edit(""),
            message_attachments: Vec::new(),
            message_drop_hover: false,
            message_model: None,
            message_interaction_mode: None,
            message_runtime_mode: None,
            message_new_thread: false,
            key: crate::protocol::pr_identity_key(host.as_deref(), &repository, number),
            environment_id: None,
            thread_id: None,
            project_id,
            host,
            repository,
            number,
            url,
            fallback_title: None,
            fallback_state: None,
            loading: false,
            activity_requested: false,
            diff_requested: false,
            stack_requested: false,
            stack_loaded: false,
            stack_error: None,
            error: None,
            detail: None,
            detail_loaded_at: None,
            stack: None,
            activity: None,
            activity_loaded_at: None,
            activity_error: None,
            invalidated: false,
            prefetched_only: false,
            comments_shown: Self::COMMENTS_PAGE,
            diff: None,
            diff_error: None,
            diff_state: DiffState::new(Vec::new()),
            head_generation: 0,
            viewed_files: HashSet::new(),
            pending_viewed_overrides: HashMap::new(),
            files_viewed_requested: false,
            review_guide_requested: false,
            review_guide_loading: false,
            review_guide: None,
            review_guide_error: None,
            review_guide_next_poll: None,
            review_guide_poll_attempts: 0,
            artifacts_requested: false,
            artifacts_loading: false,
            artifacts_page: 0,
            artifacts: None,
            artifacts_error: None,
            tab: PrViewTab::Conversation,
            merge_method: "squash".to_owned(),
            action_busy: None,
        }
    }

    /// Whether the server can be asked about it.
    pub(super) fn can_load(&self) -> bool {
        !self.project_id.is_empty() && !self.repository.is_empty()
    }

    /// The diff lines that the open review threads were left on.
    pub(super) fn review_thread_places(&self) -> Vec<Annotation> {
        let files = self.diff_state.files();
        self.activity
            .iter()
            .flat_map(|activity| &activity.review_threads)
            .filter(|t| !t.is_resolved && !t.is_outdated)
            .filter_map(|t| {
                let side = if t.side == "left" { Side::Old } else { Side::New };
                let file = files.iter().position(|f| {
                    let path = if side == Side::Old { &f.old_path } else { &f.new_path };
                    path.as_deref() == Some(t.path.as_str()) || f.path() == t.path
                })?;
                Some(Annotation::new(file, LineRef::new(side, t.line?), t.id.clone()))
            })
            .collect()
    }

    /// Turns every load that has no answer yet into one that failed.
    pub(super) fn fail_unanswered(&mut self, error: &str) {
        if std::mem::take(&mut self.loading) {
            self.error = Some(error.to_owned());
        }
        if self.activity_requested && self.activity.is_none() {
            self.activity_requested = false;
            self.activity_error = Some(error.to_owned());
        }
        if self.diff_requested && self.diff.is_none() {
            self.diff_requested = false;
            self.diff_error = Some(error.to_owned());
        }
    }

    pub(super) fn drop_diff(&mut self) {
        self.diff = None;
        self.diff_requested = false;
        self.diff_error = None;
        self.diff_state = DiffState::new(Vec::new());
        self.viewed_files.clear();
        self.pending_viewed_overrides.clear();
        self.files_viewed_requested = false;
    }

    pub(super) fn bump_head_generation(&mut self) {
        self.head_generation = self.head_generation.wrapping_add(1);
        self.pending_viewed_overrides.clear();
        self.files_viewed_requested = false;
        self.review_guide_requested = false;
        self.review_guide_loading = false;
        self.review_guide = None;
        self.review_guide_error = None;
        self.review_guide_next_poll = None;
        self.review_guide_poll_attempts = 0;
        self.artifacts_requested = false;
        self.artifacts_loading = false;
        self.artifacts_page = 0;
        self.artifacts = None;
        self.artifacts_error = None;
    }

    /// Drops parsed diff and activity buffers from an older background cached PR view while
    /// preserving lightweight detail/metadata so revisiting stays instant and re-fetches lazily.
    pub(super) fn evict_heavy_data(&mut self) {
        self.diff = None;
        self.diff_requested = false;
        self.diff_error = None;
        self.diff_state = DiffState::new(Vec::new());
        self.viewed_files.clear();
        self.pending_viewed_overrides.clear();
        self.files_viewed_requested = false;
        self.review_guide = None;
        self.review_guide_requested = false;
        self.review_guide_loading = false;
        self.review_guide_error = None;
        self.review_guide_next_poll = None;
        self.review_guide_poll_attempts = 0;
        self.artifacts = None;
        self.artifacts_requested = false;
        self.artifacts_loading = false;
        self.artifacts_page = 0;
        self.artifacts_error = None;
        self.activity = None;
        self.activity_requested = false;
        self.activity_error = None;
        self.stack = None;
        self.stack_loaded = false;
        self.stack_requested = false;
        self.stack_error = None;
    }

    pub fn set_diff_collapsed_all(&mut self, collapsed: bool) {
        for i in 0..self.diff_state.files().len() {
            self.diff_state.set_collapsed(i, collapsed);
        }
    }

    pub fn all_files_collapsed(&self) -> bool {
        let len = self.diff_state.files().len();
        len > 0 && (0..len).all(|i| self.diff_state.collapsed(i))
    }

    pub fn is_file_viewed(&self, file_idx: usize) -> bool {
        self.diff_state
            .files()
            .get(file_idx)
            .is_some_and(|f| self.viewed_files.contains(f.path()))
    }

    pub fn viewed_count(&self) -> usize {
        self.diff_state
            .files()
            .iter()
            .filter(|f| self.viewed_files.contains(f.path()))
            .count()
    }

    pub fn toggle_file_viewed(&mut self, file_idx: usize) -> Option<(String, bool)> {
        let path = self.diff_state.files().get(file_idx).map(|f| f.path().to_owned())?;
        if self.viewed_files.remove(&path) {
            return Some((path, false));
        }
        self.viewed_files.insert(path.clone());
        self.diff_state.set_collapsed(file_idx, true);
        Some((path, true))
    }

    pub fn supports_stack_actions(&self) -> bool {
        self.detail
            .as_ref()
            .and_then(|d| d.capabilities.as_ref())
            .is_some_and(|c| c.stacks == Some(true) && c.stack_actions == Some(true))
    }

    pub fn supports_stack_auto_merge(&self) -> bool {
        self.supports_stack_actions()
            && self
                .detail
                .as_ref()
                .and_then(|d| d.capabilities.as_ref())
                .is_some_and(|c| c.stack_auto_merge == Some(true))
    }

    pub fn is_auto_merge_armed(&self) -> bool {
        self.detail.as_ref().is_some_and(|d| {
            d.state.eq_ignore_ascii_case("open")
                && (d.merge_queue.is_some() || d.auto_merge_enabled == Some(true))
        })
    }

    /// Merge methods both supported by the host and allowed by the repository/base branch rules.
    pub fn allowed_merge_methods(&self) -> Vec<String> {
        let raw = self
            .detail
            .as_ref()
            .and_then(|d| d.capabilities.as_ref())
            .map(|c| c.merge_methods.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| ["squash", "merge", "rebase"].map(str::to_owned).to_vec());
        match self.detail.as_ref().and_then(|d| d.merge_capabilities.as_ref()) {
            Some(caps) => raw.into_iter().filter(|m| caps.allows(m)).collect(),
            None => raw,
        }
    }

    pub fn effective_merge_method(&self) -> Option<String> {
        let allowed = self.allowed_merge_methods();
        allowed
            .iter()
            .find(|m| **m == self.merge_method)
            .or_else(|| allowed.first())
            .cloned()
    }

    /// `(1-based position, total layers)` when this PR belongs to a native stack.
    pub fn stack_position(
        &self,
        fallback: Option<&PullRequestStackMembership>,
    ) -> Option<(usize, usize)> {
        if let Some(stack) = self.stack.as_ref() {
            let idx = stack.layers.iter().position(|l| l.number == self.number)?;
            return Some((idx + 1, stack.layers.len()));
        }
        let membership = self
            .detail
            .as_ref()
            .and_then(|d| d.stack.as_ref())
            .or(fallback)?;
        (membership.size > 0 && membership.position > 0)
            .then_some((membership.position as usize, membership.size as usize))
    }

    /// Unmerged layers up through this PR (bottom-to-top) that a stack merge will land.
    pub fn stack_merge_layers(&self) -> Option<Vec<&PullRequestStackLayer>> {
        let stack = self.stack.as_ref()?;
        let idx = stack.layers.iter().position(|l| l.number == self.number)?;
        Some(
            stack.layers[..=idx]
                .iter()
                .filter(|l| !l.state.eq_ignore_ascii_case("merged"))
                .collect(),
        )
    }

    /// Validates native stack merge readiness. Returns `Ok(Some((stack_number, heads)))` for a
    /// stack merge, `Ok(None)` when a normal single-PR merge applies, or `Err(reason)` when
    /// merging must wait or cannot proceed on this stack.
    pub fn stack_merge_payload(
        &self,
        is_live: bool,
    ) -> Result<Option<(u64, Vec<PullRequestStackHead>)>, String> {
        if !self.supports_stack_actions() {
            return Ok(None);
        }
        let Some(stack) = self.stack.as_ref() else {
            if !is_live || self.stack_loaded {
                return Ok(None);
            }
            return Err(if self.stack_error.is_some() {
                "Couldn't check stack membership — click refresh to retry".to_owned()
            } else {
                "Checking stack membership…".to_owned()
            });
        };
        let Some(idx) = stack.layers.iter().position(|l| l.number == self.number) else {
            return Err("Stack changed — click refresh before merging".to_owned());
        };
        let selected = &stack.layers[idx];
        if !selected.state.eq_ignore_ascii_case("open") {
            return Err("This stack layer is no longer open".to_owned());
        }
        let merge_layers: Vec<&PullRequestStackLayer> = stack.layers[..=idx]
            .iter()
            .filter(|l| !l.state.eq_ignore_ascii_case("merged"))
            .collect();
        if merge_layers.is_empty()
            || merge_layers
                .iter()
                .any(|l| !l.state.eq_ignore_ascii_case("open") || l.is_draft == Some(true))
        {
            return Err("Every layer being merged must be open and ready for review".to_owned());
        }
        let mut heads = Vec::with_capacity(merge_layers.len());
        for layer in merge_layers {
            let Some(sha) = layer
                .head_sha
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(
                    "Stack layer head revisions are missing — click refresh before merging"
                        .to_owned(),
                );
            };
            heads.push(PullRequestStackHead {
                number: layer.number,
                head_sha: sha.to_owned(),
            });
        }
        Ok(Some((stack.number, heads)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting(String),
    /// Network/Wi-Fi is currently unavailable while retrying a known host in the background;
    /// keeps any warm-cached workspace readable without disconnecting or forcing the Connect modal.
    Offline { label: String, detail: String },
    Connected { base_url: String, ws_live: bool },
}

impl ConnectionState {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }

    pub fn is_offline_or_reconnecting(&self) -> bool {
        matches!(
            self,
            Self::Offline { .. } | Self::Connected { ws_live: false, .. }
        )
    }
}

/// Copy for Electron's offline / reconnecting banner shown docked above the composer (or as a
/// floating toast on non-Chat tabs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfflineBannerCopy {
    pub title: String,
    pub description: Option<String>,
    pub reconnecting: bool,
}

pub(crate) const ATTACHMENT_FILE_GONE: &str = "The file is no longer there. Attach it again.";
pub(crate) const ATTACHMENT_REATTACH_ON_ENV: &str = "Re-attach file on this environment.";

/// Whether an attachment upload failure cannot be recovered without the user re-attaching the file.
pub(crate) fn is_missing_attachment_error(error: &str) -> bool {
    error == ATTACHMENT_FILE_GONE || error == ATTACHMENT_REATTACH_ON_ENV
}

/// Whether a failed attachment upload should automatically retry when the server socket reconnects.
pub(crate) fn is_auto_retryable_attachment_error(error: &str) -> bool {
    if is_missing_attachment_error(error) {
        return false;
    }
    !matches!(
        error.get(..8),
        Some("HTTP 400" | "HTTP 403" | "HTTP 413" | "HTTP 415" | "HTTP 422")
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerAttachmentStatus {
    /// Kept from an earlier session, and to be uploaded once the server can be reached.
    Waiting,
    Uploading,
    Ready(String),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ImageLightboxState {
    pub cache_key: String,
    pub title: String,
    pub image: Image,
    pub zoom: f32,
    pub pan: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct ComposerAttachment {
    pub local_id: String,
    pub kind: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub status: ComposerAttachmentStatus,
    pub preview: Option<Image>,
    pub raw_bytes: Option<std::sync::Arc<[u8]>>,
}

impl ComposerAttachment {
    pub fn is_image(&self) -> bool {
        self.kind == "image"
    }

    pub fn failed_error(&self) -> Option<&str> {
        match &self.status {
            ComposerAttachmentStatus::Failed(err) => Some(err.as_str()),
            _ => None,
        }
    }

    pub fn can_retry_upload(&self) -> bool {
        self.failed_error()
            .is_some_and(|err| !is_missing_attachment_error(err))
    }

    pub fn to_summary(&self) -> Option<ChatAttachmentSummary> {
        let ComposerAttachmentStatus::Ready(ref server_id) = self.status else {
            return None;
        };
        Some(ChatAttachmentSummary {
            kind: self.kind.clone(),
            id: server_id.clone(),
            name: self.name.clone(),
            mime_type: self.mime_type.clone(),
            size_bytes: self.size_bytes,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrAuthorFilter {
    #[default]
    All,
    Mine,
    Reviewing,
    Others,
}

impl PrAuthorFilter {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Mine => "Mine",
            Self::Reviewing => "Review",
            Self::Others => "Others",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PrStatusFilter {
    #[default]
    Any,
    NeedsFixing,
    ChecksFailing,
    Conflicts,
    Approved,
    Drafts,
}

impl PrStatusFilter {
    pub const ALL: [Self; 6] = [
        Self::Any,
        Self::NeedsFixing,
        Self::ChecksFailing,
        Self::Conflicts,
        Self::Approved,
        Self::Drafts,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::NeedsFixing => "needs-fixing",
            Self::ChecksFailing => "checks-failing",
            Self::Conflicts => "conflicts",
            Self::Approved => "approved",
            Self::Drafts => "drafts",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "Any status",
            Self::NeedsFixing => "Needs fixing",
            Self::ChecksFailing => "Failing CI",
            Self::Conflicts => "Conflicts",
            Self::Approved => "Ready",
            Self::Drafts => "Drafts",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WorkspaceTab {
    Master,
    #[default]
    Chat,
    Diff,
    Files,
    PullRequests,
    Automations,
    Usage,
    /// A page an agent made, named by `Custom::page`.
    Panel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsTab {
    #[default]
    General,
    Customize,
    Keybindings,
    Providers,
    Projects,
    Connections,
    Access,
    About,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectModalTab {
    #[default]
    T3Connect,
    Direct,
    Ssh,
}

#[derive(Clone, Debug)]
pub struct SshPasswordPromptState {
    pub target: crate::ssh::SshTunnelTarget,
    pub destination: String,
    pub prompt: String,
    pub auth_mode: crate::client::AuthMode,
    pub credential: String,
    pub expected_environment_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ConnectApprovalPrompt {
    pub environment_id: String,
    pub label: String,
    pub verification_code: String,
}

/// A connection exactly as it was asked for, so that it can be asked for again unchanged.
///
/// What is in the Connect dialog's fields can have moved on by then, and may belong to another
/// server.
#[derive(Clone, Debug)]
pub enum ConnectRequest {
    Direct(crate::client::ConnectConfig),
    Ssh {
        target: crate::ssh::SshTunnelTarget,
        auth_mode: crate::client::AuthMode,
        credential: String,
        ssh_password: Option<String>,
        expected_environment_id: Option<String>,
    },
    LocalServer(crate::local_server::DiscoveredLocalServer),
}

impl ConnectRequest {
    /// The server this reaches, in words.
    pub fn destination(&self) -> String {
        match self {
            Self::Direct(cfg) => cfg.base_url.trim().to_owned(),
            Self::Ssh { target, .. } => target.destination(),
            Self::LocalServer(server) => server.origin.clone(),
        }
    }

    /// The same connection, now expecting `environment_id` to answer.
    pub fn expecting(mut self, environment_id: String) -> Self {
        match &mut self {
            Self::Direct(cfg) => cfg.expected_environment_id = Some(environment_id),
            Self::Ssh { expected_environment_id, .. } => {
                *expected_environment_id = Some(environment_id);
            }
            Self::LocalServer(server) => server.environment_id = environment_id,
        }
        self
    }

    pub(super) fn into_command(self) -> crate::client::ClientCommand {
        use crate::client::ClientCommand;
        match self {
            Self::Direct(cfg) => ClientCommand::Connect(cfg),
            Self::Ssh { target, auth_mode, credential, ssh_password, expected_environment_id } => {
                ClientCommand::ConnectSshEnvironment {
                    target,
                    auth_mode,
                    credential,
                    ssh_password,
                    expected_environment_id,
                }
            }
            Self::LocalServer(server) => ClientCommand::AttachDiscoveredLocalServer {
                base_dir: server.base_dir,
                origin: server.origin,
                expected_environment_id: server.environment_id,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct IdentityMismatchPrompt {
    pub base_url: String,
    pub expected_id: String,
    pub actual_id: String,
    pub actual_label: String,
    /// The connection that was refused, to repeat if the new server is trusted.
    pub request: Option<ConnectRequest>,
}

impl IdentityMismatchPrompt {
    /// Where the answer came from. A tunnel's own address would mean nothing to anyone.
    pub fn destination(&self) -> String {
        self.request.as_ref().map_or_else(|| self.base_url.clone(), ConnectRequest::destination)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadFilter {
    #[default]
    Active,
    Settled,
    Archived,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UsageWindow {
    Past24h,
    #[default]
    Days7,
    Days30,
    Days90,
}

impl UsageWindow {
    pub fn days(self) -> u32 {
        match self {
            Self::Past24h => 1,
            Self::Days7 => 7,
            Self::Days30 => 30,
            Self::Days90 => crate::protocol::USAGE_HISTORY_DAYS,
        }
    }

    pub fn is_hourly(self) -> bool {
        matches!(self, Self::Past24h)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Past24h => "Past 24h",
            Self::Days7 => "7 days",
            Self::Days30 => "30 days",
            Self::Days90 => "90 days",
        }
    }
}

/// How the usage numbers at hand stand to the range that is picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageLoad<'a> {
    /// Nothing to show yet.
    Loading,
    Failed(&'a str),
    /// They cover this other range until the picked one loads.
    Stale(UsageWindow),
    /// They cover the picked range. `refresh_error` is why they could not be read again.
    Ready { refresh_error: Option<&'a str> },
}

/// Where a list that the server keeps sending stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FeedState {
    #[default]
    Loading,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageMetric {
    #[default]
    Cost,
    Tokens,
    Activity,
    Limits,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UsageBreakdownMode {
    #[default]
    Model,
    Time,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LimitsViewMode {
    #[default]
    Burndown,
    Bars,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadCardMenu {
    Editor,
    Actions,
    Branch,
    Git,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidebarListSection {
    Pinned,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidebarDropEdge {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SidebarReorderUnit {
    Thread(String),
    Group(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SidebarDragKind {
    Thread {
        thread_id: String,
        source_group_id: Option<String>,
        source_section: SidebarListSection,
    },
    Group {
        group_id: String,
        source_section: SidebarListSection,
        member_count: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SidebarThreadDrag {
    pub kind: SidebarDragKind,
    pub title: String,
    pub project_title: String,
}

impl SidebarThreadDrag {
    pub fn source_section(&self) -> SidebarListSection {
        match &self.kind {
            SidebarDragKind::Thread { source_section, .. }
            | SidebarDragKind::Group { source_section, .. } => *source_section,
        }
    }

    pub fn is_grouped_thread(&self) -> bool {
        matches!(
            &self.kind,
            SidebarDragKind::Thread {
                source_group_id: Some(_),
                ..
            }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SidebarDropTarget {
    Group(String),
    Ungroup,
    SectionSlot {
        section: SidebarListSection,
        unit: SidebarReorderUnit,
        edge: SidebarDropEdge,
    },
    GroupMemberSlot {
        section: SidebarListSection,
        group_id: String,
        member_id: String,
        edge: SidebarDropEdge,
    },
    SectionBoundary {
        section: SidebarListSection,
        at_start: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarThreadPlacement {
    pub group: Option<crate::protocol::ThreadGroup>,
    pub pinned_at: Option<String>,
    pub pin_order_key: Option<String>,
    pub active_order_key: Option<String>,
    pub active_order_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarGroupMove {
    pub thread_id: String,
    pub before: Option<crate::protocol::ThreadGroup>,
    pub after: Option<crate::protocol::ThreadGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarPlacementMove {
    pub thread_id: String,
    pub before: SidebarThreadPlacement,
    pub after: SidebarThreadPlacement,
}

/// Whether a thread is done with, and for how long it is out of the way.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarParking {
    pub settled_override: Option<String>,
    pub settled_at: Option<String>,
    pub snoozed_until: Option<String>,
    pub archived: bool,
}

/// A thread that was settled, archived, or brought back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidebarParkMove {
    /// `None` for the currently focused server; `Some(env_id)` for a secondary server in
    /// `other_servers`.
    pub server_id: Option<String>,
    pub thread_id: String,
    pub before: SidebarParking,
    pub after: SidebarParking,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SidebarGroupUndoEntry {
    pub id: u64,
    pub moves: Vec<SidebarGroupMove>,
    pub placement_moves: Vec<SidebarPlacementMove>,
    pub park_moves: Vec<SidebarParkMove>,
    pub resolved_hub_events: Vec<String>,
    pub label: Option<String>,
}

/// How long the message a search result led to stands out.
pub const FLASH_SHOWN_FOR: std::time::Duration = std::time::Duration::from_millis(2_400);

/// Element key of what marks the message a search result led to.
pub fn flash_key(item_id: &str) -> String {
    format!("message-flash/{item_id}")
}

/// A message to scroll to once its thread has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageJump {
    pub thread_id: String,
    pub message_id: String,
    /// How many earlier pages were loaded in search of it.
    pub pages: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingGuestShare {
    pub thread_id: String,
    pub creating: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadHandoffDialogState {
    pub thread_id: String,
    pub turn_item_id: Option<String>,
    pub loading: bool,
    pub submitting: bool,
    pub error: Option<String>,
    pub options: Vec<crate::protocol::ThreadHandoffOption>,
    pub selected_env_id: Option<String>,
    pub selected_project_id: Option<String>,
}

/// Exact pull request merge operation awaiting a second confirmation click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrConfirmMerge {
    pub key: String,
    pub action: &'static str,
    pub method: String,
    pub head_sha: Option<String>,
    pub stack_heads: Option<Vec<(u64, String)>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActiveModal {
    Recap(super::RecapKind),
    ReviewApproval,
    #[default]
    None,
    Connect,
    NewThread,
    PreparingScratch,
    AddProject,
    CommandPalette,
    Settings,
    /// What waits on the user, across all threads.
    ApprovalsInbox,
    /// Typing a time to snooze until.
    CustomSnooze,
    /// Naming a new sidebar group for a thread.
    NewGroup,
    /// Linking one environment to another (`peerLinks.link`).
    LinkEnvironment,
    /// Linking several environments together in a mesh (`Link several…`).
    LinkSeveral,
    /// Annual T3 Code Wrapped summary (`server.getWrappedHistory`).
    Wrapped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScratchAction {
    StartDraft,
    ChangeDraft,
    FromPicker,
}

pub(super) struct PendingScratch {
    pub request_id: String,
    pub project_id: Option<String>,
    pub source_thread: Option<String>,
    pub action: ScratchAction,
    pub deadline: std::time::Instant,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum SearchCursor {
    Recent(usize),
    Thread(String),
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum SearchStatusFilter {
    #[default]
    All,
    Active,
    Settled,
}

/// The first row is implicitly selected until the user moves the cursor.
pub(crate) fn step_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (current.min(len - 1) as isize + delta).rem_euclid(len as isize) as usize
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedThreadScroll {
    pub offset_y: f32,
    pub max_y: f32,
    pub content_h: f32,
    pub at_bottom: bool,
    /// Fallback chain of visible virtual-row anchors (`key` + `local_offset`) captured via
    /// `Tx::read_anchors`, enabling exact restore even after parked virtual heights evict
    /// (`rest()`, active trim, memory warning) or the chat column width changes.
    pub anchors: Vec<rune::ScrollAnchor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingThreadScrollRestore {
    pub thread_id: String,
    pub offset_y: f32,
    pub anchors: Vec<rune::ScrollAnchor>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTooltip {
    pub anchor_key: String,
    pub action: String,
    pub shortcut: Option<&'static str>,
    pub placement: rune_kit::Placement,
}

/// Where the terminal is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalHost {
    /// Below the page.
    Drawer,
    RightPanel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RightPanelSurfaceKind {
    Diff,
    Files,
    PullRequest(Box<ResolvedThreadPr>),
    LinkedPullRequests,
    SideChat { thread_id: String, title: String },
    Subagent {
        thread_id: String,
        title: String,
        driver: Option<String>,
    },
    Terminal,
    Browser,
    Details,
}

/// What the right panel can open, in the order its `+` menu and its empty state list it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelOption {
    Diff,
    Files,
    PullRequest,
    LinkedPullRequests,
    SideChat,
    Terminal,
    Browser,
    Details,
}

impl PanelOption {
    pub const ALL: [Self; 8] = [
        Self::Diff,
        Self::Files,
        Self::PullRequest,
        Self::LinkedPullRequests,
        Self::SideChat,
        Self::Terminal,
        Self::Browser,
        Self::Details,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Diff => "Diff",
            Self::Files => "Files",
            Self::PullRequest => "Pull request",
            Self::LinkedPullRequests => "Linked pull requests",
            Self::SideChat => "Side chat",
            Self::Terminal => "Terminal",
            Self::Browser => "Browser",
            Self::Details => "Thread & Git",
        }
    }

    /// The letter that opens it while the list is on screen.
    pub fn letter(self) -> &'static str {
        match self {
            Self::Diff => "D",
            Self::Files => "F",
            Self::PullRequest => "P",
            Self::LinkedPullRequests => "L",
            Self::SideChat => "S",
            Self::Terminal => "T",
            Self::Browser => "B",
            Self::Details => "G",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RightPanelSurface {
    pub id: String,
    pub kind: RightPanelSurfaceKind,
}

#[derive(Clone, Debug, Default)]
pub struct ThreadRightPanelState {
    pub is_open: bool,
    pub active_surface_id: Option<String>,
    pub surfaces: Vec<RightPanelSurface>,
    pub maximized: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerTriggerKind {
    SlashCommand,
    Skill,
    PullRequest,
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerTrigger {
    pub kind: ComposerTriggerKind,
    pub query: String,
    pub range_start: usize,
    pub range_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerMenuAction {
    Builtin(String),
    InsertText(String),
    InsertPr(Box<ResolvedThreadPr>),
}

#[derive(Clone, Debug)]
pub struct ComposerMenuItem {
    pub id: String,
    pub label: String,
    pub description: String,
    pub badge: Option<String>,
    pub action: ComposerMenuAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaletteBadge {
    PrOpen,
    PrAttention,
    PrMerged,
    PrClosed,
    IssueOpen,
    IssueClosed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteScope {
    #[default]
    All,
    Commands,
    Threads,
    Files,
    PullRequests,
    Issues,
}

impl PaletteScope {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Commands,
        Self::Threads,
        Self::Files,
        Self::PullRequests,
        Self::Issues,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Commands => "Commands",
            Self::Threads => "Threads",
            Self::Files => "Files",
            Self::PullRequests => "Pull requests",
            Self::Issues => "Issues",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub id: String,
    pub group: &'static str,
    pub title: String,
    pub subtitle: String,
    pub project_title: Option<String>,
    pub badge: Option<PaletteBadge>,
    pub settled: bool,
    pub shortcut: Option<&'static str>,
    pub action: PaletteAction,
}

#[derive(Clone, Debug)]
pub enum PaletteAction {
    SelectThread(String),
    OpenThreadElsewhere { server: String, thread: String },
    /// Opens a thread (optionally on another server) and jumps to the matched message.
    SelectThreadAtMessage {
        server: Option<String>,
        thread: String,
        message_id: String,
    },
    /// Shows a file of the open thread's folder, at a line counted from 1.
    OpenFile { path: String, line: Option<usize> },
    InspectPullRequest(Box<PullRequestEntry>),
    OpenIssue(Box<IssueEntry>),
    SwitchTab(WorkspaceTab),
    OpenRightPanelDiff,
    OpenRightPanelFiles,
    ToggleBrowser,
    OpenRightPanelLinkedPrs,
    OpenRightPanelDetails,
    ToggleRightPanel,
    ToggleRightPanelMaximized,
    ToggleThreadWorkspaceCard,
    OpenModal(ActiveModal),
    OpenNewWork,
    NewThreadNoProject,
    ToggleModelPicker,
    TogglePlanMode,
    ToggleSettleThread,
    ToggleUnreadThread,
    SnoozeThreadPreset(&'static str),
    SnoozeThreadCustom,
    MoveThread {
        up: bool,
    },
    MoveThreadToProject {
        project_id: Option<String>,
    },
    HandoffThread,
    TogglePinThread,
    PopOutActiveThread,
    RegenerateThreadTitle,
    CopyActiveReference,
    CopyPrNumber,
    ForkThread,
    ShareGuestLink,
    StopActiveThread,
    ToggleArchiveThread,
    OpenThreadFind,
    ReopenClosedPanelTab,
    StashDraft,
    ToggleVoiceDictation,
    ToggleMasterChatbox,
    StartFreshMasterThread,
    StartGithubSetup,
    ToggleSidebar,
    ToggleBoringSidebar,
    ToggleUsageStatusBar,
    ToggleTerminal,
    NewTerminal,
    RunScript(String),
    /// Has the thread list cover a saved server, or not any more.
    ListServer { id: String, listed: bool },
    ToggleTheme,
    AskForUiChange,
    ToggleCustomizations,
    SetPanelFullAccess(bool),
    UndoUiChange,
    OpenCustomize,
    OpenPanelPage(String),
    StartLocalServer,
    RefreshShell,
    Disconnect,
}

pub const THREAD_FIND_ACTIVE_KEY: &str = "thread-find-active-match";
/// Key of the first matching word in message `item_id`. It names the message because a step moves
/// the mark to another one, and a scroll to a shared key would still see the mark it leaves.
pub fn thread_find_word_key(item_id: &str) -> String {
    format!("thread-find-word:{item_id}")
}
/// How far below the timeline's top a match lands, so it clears the floating find bar.
pub const THREAD_FIND_MATCH_TOP: f32 = 72.0;

/// The role and text of a timeline item that contains `needle_lower`.
pub fn thread_find_item_match<'a>(
    item: &'a TimelineItem,
    needle_lower: &str,
) -> Option<(&'static str, std::borrow::Cow<'a, str>)> {
    use std::borrow::Cow;
    let (role, text_opt): (&'static str, Option<Cow<'a, str>>) = match item {
        TimelineItem::UserMessage {
            text, automation, ..
        } => {
            let role = if automation.is_some() {
                "Automation"
            } else {
                "You"
            };
            if text.contains("t3-citation://v1/") || has_line_notes(text) {
                let words = assistant_citations_to_plain_text(&line_notes_to_plain_text(text));
                (role, Some(Cow::Owned(words)))
            } else {
                (role, Some(Cow::Borrowed(text.as_str())))
            }
        }
        TimelineItem::AssistantMessage { text, .. } => ("Assistant", Some(Cow::Borrowed(text.as_str()))),
        TimelineItem::Reasoning { text, .. } => ("Thinking", Some(Cow::Borrowed(text.as_str()))),
        TimelineItem::CommandExecution(cmd) => {
            if let Some(t) = cmd.title.as_deref()
                && contains_ignore_ascii_case(t, needle_lower)
            {
                ("Command", Some(Cow::Borrowed(t)))
            } else if contains_ignore_ascii_case(&cmd.command, needle_lower) {
                ("Command", Some(Cow::Borrowed(cmd.command.as_str())))
            } else if let Some(o) = cmd.output.as_deref()
                && contains_ignore_ascii_case(o, needle_lower)
            {
                ("Command", Some(Cow::Borrowed(o)))
            } else {
                ("Command", None)
            }
        }
        TimelineItem::FileChange(fc) => {
            if contains_ignore_ascii_case(&fc.file_name, needle_lower) {
                ("File", Some(Cow::Borrowed(fc.file_name.as_str())))
            } else if let Some(d) = fc.diff_str.as_deref()
                && contains_ignore_ascii_case(d, needle_lower)
            {
                ("File", Some(Cow::Borrowed(d)))
            } else {
                ("File", None)
            }
        }
        TimelineItem::ToolCall { title, detail, .. } => {
            if contains_ignore_ascii_case(title, needle_lower) {
                ("Tool", Some(Cow::Borrowed(title.as_str())))
            } else if let Some(d) = detail.as_deref()
                && contains_ignore_ascii_case(d, needle_lower)
            {
                ("Tool", Some(Cow::Borrowed(d)))
            } else {
                ("Tool", None)
            }
        }
        TimelineItem::ProposedPlan { markdown, .. } => ("Plan", Some(Cow::Borrowed(markdown.as_str()))),
        TimelineItem::Notice { title, body, .. } => {
            if contains_ignore_ascii_case(title, needle_lower) {
                ("Notice", Some(Cow::Borrowed(title.as_str())))
            } else {
                ("Notice", Some(Cow::Borrowed(body.as_str())))
            }
        }
        TimelineItem::Subagent(sub) => {
            if contains_ignore_ascii_case(&sub.title, needle_lower) {
                ("Subagent", Some(Cow::Borrowed(sub.title.as_str())))
            } else {
                ("Subagent", sub.summary.as_deref().map(Cow::Borrowed))
            }
        }
        _ => ("Item", None),
    };
    text_opt
        .filter(|hay| contains_ignore_ascii_case(hay.as_ref(), needle_lower))
        .map(|hay| (role, hay))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadFindMatch {
    /// The timeline row the match is in.
    pub row_key: String,
    pub item_id: String,
    pub role: &'static str,
    pub snippet: String,
}

/// Where the reader is among the turns of a conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MinimapPosition {
    pub current: usize,
    pub has_previous: bool,
    pub has_next: bool,
}

/// How far below the top of the timeline a turn lands when the minimap jumps to it.
pub const MINIMAP_JUMP_TOP: f32 = 24.0;

/// Longer than the scroll of a minimap jump takes.
pub(super) const MINIMAP_JUMP_TIME: std::time::Duration = std::time::Duration::from_millis(800);

#[derive(Clone, Debug)]
pub struct ComposerStashEntry {
    pub id: String,
    pub content: super::ComposerContent,
    pub citations: Vec<AssistantCitation>,
    pub preview: String,
}

#[derive(Clone, Debug)]
pub(crate) struct InFlightLaunch {
    pub was_draft: bool,
    pub was_forked_worktree: bool,
    pub use_worktree: bool,
    pub worktree_base_ref: Option<String>,
    pub link_pr: Option<ResolvedThreadPr>,
    /// `(previous_title, optimistic_title)` to restore on `ThreadLaunchFailed` so a retried
    /// untitled draft does not treat its own optimistic seed as an explicit title.
    pub restore_title: Option<(String, String)>,
    pub draft: MessageDraft,
}

/// A thread on a server that is being opened to show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingOpen {
    pub server: String,
    pub thread_id: String,
}

pub struct LabSidebarPartitions<'a> {
    pub pinned: Vec<&'a ThreadShell>,
    pub active: Vec<&'a ThreadShell>,
    /// Where each active thread goes, in the same order. The least comes first.
    pub active_places: Vec<String>,
    pub working: Vec<&'a ThreadShell>,
    pub snoozed: Vec<&'a ThreadShell>,
    pub settled: Vec<&'a ThreadShell>,
    pub archived: Vec<&'a ThreadShell>,
}

pub(crate) fn find_ignore_ascii_case(haystack: &str, needle_lower: &str) -> Option<usize> {
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return Some(0);
    }
    let h = haystack.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    h.windows(n.len()).position(|w| {
        w.iter()
            .zip(n)
            .all(|(&a, &b)| a.to_ascii_lowercase() == b)
    })
}

pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle_lower: &str) -> bool {
    find_ignore_ascii_case(haystack, needle_lower).is_some()
}


#[derive(Default)]
pub(super) struct CliArgs {
    pub(super) url: Option<String>,
    pub(super) token: Option<String>,
    pub(super) pairing_code: Option<String>,
    pub(super) start_local: bool,
}

pub(super) fn parse_cli_args() -> CliArgs {
    let mut out = CliArgs::default();
    let args = rune::extra_args();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--url" if i + 1 < args.len() => {
                out.url = Some(args[i + 1].clone());
                i += 2;
            }
            "--token" if i + 1 < args.len() => {
                out.token = Some(args[i + 1].clone());
                i += 2;
            }
            "--pairing-code" if i + 1 < args.len() => {
                out.pairing_code = Some(args[i + 1].clone());
                i += 2;
            }
            "--local" => {
                out.start_local = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

pub fn set_diff_mode(s: &mut AppState, split: bool) {
    s.diff_state
        .set_mode(if split { DiffMode::Split } else { DiffMode::Unified });
}

/// Parses a GitHub PR URL (`https://{host}/{owner}/{repo}/pull/{number}...`) or GitLab MR URL
/// (`https://{host}/{owner}/{repo}/-/merge_requests/{number}...`) into `(host, owner/repo, number)`.
pub fn parse_pr_url(url: &str) -> Option<(String, String, u64)> {
    let trimmed = url.trim().trim_end_matches(['.', ',', ')', ']']);
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let path_only = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    let segs: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() < 5 {
        return None;
    }
    let host = segs[0].to_ascii_lowercase();
    // GitHub / Forgejo / Gitea: /{owner}/{repo}/pull/{number} or /pulls/{number}
    if let Some(pos) = segs
        .iter()
        .position(|s| *s == "pull" || *s == "pulls")
        && pos >= 3
        && let Some(num_str) = segs.get(pos + 1)
        && let Ok(number) = num_str.parse::<u64>()
    {
        let repo = segs[1..pos].join("/");
        if !repo.is_empty() {
            return Some((host, repo, number));
        }
    }
    // GitLab: /{group...}/{repo}/-/merge_requests/{number}
    if let Some(pos) = segs.iter().position(|s| *s == "merge_requests")
        && pos >= 4
        && segs.get(pos - 1) == Some(&"-")
        && let Some(num_str) = segs.get(pos + 1)
        && let Ok(number) = num_str.parse::<u64>()
    {
        let repo = segs[1..pos - 1].join("/");
        if !repo.is_empty() {
            return Some((host, repo, number));
        }
    }
    None
}

impl ResolvedThreadPr {
    /// `owner/repo`, from the address when the link doesn't name it.
    pub fn repository_name(&self) -> String {
        if self.repository.is_empty() {
            extract_github_repo_from_url(&self.url).unwrap_or_default()
        } else {
            self.repository.clone()
        }
    }

    /// Tells it from pull requests of other repositories or hosts with the same number.
    pub fn key(&self) -> String {
        let host = self
            .host
            .as_deref()
            .filter(|h| !h.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                url::Url::parse(self.url.trim())
                    .ok()
                    .filter(|u| matches!(u.scheme(), "http" | "https"))
                    .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            });
        crate::protocol::pr_identity_key(host.as_deref(), &self.repository_name(), self.number)
    }
}

/// Extracts `owner/repo` from a GitHub / GitLab PR URL like `https://github.com/org/repo/pull/123`.
pub fn extract_github_repo_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let after_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;
    let mut parts = after_scheme.split('/');
    let _host = parts.next()?;
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

#[cfg(test)]
thread_local! {
    // Record actual launch requests without opening a browser during headless tests.
    pub(super) static OPENED_EXTERNAL_URLS: std::cell::RefCell<Vec<String>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

/// Safely opens an `http://` or `https://` URL in the OS browser.
pub fn open_external_url(url: &str) {
    let Some(url) = crate::protocol::safe_external_url(url) else {
        return;
    };
    #[cfg(test)]
    OPENED_EXTERNAL_URLS.with_borrow_mut(|urls| urls.push(url));
    #[cfg(all(not(test), target_os = "macos"))]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Safely opens a validated local remote-editor SSH deep link (e.g. `zed://ssh/...`,
/// `cursor://vscode-remote/ssh-remote+...`, `jetbrains://gateway/ssh/environment?...`).
pub fn open_remote_editor_url(url: &str) -> bool {
    let Some(url) = crate::protocol::safe_remote_editor_url(url) else {
        return false;
    };
    #[cfg(test)]
    {
        OPENED_EXTERNAL_URLS.with_borrow_mut(|urls| urls.push(url));
        true
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        std::process::Command::new("open").arg(url).spawn().is_ok()
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().is_ok()
    }
    #[cfg(all(not(test), not(target_os = "macos"), not(target_os = "linux")))]
    {
        let _ = url;
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RemoteOpenHost {
    pub kind: String,
    pub host: String,
    pub username: Option<String>,
    pub ssh_port: Option<u16>,
}

impl RemoteOpenHost {
    pub fn display_destination(&self) -> String {
        let base = match self.username.as_deref() {
            Some(user) if !user.is_empty() => format!("{user}@{}", self.host),
            _ => self.host.clone(),
        };
        match self.ssh_port {
            Some(port) if port != 22 && port != 0 => format!("{base}:{port}"),
            _ => base,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RemoteOpenState {
    LocalExec,
    RemoteLinks(RemoteOpenHost),
    RemoteUnavailable,
}

fn editor_macos_bundle_names(editor_id: &str) -> &'static [&'static str] {
    match editor_id {
        "zed" => &["Zed", "Zed Preview", "Zed Nightly", "Zed Dev"],
        "cursor" => &["Cursor"],
        "vscode" => &["Visual Studio Code"],
        "vscode-insiders" => &["Visual Studio Code - Insiders"],
        "vscodium" => &["VSCodium"],
        "idea" => &["IntelliJ IDEA", "IntelliJ IDEA CE", "IntelliJ IDEA Ultimate"],
        "aqua" => &["Aqua"],
        "clion" => &["CLion"],
        "datagrip" => &["DataGrip"],
        "dataspell" => &["DataSpell"],
        "goland" => &["GoLand"],
        "phpstorm" => &["PhpStorm"],
        "pycharm" => &["PyCharm", "PyCharm CE"],
        "rider" => &["Rider", "JetBrains Rider"],
        "rubymine" => &["RubyMine"],
        "rustrover" => &["RustRover"],
        "webstorm" => &["WebStorm"],
        _ => &[],
    }
}

fn editor_cli_commands(editor_id: &str) -> &'static [&'static str] {
    match editor_id {
        "zed" => &["zeditor", "zed"],
        "cursor" => &["cursor"],
        "vscode" => &["code"],
        "vscode-insiders" => &["code-insiders"],
        "vscodium" => &["codium"],
        "idea" => &["idea"],
        "aqua" => &["aqua"],
        "clion" => &["clion"],
        "datagrip" => &["datagrip"],
        "dataspell" => &["dataspell"],
        "goland" => &["goland"],
        "phpstorm" => &["phpstorm"],
        "pycharm" => &["pycharm"],
        "rider" => &["rider"],
        "rubymine" => &["rubymine"],
        "rustrover" => &["rustrover"],
        "webstorm" => &["webstorm"],
        _ => &[],
    }
}

fn is_versioned_macos_bundle(entry: &str, name: &str) -> bool {
    let Some(rest) = entry
        .strip_prefix(name)
        .and_then(|s| s.strip_prefix(' '))
        .and_then(|s| s.strip_suffix(".app"))
    else {
        return false;
    };
    !rest.is_empty()
        && rest.as_bytes()[0].is_ascii_digit()
        && rest.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Probes the local filesystem (`app_dirs`, JetBrains Toolbox scripts, and `path_dirs`) for
/// installed SSH-remote-capable editors without spawning subprocesses.
pub fn probe_local_remote_editors_in(
    app_dirs: &[std::path::PathBuf],
    toolbox_dir: Option<&std::path::Path>,
    path_dirs: &[std::path::PathBuf],
    is_macos: bool,
) -> Vec<String> {
    let mut bundle_entries: Vec<(std::path::PathBuf, String)> = Vec::new();
    if is_macos {
        for dir in app_dirs {
            if let Ok(read) = std::fs::read_dir(dir) {
                for entry in read.flatten() {
                    if let Ok(name) = entry.file_name().into_string()
                        && name.ends_with(".app")
                    {
                        bundle_entries.push((entry.path(), name));
                    }
                }
            }
        }
    }

    let mut found = Vec::new();
    for &editor_id in crate::protocol::REMOTE_CAPABLE_EDITOR_IDS {
        let mut present = false;

        if is_macos {
            let names = editor_macos_bundle_names(editor_id);
            present = bundle_entries.iter().any(|(bundle_path, entry_name)| {
                names.iter().any(|name| {
                    entry_name
                        .strip_suffix(".app")
                        .is_some_and(|stem| stem == *name)
                        || is_versioned_macos_bundle(entry_name, name)
                }) && bundle_path.join("Contents").is_dir()
            });

            if !present
                && crate::protocol::jetbrains_product_code(editor_id).is_some()
                && let Some(toolbox) = toolbox_dir
            {
                present = editor_cli_commands(editor_id)
                    .iter()
                    .any(|cmd| is_executable_file(&toolbox.join(cmd)));
            }
        }

        if !present {
            for &cmd in editor_cli_commands(editor_id) {
                // On macOS, OpenZFS can install a `zed` binary; prefer app bundle detection there.
                if is_macos && editor_id == "zed" && cmd == "zed" {
                    continue;
                }
                if path_dirs.iter().any(|dir| {
                    // Avoid OpenZFS's system daemon `/sbin/zed` or `/usr/sbin/zed` on Linux.
                    if !is_macos
                        && editor_id == "zed"
                        && cmd == "zed"
                        && matches!(dir.to_str(), Some("/sbin" | "/usr/sbin"))
                    {
                        return false;
                    }
                    is_executable_file(&dir.join(cmd))
                }) {
                    present = true;
                    break;
                }
            }
        }

        if present {
            found.push(editor_id.to_owned());
        }
    }
    found
}

/// Returns the viewing machine's locally installed SSH-remote-capable editors.
/// Probed once per process outside tests; tests receive a deterministic default list.
pub fn default_local_remote_editors() -> Vec<String> {
    #[cfg(test)]
    {
        vec!["zed".to_owned(), "cursor".to_owned(), "vscode".to_owned()]
    }
    #[cfg(not(test))]
    {
        static PROBED: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        PROBED
            .get_or_init(|| {
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                let mut app_dirs = Vec::new();
                if let Some(ref h) = home {
                    app_dirs.push(h.join("Applications"));
                }
                app_dirs.push(std::path::PathBuf::from("/Applications"));
                let toolbox_dir = home.as_ref().map(|h| {
                    h.join("Library/Application Support/JetBrains/Toolbox/scripts")
                });
                let path_dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH")
                    .map(|p| std::env::split_paths(&p).collect())
                    .unwrap_or_default();
                let probed = probe_local_remote_editors_in(
                    &app_dirs,
                    toolbox_dir.as_deref(),
                    &path_dirs,
                    cfg!(target_os = "macos"),
                );
                if probed.is_empty() {
                    vec!["vscode".to_owned()]
                } else {
                    probed
                }
            })
            .clone()
    }
}

#[test]
fn external_browser_only_receives_canonical_http_urls_with_hosts() {
    for invalid in ["https://", "http://:9000", "https://[bad", "file:///tmp/x", "javascript:alert(1)"] {
        open_external_url(invalid);
    }
    open_external_url(" HTTPS://EXAMPLE.COM:443/a b ");
    open_external_url("http://LOCALHOST:3773");
    assert_eq!(
        OPENED_EXTERNAL_URLS.take(),
        ["https://example.com/a%20b", "http://localhost:3773/"]
    );
}

/// Parsed file target from a Markdown link (e.g. `/abs/path/file.rs#L10-L20`,
/// `/abs/path/file.ts:42:5`, `file:///abs/path/file.rs#L12`, or `src/app/mod.rs:88`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedFileLink {
    pub path: String,
    /// 1-based start line, if present.
    pub start_line: Option<usize>,
    /// 1-based inclusive end line, if a range was specified.
    pub end_line: Option<usize>,
}

pub(crate) fn percent_decode_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

fn parse_line_number_token(token: &str) -> Option<usize> {
    let trimmed = token.trim();
    let stripped = trimmed
        .strip_prefix('L')
        .or_else(|| trimmed.strip_prefix('l'))
        .unwrap_or(trimmed);
    let digits = stripped
        .split(['C', 'c', ':'])
        .next()
        .unwrap_or(stripped);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n >= 1)
}

fn parse_line_fragment(fragment: &str) -> (Option<usize>, Option<usize>) {
    let frag = fragment.trim();
    if frag.is_empty() {
        return (None, None);
    }
    if let Some((left, right)) = frag.split_once('-') {
        let start = parse_line_number_token(left);
        let end = parse_line_number_token(right);
        return match (start, end) {
            (Some(s), Some(e)) => (Some(s.min(e)), Some(s.max(e))),
            (Some(s), None) => (Some(s), None),
            _ => (None, None),
        };
    }
    (parse_line_number_token(frag), None)
}

fn split_trailing_colon_line_spec(path: &str) -> (&str, Option<usize>, Option<usize>) {
    // Only consider colons in the final path segment so Windows drive letters (`C:\...`) stay intact.
    let seg_start = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let tail = &path[seg_start..];
    let Some(first_colon_rel) = tail.find(':') else {
        return (path, None, None);
    };
    let split_at = seg_start + first_colon_rel;
    let spec = &path[split_at + 1..];
    if spec.is_empty() {
        return (path, None, None);
    }
    let (start, end) = if let Some((left, right)) = spec.split_once('-') {
        let s = left
            .split(':')
            .next()
            .and_then(|d| d.parse::<usize>().ok())
            .filter(|&n| n >= 1);
        let e = right
            .split(':')
            .next()
            .and_then(|d| d.parse::<usize>().ok())
            .filter(|&n| n >= 1);
        match (s, e) {
            (Some(s), Some(e)) => (Some(s.min(e)), Some(s.max(e))),
            _ => (None, None),
        }
    } else {
        let mut parts = spec.split(':');
        let line = parts
            .next()
            .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|d| d.parse::<usize>().ok())
            .filter(|&n| n >= 1);
        let col_ok = parts.all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        if col_ok { (line, None) } else { (None, None) }
    };
    if start.is_some() {
        (&path[..split_at], start, end)
    } else {
        (path, None, None)
    }
}

/// Parses a Markdown file link (`file://...`, `/abs/path#L10-L20`, `/abs/path:42`,
/// `~/path/file.rs:10`, or workspace-relative `src/foo.rs#L12`) into path and optional 1-based line range.
pub fn parse_markdown_file_link(raw: &str) -> Option<ParsedFileLink> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let is_file_uri = lower.starts_with("file://");
    if !is_file_uri {
        // Reject explicit non-file URI schemes (`https:`, `mailto:`, `t3:`, `conversation:`, etc.),
        // while keeping Windows drive paths (`C:\...`, `C:/...`).
        if let Some(colon_idx) = trimmed.find(':') {
            let prefix = &trimmed[..colon_idx];
            let is_windows_drive = prefix.len() == 1
                && prefix.bytes().all(|b| b.is_ascii_alphabetic())
                && matches!(trimmed.as_bytes().get(colon_idx + 1), Some(b'/' | b'\\'));
            let is_scheme = !prefix.is_empty()
                && !is_windows_drive
                && !prefix.contains(['/', '\\', '.'])
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'_'));
            if is_scheme {
                return None;
            }
        }
    }

    let without_scheme = if is_file_uri {
        let rest = &trimmed[7..];
        if rest.to_ascii_lowercase().starts_with("localhost/") {
            &rest[9..]
        } else {
            rest
        }
    } else {
        trimmed
    };

    let (before_frag, fragment) = match without_scheme.split_once('#') {
        Some((head, frag)) => (head, Some(frag)),
        None => (without_scheme, None),
    };
    let before_query = before_frag.split('?').next().unwrap_or(before_frag);
    let (raw_path, colon_start, colon_end) = split_trailing_colon_line_spec(before_query);
    let (frag_start, frag_end) = fragment.map_or((None, None), parse_line_fragment);
    let (start_line, end_line) = if frag_start.is_some() {
        (frag_start, frag_end)
    } else {
        (colon_start, colon_end)
    };

    let decoded = if raw_path.contains('%') {
        percent_decode_path(raw_path)
    } else {
        raw_path.to_owned()
    };
    let cleaned = decoded.strip_prefix("./").unwrap_or(&decoded).trim();
    if cleaned.is_empty() || cleaned.contains('\0') {
        return None;
    }

    // Require something that actually looks like a path or filename (leading `/`, `~/`, `./`,
    // contains a path separator, or has a file extension like `Cargo.toml` / `items.rs`).
    let looks_like_file = is_file_uri
        || cleaned.starts_with('/')
        || cleaned.starts_with("~/")
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty() && !ext.is_empty() && ext.len() <= 16 && !ext.contains(char::is_whitespace)
        });
    if !looks_like_file {
        return None;
    }

    Some(ParsedFileLink {
        path: cleaned.to_owned(),
        start_line,
        end_line,
    })
}

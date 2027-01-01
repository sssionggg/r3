#![forbid(unsafe_code)]

use super::customize::UI_REQUEST_FIELD;
use super::*;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Freshness window for merged/closed PR history lists (5 min) so open-PR refreshes don't
/// re-query closed/merged history 3x on every focus or event.
pub(super) const PR_DONE_STALE_SECS: u64 = 300;
/// Freshness window for the Issues list (60 s; upstream `issues.list` has no server cache).
pub(super) const ISSUE_VIEW_STALE_SECS: u64 = 60;
/// Freshness window for reopening a cached PR detail view without re-hitting GitHub.
const PR_DETAIL_FRESH_SECS: u64 = 60;

/// Cached O(1) lookup tables for PR project resolution and catch-all detection so PR page renders
/// stay O(P) instead of rescanning `pull_requests` inside nested loops.
pub(crate) struct PrProjectIndex {
    pub(super) catch_all_ids: HashSet<String>,
    pub(super) has_tracked: bool,
    pub(super) active_projects: HashMap<String, String>,
    pub(super) repo_to_project: HashMap<String, (String, String)>,
    pub(super) short_to_project: HashMap<String, (String, String)>,
}

/// RAII guard pinning [`PrProjectIndex`] during an immutable UI render pass.
pub struct PrProjectIndexPin<'a> {
    app: &'a AppState,
    prev: bool,
}

impl Drop for PrProjectIndexPin<'_> {
    fn drop(&mut self) {
        self.app.pr_project_index_pinned.set(self.prev);
    }
}

use rune::{Key, KeyEvent, TextEdit, Tx};
use rune_kit::diff::{DiffLine, FileDiff, LineRef, Side, parse as parse_diff};
use rune_kit::search::Fold;
use uuid::Uuid;

use crate::client::{ClientCommand, ComposerKind, MessageDraft};
use crate::terminal_vt::TerminalWheel;
use crate::ui::terminal::{TERM_PAD_X, TERM_PAD_Y};
use crate::protocol::{
    DiffScope, MergeOutcome, PullRequestDetail, PullRequestEntry, PullRequestMergeQueueEntry,
    PullRequestPreview, ResolvedThreadPr, ReviewVerdict, ThreadShell, TimelineItem, now_iso8601_utc,
    patch_lines,
    usage_window_bounds,
};
use crate::ui::pr_detail_view::{PrGate, view_entry};
use crate::ui::prs_issues_view::{
    PrLane, make_resolved_pr_link, open_pr_sections, pr_done_shown, pr_row_key,
};

/// How long a copy button says "Copied".
const COPIED_SHOWN_FOR: Duration = Duration::from_secs(2);

/// The least, first and most height of the terminal below the page.
pub const TERMINAL_DRAWER_H: [f32; 3] = [140.0, 280.0, 900.0];

/// Where a thread's right panel is on screen: beside the page, over it, or instead of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PanelPlace {
    thread: Option<String>,
    floats: bool,
    is_whole: bool,
}

/// What the page above the terminal keeps of the window's height.
const PAGE_ABOVE_TERMINAL_H: f32 = 260.0;

/// The least and most width of the Files tree, and what the open file keeps beside it.
pub const FILES_TREE_W: [f32; 2] = [160.0, 560.0];
const FILE_BESIDE_TREE_W: f32 = 240.0;

/// Why a page of numbers didn't load.
const NOT_CONNECTED: &str = "Not connected to a server.";

macro_rules! pr_cmd {
    ($view:expr, $variant:ident $(, $($rest:tt)*)?) => {
        ClientCommand::$variant {
            project_id: $view.project_id.clone(),
            host: $view.host.clone(),
            repository: $view.repository.clone(),
            number: $view.number,
            $($($rest)*)?
        }
    };
}

struct PrMutableFields<'a> {
    state: &'a mut String,
    is_draft: &'a mut bool,
    mergeability: &'a mut String,
    rebase_required: &'a mut Option<bool>,
    auto_merge_enabled: &'a mut Option<bool>,
    auto_merge_method: &'a mut Option<String>,
    merge_queue: &'a mut Option<PullRequestMergeQueueEntry>,
    updated_at: &'a mut String,
}

impl PrMutableFields<'_> {
    fn apply_summary(&mut self, sum: &PullRequestEntry) {
        if !sum.state.is_empty() {
            *self.state = sum.state.clone();
        }
        *self.is_draft = sum.is_draft;
        if crate::protocol::pr_mergeability_is_known(Some(&sum.mergeability))
            || (!sum.mergeability.is_empty() && self.mergeability.is_empty())
        {
            *self.mergeability = sum.mergeability.clone();
        }
        if sum.state.eq_ignore_ascii_case("open") {
            if sum.rebase_required.is_some() {
                *self.rebase_required = sum.rebase_required;
            }
        } else {
            *self.rebase_required = None;
        }
        if sum.auto_merge_enabled.is_some() {
            *self.auto_merge_enabled = sum.auto_merge_enabled;
        }
        *self.auto_merge_method = sum.auto_merge_method.clone();
        *self.merge_queue = sum.merge_queue.as_deref().cloned();
        if !sum.updated_at.is_empty() && sum.updated_at > *self.updated_at {
            *self.updated_at = sum.updated_at.clone();
        }
    }

    fn apply_merge_outcome(&mut self, outcome: MergeOutcome) {
        match outcome {
            MergeOutcome::Queued(position) => {
                *self.merge_queue = Some(PullRequestMergeQueueEntry {
                    state: "queued".to_owned(),
                    position: position.unwrap_or(0) as usize,
                });
            }
            MergeOutcome::AutoMerge => *self.auto_merge_enabled = Some(true),
            MergeOutcome::Merged | MergeOutcome::Requested => {}
        }
    }
}

pub(super) fn pr_preview_from_detail(detail: &PullRequestDetail) -> PullRequestPreview {
    PullRequestPreview {
        project_id: detail.project_id.clone(),
        repository: detail.repository.clone(),
        number: detail.number,
        title: detail.title.clone(),
        url: detail.url.clone(),
        author: detail.author.clone(),
        state: detail.state.clone(),
        is_draft: detail.is_draft,
        created_at: detail.created_at.clone(),
        updated_at: Some(detail.updated_at.clone()),
    }
}

fn pr_preview_from_entry(entry: &PullRequestEntry) -> PullRequestPreview {
    PullRequestPreview {
        project_id: entry.project_id.clone(),
        repository: entry.repository.clone(),
        number: entry.number,
        title: entry.title.clone(),
        url: entry.url.clone(),
        author: entry.author.as_deref().cloned(),
        state: entry.state.clone(),
        is_draft: entry.is_draft,
        created_at: String::new(),
        updated_at: Some(entry.updated_at.clone()),
    }
}

/// A match has a line to reveal and a byte range to paint. File ranges are in the
/// whole buffer, diff ranges in one side of a hunk line.
pub struct InlineFind<L> {
    pub open: bool,
    pub query: TextEdit,
    pub matches: Vec<(L, std::ops::Range<usize>)>,
    /// Index from line key to its contiguous slice in `matches` for O(1) line highlight lookup.
    pub by_key: HashMap<L, std::ops::Range<usize>>,
    pub current: usize,
}

impl<L> Default for InlineFind<L> {
    fn default() -> Self {
        Self {
            open: false,
            query: TextEdit::new(""),
            matches: Vec::new(),
            by_key: HashMap::new(),
            current: 0,
        }
    }
}

impl<L: Copy> InlineFind<L> {
    fn focus(&mut self) {
        self.open = true;
        self.query.focused = true;
        self.query.set_selection(0, self.query.text.len());
    }

    fn step(&mut self, delta: isize) -> Option<L> {
        if self.matches.is_empty() {
            self.current = 0;
            return None;
        }
        self.current =
            (self.current as isize + delta).rem_euclid(self.matches.len() as isize) as usize;
        Some(self.matches[self.current].0)
    }

    pub fn count_label(&self) -> String {
        if self.query.text.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "No matches".to_owned()
        } else {
            format!("{}/{}", self.current + 1, self.matches.len())
        }
    }
}

impl AppState {
    /// Whether a dialog covers the main window, so nothing behind it may act.
    ///
    /// A rollback or approval asked in a thread's own window covers that window, not this one.
    pub fn has_blocking_modal(&self) -> bool {
        self.active_modal != ActiveModal::None
            || self.pending_delete.is_some()
            || self.pending_guest_share.is_some()
            || self.thread_handoff_dialog.is_some()
            || self.pending_disconnect_confirm.is_some()
            || self.panel_access.is_asking()
            || self.asks_rollback_in_main()
            || self.pending_commit.is_some()
            || self.review_key().is_some()
            || self.closing_pr().is_some()
            || self.annotating_image.is_some()
            || self.image_lightbox.is_some()
    }

    /// Whether the chat page (or a focused-server HQ Slide-Over Sheet in chat mode) lays out its
    /// composer, also behind an open dialog. What the page draws goes by this, so that opening a
    /// dialog changes nothing behind it.
    pub fn is_chat_composer_mounted(&self) -> bool {
        ((self.active_tab == WorkspaceTab::Chat && !self.is_right_panel_maximized())
            || self.is_master_focused_thread_chat_sheet_open())
            && self.renaming_thread.is_none()
            && self.selected_thread.is_some()
            && self.can_draft_composer()
    }

    /// Whether the chat composer can take the keyboard and what is pasted, which it can't behind a
    /// dialog.
    pub fn is_chat_composer_on_screen(&self) -> bool {
        self.active_modal == ActiveModal::None
            && !self.is_master_new_work_popup_visible()
            && self.is_chat_composer_mounted()
    }

    pub fn request_focus_composer(&mut self) {
        if self.can_draft_composer() && self.renaming_thread.is_none() {
            self.composer.focused = true;
            self.pending_focus_composer = true;
            // Apply on the triggering event AND reinforce on the post-mount frame so tab switches
            // (e.g. Pull Requests -> Threads) always land focus once `"composer-input"` is mounted.
            self.pending_focus_composer_passes = self.pending_focus_composer_passes.max(2);
        }
    }

    /// Snap split-pane layout in a single frame and lock the timeline scroll position
    /// (bottom when pinned, or the currently visible turn when scrolled up) so toggling
    /// the right panel never bounces messages up and down across spring reflow frames.
    pub fn preserve_timeline_scroll_on_layout_change(&mut self) {
        self.pending_scroll_to_bottom_instant = false;
        self.pending_restore_scroll = None;
        *self.scroll_restore_guard.borrow_mut() = None;
        self.pending_instant_layout = true;
        if self.active_tab != WorkspaceTab::Chat {
            return;
        }
        if self.timeline_away_from_bottom {
            // The first visible turn usually starts above the viewport, so holding its top still
            // lets its rewrapped text push everything on screen; the second one starts in view.
            // When only a single tall turn fills the viewport and its prompt is already scrolled
            // off the top, leave `pending_keep_on_screen` unset so Rune's `.scroll_anchor()` locks
            // the visible paragraph/item inside the turn instead of its off-screen top edge.
            let mut visible = self.active_timeline().iter().filter(|it| {
                matches!(it, TimelineItem::UserMessage { .. })
                    && self.minimap_visible_turns.contains(it.id())
            });
            let first = visible.next();
            let anchor = visible
                .next()
                .or_else(|| first.filter(|it| self.visible_user_prompts.contains(it.id())))
                .map(|it| format!("turn/{}", it.id()));
            if let Some(key) = anchor {
                self.pending_keep_on_screen = Some(key);
            }
        } else {
            self.pending_scroll_to_bottom = true;
        }
    }

    pub fn active_timeline_scroll_key(&self) -> String {
        match self.selected_thread.as_deref() {
            Some(tid) if !tid.is_empty() => format!("timeline-scroll/{tid}"),
            _ => "timeline-scroll".to_owned(),
        }
    }

    pub fn apply_pending_layout_effects(&mut self, tx: &mut rune::Tx) -> bool {
        // Main-window layout effects (focus, scroll, shader prewarm) must never be drained into a
        // secondary popout window's `Tx` — leave them queued for `"main"`.
        if super::master_thread::in_popout_window(tx) {
            if let Some(copied) = self.pending_copy.take() {
                tx.copy(copied);
                return true;
            }
            return false;
        }
        let now = Instant::now();
        let mut dirty = self.poll_flashed_item(now);
        dirty |= self.resolve_message_jump(now, tx);
        if !self.electron_fonts_applied {
            self.electron_fonts_applied = true;
            // Match Electron's native macOS typography (`-apple-system` SF Pro + `SF Mono`).
            tx.set_font_families(
                "-apple-system, system-ui, Inter",
                "ui-monospace, SF Mono, Menlo",
            );
            // Prewarm the GPU shimmer & spinner shaders once so active rows run at native 120Hz
            // with zero compile stutter or CPU view rebuilds.
            tx.prewarm_shader(crate::ui::timeline::thinking_shimmer_shader_spec());
            tx.prewarm_shader(crate::ui::timeline::spinner_rotate_shader_spec());
        }
        let scroll_key = self.active_timeline_scroll_key();
        if std::mem::take(&mut self.pending_instant_layout) {
            tx.settle_keep_scroll();
            self.pending_instant_commit = false;
            dirty = true;
        } else if std::mem::take(&mut self.pending_instant_commit) {
            // Instant commit snaps prepended layout + keep_on_screen in a single frame
            // without killing active trackpad/wheel upward momentum.
            tx.instant();
            dirty = true;
        }
        if let Some(anchor_key) = self.pending_keep_on_screen.take() {
            tx.keep_on_screen(&anchor_key);
            dirty = true;
        }
        let has_items = !self.active_timeline().is_empty();
        if has_items
            && self
                .pending_restore_scroll
                .as_ref()
                .is_some_and(|r| self.selected_thread.as_deref() == Some(r.thread_id.as_str()))
            && let Some(restore) = self.pending_restore_scroll.take()
        {
            let timeline = self.active_timeline();
            let has_leading_orphan = timeline
                .first()
                .is_some_and(|it| !matches!(it, TimelineItem::UserMessage { .. }));
            let surviving_anchor = restore.anchors.iter().find(|anchor| {
                if anchor.key == "timeline-orphan-lead" {
                    has_leading_orphan
                } else if let Some(turn_id) = anchor.key.strip_prefix("turn/") {
                    timeline.iter().any(|it| {
                        matches!(it, TimelineItem::UserMessage { .. }) && it.id() == turn_id
                    })
                } else {
                    false
                }
            });
            if let Some(anchor) = surviving_anchor {
                tx.release_stick_bottom(&scroll_key);
                tx.scroll_to_anchor(rune::ScrollAnchor::new(
                    format!("timeline-turns/{}/{}", restore.thread_id, anchor.key),
                    anchor.local_offset,
                ));
            } else {
                tx.scroll_to_instant(&scroll_key, 0.0, restore.offset_y);
            }
            self.pending_scroll_to_bottom_instant = false;
            *self.scroll_restore_guard.borrow_mut() = None;
            dirty = true;
        } else if has_items && std::mem::take(&mut self.pending_scroll_to_bottom_instant) {
            tx.scroll_to_bottom_instant(&scroll_key);
            *self.scroll_restore_guard.borrow_mut() = None;
            dirty = true;
        }
        let cur_scroll_rev = self.scroll_offset_rev.get();
        if cur_scroll_rev != self.last_scroll_anchor_rev {
            self.last_scroll_anchor_rev = cur_scroll_rev;
            if self.active_tab == WorkspaceTab::Chat
                && has_items
                && self.pending_restore_scroll.is_none()
                && !self.pending_scroll_to_bottom_instant
                && let Some(tid) = self.selected_thread.clone()
                && !tid.is_empty()
                && self
                    .thread_scroll_positions
                    .borrow()
                    .get(&tid)
                    .is_some_and(|saved| !saved.at_bottom)
            {
                let list_key = format!("timeline-turns/{tid}");
                tx.read_anchors(list_key, 4, move |s: &mut AppState, anchors, tx| {
                    tx.live_only();
                    if !anchors.is_empty()
                        && let Some(saved) = s.thread_scroll_positions.borrow_mut().get_mut(&tid)
                        && !saved.at_bottom
                    {
                        saved.anchors = anchors;
                    }
                });
            }
        }
        if std::mem::take(&mut self.pending_scroll_to_bottom) {
            tx.scroll_to_bottom(&scroll_key);
            *self.scroll_restore_guard.borrow_mut() = None;
            dirty = true;
        }
        if let Some((subtab, offset_y)) = self.pending_restore_prs_scroll
            && self.active_tab == WorkspaceTab::PullRequests
            && self.pr_issues_subtab == subtab
        {
            tx.scroll_to_instant("prs-scroll", 0.0, offset_y);
            self.pending_restore_prs_scroll = None;
            *self.prs_scroll_restore_guard.borrow_mut() = None;
            dirty = true;
        }
        if let Some((scroll_target_key, at)) = self.pending_scroll_to_key.take() {
            tx.scroll_key_to(scroll_target_key, at);
            if std::mem::take(&mut self.pending_scroll_to_find_match) {
                // The turn mounts the match; a match folded inside a work group stays on the turn.
                tx.scroll_key_to(THREAD_FIND_ACTIVE_KEY, THREAD_FIND_MATCH_TOP);
                // A long message may hold its first matching word well below its top.
                if let Some(item_id) = self.thread_find_active_item.as_deref() {
                    tx.scroll_key_to(thread_find_word_key(item_id), THREAD_FIND_MATCH_TOP);
                }
            }
            if let Some(subkey) = self.pending_scroll_to_subkey.take() {
                // `scroll_target_key` mounts the adopting virtual turn on this frame; promote
                // `subkey` to land on the exact inner item on the immediate follow-up frame.
                self.pending_scroll_to_key = Some((subkey, at));
                self.pending_instant_commit = true;
                tx.wake_after(Duration::from_millis(1));
            }
            dirty = true;
        }
        if let Some(tid) = self.pending_popout_thread.take() {
            self.pop_out_thread(&tid, tx);
            dirty = true;
        }
        if let Some(copied) = self.pending_copy.take() {
            tx.copy(copied);
            dirty = true;
        }
        // A row can only be scrolled to while the tree is on screen, not under search results.
        let files_visible = self.is_files_visible();
        if !self.showing_file_search() && files_visible {
            dirty |= self.file_tree.apply_reveal(tx);
        }
        if files_visible
            && !self.selected_file_loading
            && let Some((ref target_path, line_0based)) = self.pending_file_scroll_line
            && self.selected_file.as_deref() == Some(target_path.as_str())
        {
            let line_px = self.file_view_line_px.get().max(14.0);
            let target_y = if line_0based == 0 {
                0.0
            } else {
                ((line_0based as f32) * line_px - 96.0).max(0.0)
            };
            tx.scroll_to_instant("file-code-scroll", 0.0, target_y);
            self.pending_file_scroll_line = None;
            dirty = true;
        }
        if self.is_diff_visible()
            && !matches!(self.diff_load, DiffLoad::Loading { .. })
            && let Some(path) = self.pending_diff_file.take()
        {
            dirty |= self.scroll_diff_to_file(&path, tx);
        }
        if self.pending_diff_note.is_some() && self.is_diff_visible() {
            dirty |= self.scroll_to_pending_note(tx);
        }
        if std::mem::take(&mut self.pending_cold_trim) {
            tx.request_cold_trim();
        }
        if let Some(deadline) = self.pending_banner_wake.get() {
            const BANNER_WAKE: rune::WakeKey = rune::WakeKey::new(0x6261_6e6e_6572_776b);
            if now >= deadline {
                self.pending_banner_wake.set(None);
                tx.cancel_wake(BANNER_WAKE);
            } else {
                tx.wake_after_key(BANNER_WAKE, deadline - now);
            }
        }
        if let Some(side_tid) = self.pending_side_chat_scroll_bottom.take() {
            tx.scroll_to_bottom(format!("side-chat-scroll/{side_tid}"));
            dirty = true;
        }
        if std::mem::take(&mut self.master.pending_scroll_bottom) {
            tx.scroll_to_bottom(super::MASTER_SCROLL_KEY);
            tx.scroll_to_bottom(super::HUB_SCROLL_KEY);
            dirty = true;
        }
        if !self.pending_scroll_into_view.is_empty() {
            for key in std::mem::take(&mut self.pending_scroll_into_view) {
                tx.scroll_into_view(key);
            }
            dirty = true;
        }
        let composer_on_screen = self.is_chat_composer_on_screen();
        let composer_just_appeared = composer_on_screen && !self.was_chat_composer_visible;
        self.was_chat_composer_visible = composer_on_screen;
        if composer_just_appeared && self.pending_focus_key.is_none() {
            self.composer.focused = true;
            self.pending_focus_composer = true;
            self.pending_focus_composer_passes = self.pending_focus_composer_passes.max(2);
        }

        // Nothing behind an open dialog may take the keyboard; a field in the dialog may.
        if let Some(focus_key) = self.pending_focus_key.take()
            && (self.active_modal == ActiveModal::None
                || self.active_modal == ActiveModal::Settings && focus_key == UI_REQUEST_FIELD)
            && self.renaming_thread.is_none()
        {
            self.composer.focused = focus_key == "composer-input";
            if focus_key == UI_REQUEST_FIELD {
                tx.focus_when_shown(&focus_key, false);
                // The user may have asked from further down the page.
                tx.scroll_into_view(&focus_key);
            } else if matches!(
                focus_key.as_str(),
                super::MASTER_INPUT_KEY
                    | super::MASTER_NEW_WORK_INPUT_KEY
                    | "master-launch-base-search"
                    | "sc-model-picker-search"
                    | "master-sheet-reply-input"
                    | "composer-input"
            ) {
                tx.focus_when_shown(&focus_key, false);
            } else {
                tx.focus(&focus_key, false);
            }
            self.pending_focus_composer = false;
            self.pending_focus_composer_passes = 0;
            dirty = true;
        } else if composer_on_screen
            && (std::mem::take(&mut self.pending_focus_composer)
                || self.pending_focus_composer_passes > 0)
        {
            self.pending_focus_composer_passes =
                self.pending_focus_composer_passes.saturating_sub(1);
            self.composer.focused = true;
            tx.focus_when_shown("composer-input", false);
            dirty = true;
        }
        dirty
    }

    pub fn show_tooltip(
        &mut self,
        anchor_key: impl Into<String>,
        action: impl Into<String>,
        shortcut: Option<&'static str>,
        placement: rune_kit::Placement,
    ) {
        self.active_tooltip = Some(ActiveTooltip {
            anchor_key: anchor_key.into(),
            action: action.into(),
            shortcut,
            placement,
        });
    }

    pub fn hide_tooltip(&mut self, anchor_key: &str) -> bool {
        if self
            .active_tooltip
            .as_ref()
            .is_some_and(|t| t.anchor_key == anchor_key)
        {
            self.active_tooltip = None;
            true
        } else {
            false
        }
    }

    pub fn clear_active_tooltip(&mut self) {
        self.active_tooltip = None;
    }

    /// Opens or closes the right panel. From a page without one, goes to the thread with its
    /// panel open.
    pub fn toggle_right_panel(&mut self) {
        self.clear_active_tooltip();
        let from_elsewhere = !self.has_right_panel_page();
        if from_elsewhere {
            self.switch_tab(WorkspaceTab::Chat);
        }
        self.preserve_timeline_scroll_on_layout_change();
        let key = self.right_panel_scope_key();
        let entry = self.right_panel_by_thread.entry(key).or_default();
        let was_open = entry.is_open;
        entry.is_open = from_elsewhere || !entry.is_open;
        if !entry.is_open {
            entry.maximized = false;
            self.side_chat_model_picker_thread = None;
        }
        let opened = entry.is_open;
        if opened && !was_open {
            self.thread_workspace_card_open = false;
            self.thread_card_popover = false;
            self.thread_card_menu = None;
        }
        self.right_panel_add_menu_open = false;
        self.sync_right_panel_pane();
        if opened {
            self.load_visible_surface();
        }
    }

    pub fn close_right_panel(&mut self) {
        self.clear_active_tooltip();
        self.preserve_timeline_scroll_on_layout_change();
        let key = self.right_panel_scope_key();
        let mut was_open = false;
        if let Some(entry) = self.right_panel_by_thread.get_mut(&key) {
            was_open = entry.is_open;
            entry.is_open = false;
            entry.maximized = false;
            if entry.surfaces.is_empty() {
                self.right_panel_by_thread.remove(&key);
            }
        }
        if was_open {
            self.pending_cold_trim = true;
            if !self.is_diff_visible() {
                self.item_details.clear_in_diff();
            }
        }
        self.side_chat_model_picker_thread = None;
        self.right_panel_add_menu_open = false;
        self.sync_right_panel_pane();
        self.close_right_panel_focus_sync();
    }

    pub(super) fn close_right_panel_focus_sync(&mut self) {
        if self.active_tab == WorkspaceTab::Chat && !self.is_right_panel_maximized() {
            self.request_focus_composer();
        }
    }

    /// Expands or restores the right panel, opening it first if needed.
    pub fn toggle_right_panel_maximized(&mut self) {
        if !self.is_right_panel_open() {
            self.toggle_right_panel();
            if self.is_right_panel_maximized() {
                return;
            }
        }
        self.preserve_timeline_scroll_on_layout_change();
        let key = self.right_panel_scope_key();
        let entry = self.right_panel_by_thread.entry(key).or_default();
        if entry.is_open {
            entry.maximized = !entry.maximized;
            if !entry.maximized && self.active_tab == WorkspaceTab::Chat {
                self.request_focus_composer();
            }
        }
    }

    fn right_panel_open_surface_in_scope(
        &mut self,
        scope_key: String,
        surface: RightPanelSurface,
    ) {
        let is_current_scope = scope_key == self.right_panel_scope_key();
        let id = surface.id.clone();
        let was_open = self
            .right_panel_by_thread
            .get(&scope_key)
            .is_some_and(|p| p.is_open);
        if is_current_scope && !was_open {
            self.preserve_timeline_scroll_on_layout_change();
        }
        let entry = self.right_panel_by_thread.entry(scope_key).or_default();
        if !entry.surfaces.iter().any(|s| s.id == id) {
            entry.surfaces.push(surface);
        }
        entry.active_surface_id = Some(id.clone());
        entry.is_open = true;
        if is_current_scope {
            self.pending_scroll_into_view.push(format!("rp-tab/{id}"));
        }
        if is_current_scope && !was_open {
            // Auto-tuck inline Thread Details card when the right panel opens (Electron parity);
            // user can still click `[SquareMenuIcon]` anytime to toggle it as a popover.
            self.thread_workspace_card_open = false;
            self.thread_card_popover = false;
        }
        self.diff_files_menu = None;
        self.right_panel_add_menu_open = false;
        self.sync_right_panel_pane();
    }

    fn open_chat_right_panel_surface(&mut self, id: &str, kind: RightPanelSurfaceKind) {
        if self.active_tab != WorkspaceTab::Chat {
            self.switch_tab(WorkspaceTab::Chat);
        }
        self.right_panel_open_surface(RightPanelSurface {
            id: id.to_owned(),
            kind,
        });
    }

    /// Removes `surface_id` from `scope_key`'s right panel, advancing `active_surface_id` to the
    /// neighboring tab if it was active and closing the panel when that empties it.
    fn remove_right_panel_surface_at(
        &mut self,
        scope_key: &str,
        surface_id: &str,
    ) -> (Option<RightPanelSurface>, Option<ResolvedThreadPr>, bool) {
        let Some(entry) = self.right_panel_by_thread.get_mut(scope_key) else {
            return (None, None, false);
        };
        let Some(pos) = entry.surfaces.iter().position(|s| s.id == surface_id) else {
            return (None, None, false);
        };
        let removed = entry.surfaces.remove(pos);
        let mut next_active_pr = None;
        if entry.active_surface_id.as_deref() == Some(surface_id) {
            let next = entry
                .surfaces
                .get(pos)
                .or_else(|| pos.checked_sub(1).and_then(|i| entry.surfaces.get(i)));
            entry.active_surface_id = next.map(|s| s.id.clone());
            if let Some(RightPanelSurface {
                kind: RightPanelSurfaceKind::PullRequest(pr),
                ..
            }) = next
            {
                next_active_pr = Some(pr.as_ref().clone());
            }
        }
        let closed_panel = if entry.surfaces.is_empty() {
            let was_open = entry.is_open;
            self.right_panel_by_thread.remove(scope_key);
            if was_open {
                self.pending_cold_trim = true;
            }
            was_open
        } else {
            false
        };
        (Some(removed), next_active_pr, closed_panel)
    }

    pub fn right_panel_open_surface(&mut self, surface: RightPanelSurface) {
        if !self.has_right_panel_page() {
            self.switch_tab(WorkspaceTab::Chat);
        }
        let key = self.right_panel_scope_key();
        self.right_panel_open_surface_in_scope(key, surface);
    }

    pub fn right_panel_activate_surface(&mut self, surface_id: &str) {
        let key = self.right_panel_scope_key();
        let target_surface = self
            .right_panel_by_thread
            .get(&key)
            .and_then(|p| p.surfaces.iter().find(|s| s.id == surface_id))
            .map(|s| s.kind.clone());
        let mut opened_now = false;
        if let Some(entry) = self.right_panel_by_thread.get_mut(&key)
            && entry.surfaces.iter().any(|s| s.id == surface_id)
        {
            opened_now = !entry.is_open;
            entry.active_surface_id = Some(surface_id.to_owned());
            entry.is_open = true;
            self.pending_scroll_into_view
                .push(format!("rp-tab/{surface_id}"));
        }
        if opened_now {
            self.thread_workspace_card_open = false;
            self.thread_card_popover = false;
            self.thread_card_menu = None;
        }
        self.diff_files_menu = None;
        self.right_panel_add_menu_open = false;
        match target_surface {
            Some(RightPanelSurfaceKind::PullRequest(pr)) => {
                let pr_key = pr.key();
                self.ensure_pr_view_loaded(self.selected_thread.clone(), *pr);
                self.pending_scroll_into_view
                    .push(format!("pr-switch/{pr_key}"));
            }
            Some(RightPanelSurfaceKind::Diff) => self.refresh_active_diff(),
            Some(RightPanelSurfaceKind::Files) => self.show_workspace_files(),
            Some(
                RightPanelSurfaceKind::SideChat { thread_id, .. }
                | RightPanelSurfaceKind::Subagent { thread_id, .. },
            ) => {
                self.mark_thread_visited(&thread_id);
                if self.timelines.contains_key(&thread_id) {
                    self.prefetch_thread_media(&thread_id);
                } else {
                    self.subscribe_side_thread(&thread_id, false);
                }
            }
            Some(RightPanelSurfaceKind::Terminal) => self.focus_terminal(),
            Some(RightPanelSurfaceKind::Browser) => self.focus_browser(),
            _ => {}
        }
        self.sync_right_panel_pane();
    }

    pub fn reopen_last_closed_right_panel_surface(&mut self) -> bool {
        let current_scope = self.right_panel_scope_key();
        // A tab belongs to the thread it was closed in, and shows nothing of use in another.
        let Some(idx) = self
            .closed_right_panel_tabs
            .iter()
            .rposition(|(scope, _)| scope == &current_scope)
        else {
            return false;
        };
        let (_, surface) = self.closed_right_panel_tabs.remove(idx);
        match &surface.kind {
            RightPanelSurfaceKind::PullRequest(pr)
                if self.active_tab == WorkspaceTab::PullRequests =>
            {
                self.open_thread_pr(None, pr.as_ref().clone());
                return true;
            }
            RightPanelSurfaceKind::PullRequest(pr) => {
                self.ensure_pr_view_loaded(self.selected_thread.clone(), pr.as_ref().clone());
            }
            RightPanelSurfaceKind::SideChat { .. }
            | RightPanelSurfaceKind::Subagent { .. } => {}
            RightPanelSurfaceKind::Terminal => {
                self.open_right_panel_terminal();
                return true;
            }
            RightPanelSurfaceKind::Browser => {
                self.open_right_panel_browser();
                return true;
            }
            _ => {}
        }
        let kind = surface.kind.clone();
        self.right_panel_open_surface(surface);
        match kind {
            RightPanelSurfaceKind::Diff => self.refresh_active_diff(),
            RightPanelSurfaceKind::Files => self.show_workspace_files(),
            RightPanelSurfaceKind::SideChat { thread_id, .. }
            | RightPanelSurfaceKind::Subagent { thread_id, .. } => {
                self.subscribe_side_thread(&thread_id, false);
            }
            _ => {}
        }
        true
    }

    pub fn right_panel_close_surface(&mut self, surface_id: &str) {
        self.clear_active_tooltip();
        let key = self.right_panel_scope_key();
        let was_active_pr_id = surface_id.strip_prefix("pr:").map(str::to_owned);
        let (removed, next_active_pr, mut closed_panel) =
            self.remove_right_panel_surface_at(&key, surface_id);
        let mut closed_side_thread_id: Option<String> = None;
        if let Some(removed) = removed {
            self.closed_right_panel_tabs
                .push((key.clone(), removed.clone()));
            if self.closed_right_panel_tabs.len() > 20 {
                let excess = self.closed_right_panel_tabs.len() - 20;
                self.closed_right_panel_tabs.drain(0..excess);
            }
            if let RightPanelSurfaceKind::SideChat { thread_id, .. }
            | RightPanelSurfaceKind::Subagent { thread_id, .. } = removed.kind
            {
                closed_side_thread_id = Some(thread_id);
            }
        } else if let Some(entry) = self.right_panel_by_thread.get_mut(&key)
            && entry.surfaces.is_empty()
            && entry.is_open
        {
            entry.is_open = false;
            entry.maximized = false;
            closed_panel = true;
        }

        if let Some(pr_key) = was_active_pr_id {
            if self.active_pr_view.as_ref().map(|v| v.key.as_str()) == Some(pr_key.as_str()) {
                self.active_pr_view = None;
            }
            self.take_cached_pr_view(&pr_key);
        }
        if surface_id == "terminal" {
            self.terminal_focused = false;
        }
        if let Some(side_tid) = closed_side_thread_id {
            let has_draft = self
                .side_chat_composers
                .get(&side_tid)
                .is_some_and(|draft| !draft.text.trim().is_empty());
            self.side_chat_away_from_bottom.remove(&side_tid);
            if self.side_chat_model_picker_thread.as_deref() == Some(side_tid.as_str()) {
                self.side_chat_model_picker_thread = None;
            }
            if !self.popout_threads.contains_key(&side_tid)
                && self.send_live(ClientCommand::UnsubscribeSideThread(side_tid.clone()))
                && !has_draft
            {
                // Matches Electron `useRightPanelSurfaceClose.ts`: delete side chat only if it
                // never received a user message/run; side chats with messages stay under Thread Details.
                // One with text waiting in its message box is in use.
                self.send_live(ClientCommand::DeleteThreadIfUnused(side_tid));
            }
        }
        if let Some(pr) = next_active_pr {
            self.ensure_pr_view_loaded(self.selected_thread.clone(), pr);
        }
        if closed_panel {
            self.right_panel_add_menu_open = false;
            self.preserve_timeline_scroll_on_layout_change();
            self.close_right_panel_focus_sync();
        }
        self.sync_right_panel_pane();
        self.load_visible_surface();
    }

    pub fn toggle_right_panel_diff(&mut self) {
        if self.is_diff_visible() {
            self.close_right_panel();
        } else {
            self.open_right_panel_diff();
        }
    }

    pub(super) fn clear_nav_history(&mut self) {
        self.nav_history.clear();
        self.nav_index = 0;
    }

    fn find_other_server_nav_thread(
        &self,
        tid: &str,
    ) -> Option<(&super::other_servers::OtherServer, &ThreadShell)> {
        self.other_servers.list().iter().find_map(|o| {
            let thread = o
                .thread(tid)
                .or_else(|| o.live.archived_threads.iter().find(|t| t.id == tid))?;
            Some((o, thread))
        })
    }

    pub(super) fn current_nav_entry(&self) -> Option<NavEntry> {
        match self.active_tab {
            WorkspaceTab::Master => Some(NavEntry::Master(self.current_master_sheet_kinds())),
            WorkspaceTab::PullRequests => Some(NavEntry::PullRequests),
            WorkspaceTab::Automations => Some(NavEntry::Automations),
            WorkspaceTab::Usage => Some(NavEntry::Usage),
            WorkspaceTab::Panel => self.custom.page.clone().map(NavEntry::Panel),
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                self.selected_thread.clone().map(NavEntry::Thread)
            }
        }
    }

    pub(super) fn is_nav_entry_valid(&self, entry: &NavEntry) -> bool {
        match entry {
            NavEntry::Master(stack) => stack.iter().all(|k| self.is_master_sheet_kind_valid(k)),
            NavEntry::Thread(tid) => {
                self.all_threads_iter()
                    .any(|t| t.id == *tid && t.deleted_at.is_none())
                    || self.find_other_server_nav_thread(tid).is_some_and(|(o, t)| {
                        t.deleted_at.is_none()
                            && o.reach == super::Reach::Live
                            && o.bridge.is_some()
                    })
            }
            NavEntry::PullRequests | NavEntry::Automations | NavEntry::Usage => true,
            NavEntry::Panel(id) => self.custom.look.spec.panels.contains_key(id),
        }
    }

    /// Seeds `nav_history` with the current Hub state (including any open Slide-Over Sheet stack)
    /// before clearing sheets to navigate out of Hub, so `Cmd+[` returns to the exact Hub sheet.
    pub(crate) fn seed_nav_history_for_master_exit(&mut self) {
        if self.nav_suppress_record || !self.is_master_page_active() {
            return;
        }
        if let Some(cur) = self.current_nav_entry() {
            if self.nav_history.is_empty() {
                self.nav_history.push(cur);
                self.nav_index = 0;
            } else if self.nav_history.get(self.nav_index) != Some(&cur) {
                self.record_nav_transition(None, cur);
            }
        }
    }

    pub(super) fn record_nav_transition(&mut self, prev: Option<NavEntry>, next: NavEntry) {
        if self.nav_suppress_record {
            return;
        }
        if self.nav_history.is_empty() {
            if let Some(prev_entry) = prev
                && prev_entry != next
            {
                self.nav_history.push(prev_entry);
                self.nav_index = 0;
            }
        } else if let Some(prev_entry) = prev
            && prev_entry != next
            && self.nav_history.get(self.nav_index) != Some(&prev_entry)
        {
            if self.nav_index + 1 < self.nav_history.len() {
                self.nav_history.truncate(self.nav_index + 1);
            }
            self.nav_history.push(prev_entry);
            self.nav_index = self.nav_history.len().saturating_sub(1);
        }
        if self.nav_history.get(self.nav_index) == Some(&next) {
            return;
        }
        if self.nav_index + 1 < self.nav_history.len() {
            self.nav_history.truncate(self.nav_index + 1);
        }
        self.nav_history.push(next);
        if self.nav_history.len() > 50 {
            let drop_n = self.nav_history.len() - 50;
            self.nav_history.drain(0..drop_n);
        }
        self.nav_index = self.nav_history.len().saturating_sub(1);
    }

    fn find_nav_target(&self, step: isize) -> Option<(usize, NavEntry)> {
        if self.nav_history.is_empty() || step == 0 {
            return None;
        }
        let current = self.current_nav_entry();
        if step < 0
            && let Some(at_cursor) = self.nav_history.get(self.nav_index)
            && current.as_ref() != Some(at_cursor)
            && self.is_nav_entry_valid(at_cursor)
        {
            return Some((self.nav_index, at_cursor.clone()));
        }
        let mut idx = self.nav_index;
        while let Some(next_idx) = idx.checked_add_signed(step) {
            let Some(candidate) = self.nav_history.get(next_idx) else {
                break;
            };
            idx = next_idx;
            if current.as_ref() != Some(candidate) && self.is_nav_entry_valid(candidate) {
                return Some((idx, candidate.clone()));
            }
        }
        None
    }

    pub fn can_navigate_back(&self) -> bool {
        self.find_nav_target(-1).is_some()
    }

    pub fn can_navigate_forward(&self) -> bool {
        self.find_nav_target(1).is_some()
    }

    pub(super) fn apply_nav_entry(&mut self, entry: NavEntry) -> bool {
        let prev_suppress = std::mem::replace(&mut self.nav_suppress_record, true);
        let applied = match entry {
            NavEntry::Master(stack) => {
                self.restore_master_sheet_stack(&stack);
                if self.active_tab != WorkspaceTab::Master {
                    self.switch_tab(WorkspaceTab::Master);
                } else {
                    self.sync_top_master_sheet_native_thread();
                    self.master_feed.bump();
                }
                true
            }
            NavEntry::Thread(tid) => {
                if self.thread_by_id(&tid).is_none() {
                    if let Some(env_id) = self
                        .find_other_server_nav_thread(&tid)
                        .map(|(s, _)| s.id.clone())
                    {
                        self.focus_environment(&env_id, Some(tid))
                    } else {
                        false
                    }
                } else {
                    self.select_thread(tid);
                    true
                }
            }
            NavEntry::PullRequests => {
                self.switch_tab(WorkspaceTab::PullRequests);
                true
            }
            NavEntry::Automations => {
                self.switch_tab(WorkspaceTab::Automations);
                true
            }
            NavEntry::Usage => {
                self.switch_tab(WorkspaceTab::Usage);
                true
            }
            NavEntry::Panel(id) => {
                self.open_panel_page(&id);
                true
            }
        };
        self.nav_suppress_record = prev_suppress;
        applied
    }

    fn navigate_thread_step(&mut self, step: isize) -> bool {
        let Some((idx, candidate)) = self.find_nav_target(step) else {
            return false;
        };
        let prev_index = self.nav_index;
        self.nav_index = idx;
        if !self.apply_nav_entry(candidate) {
            self.nav_index = prev_index;
            return false;
        }
        true
    }

    pub fn navigate_thread_back(&mut self) -> bool {
        self.navigate_thread_step(-1)
    }

    pub fn navigate_thread_forward(&mut self) -> bool {
        self.navigate_thread_step(1)
    }

    /// Steps back in the active window's navigation history (`Cmd+[` / toolbar `←`) and syncs
    /// focus & layout effects (including Hub Slide-Over Sheet focus/blur).
    pub fn navigate_back_in_window(&mut self, tx: &mut rune::Tx) -> bool {
        if super::in_popout_window(tx) {
            return false;
        }
        if self.navigate_thread_back() {
            if self.is_master_page_active() {
                self.focus_active_master_composer_in_window(tx);
            } else {
                self.apply_pending_layout_effects(tx);
            }
            return true;
        }
        false
    }

    /// Steps forward in the active window's navigation history (`Cmd+]` / toolbar `→`) and syncs
    /// focus & layout effects (including Hub Slide-Over Sheet focus/blur).
    pub fn navigate_forward_in_window(&mut self, tx: &mut rune::Tx) -> bool {
        if super::in_popout_window(tx) {
            return false;
        }
        if self.navigate_thread_forward() {
            if self.is_master_page_active() {
                self.focus_active_master_composer_in_window(tx);
            } else {
                self.apply_pending_layout_effects(tx);
            }
            return true;
        }
        false
    }

    pub fn select_adjacent_thread(&mut self, delta: isize) -> bool {
        let parts = self.partition_lab_threads();
        let mut ordered: Vec<String> = Vec::new();
        for t in parts
            .pinned
            .into_iter()
            .chain(parts.active)
            .chain(parts.working)
            .chain(parts.snoozed)
            .chain(parts.settled)
        {
            ordered.push(t.id.clone());
        }
        if ordered.is_empty() {
            return false;
        }
        let cur_idx = self
            .selected_thread
            .as_deref()
            .and_then(|cur| ordered.iter().position(|id| id == cur));
        let next_idx = match cur_idx {
            Some(i) => {
                let n = ordered.len() as isize;
                ((i as isize + delta).rem_euclid(n)) as usize
            }
            None => 0,
        };
        let target = ordered[next_idx].clone();
        if self.selected_thread.as_deref() == Some(target.as_str()) {
            return false;
        }
        self.select_thread(target);
        true
    }

    pub fn step_active_reasoning_effort(&mut self, delta: isize) -> bool {
        let Some(tid) = self.selected_thread.clone() else {
            return false;
        };
        let descriptors = self.active_model_option_descriptors();
        let Some(desc) = descriptors.into_iter().find(|d| {
            let id_lc = d.id.to_ascii_lowercase();
            let lbl_lc = d.label.to_ascii_lowercase();
            d.kind == "select"
                && !d.options.is_empty()
                && !id_lc.contains("fast")
                && !id_lc.contains("speed")
                && !id_lc.contains("tier")
                && (d.role.as_deref() == Some("reasoning")
                    || id_lc.contains("reason")
                    || id_lc.contains("effort")
                    || id_lc.contains("think")
                    || id_lc.contains("thought")
                    || lbl_lc.contains("effort")
                    || lbl_lc.contains("thinking"))
        }) else {
            return false;
        };
        let cur_val = self
            .active_thread()
            .and_then(|t| t.model_selection.option_str(&desc.id))
            .map(str::to_owned)
            .or_else(|| {
                desc.current_value
                    .as_ref()
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .or_else(|| {
                desc.options
                    .iter()
                    .find(|o| o.is_default == Some(true))
                    .map(|o| o.id.clone())
            })
            .unwrap_or_else(|| desc.options[0].id.clone());
        let cur_idx = desc
            .options
            .iter()
            .position(|o| o.id == cur_val)
            .unwrap_or(0);
        let max_idx = desc.options.len().saturating_sub(1);
        let next_idx = (cur_idx as isize + delta).clamp(0, max_idx as isize) as usize;
        if next_idx == cur_idx {
            return false;
        }
        let next_opt = &desc.options[next_idx];
        self.set_thread_model_option_str(&tid, &desc.id, next_opt.id.clone());
        self.set_notice_banner(format!("{}: {}", desc.label, next_opt.label));
        true
    }

    pub fn open_right_panel_diff(&mut self) {
        self.open_chat_right_panel_surface("diff", RightPanelSurfaceKind::Diff);
        if self.diff_dirty {
            self.rebuild_diff_state();
        }
        self.refresh_active_diff();
    }

    pub fn open_right_panel_files(&mut self) {
        self.open_chat_right_panel_surface("files", RightPanelSurfaceKind::Files);
        self.ensure_workspace_files();
    }

    pub fn open_right_panel_terminal(&mut self) {
        self.open_chat_right_panel_surface("terminal", RightPanelSurfaceKind::Terminal);
        // The terminal moves here from the drawer.
        self.terminal_open = false;
        self.focus_terminal();
    }

    pub fn open_right_panel_side_chat(
        &mut self,
        source_thread_id: &str,
        side_thread_id: String,
        title: String,
        focus_input: bool,
    ) {
        if self.active_tab != WorkspaceTab::Chat {
            self.switch_tab(WorkspaceTab::Chat);
        }
        let is_current_scope = self.selected_thread.as_deref() == Some(source_thread_id);
        self.right_panel_open_surface_in_scope(
            source_thread_id.to_owned(),
            RightPanelSurface {
                id: format!("side-chat:{side_thread_id}"),
                kind: RightPanelSurfaceKind::SideChat {
                    thread_id: side_thread_id.clone(),
                    title,
                },
            },
        );
        if is_current_scope {
            self.mark_thread_visited(&side_thread_id);
        }
        let composer = self
            .side_chat_composers
            .entry(side_thread_id.clone())
            .or_insert_with(|| crate::composer_md::new_edit(""));
        if focus_input && is_current_scope {
            composer.focused = true;
            self.pending_focus_key = Some(format!("side-chat-input/{side_thread_id}"));
        }
    }

    /// Opens a subagent thread in Electron's right-panel `SideThreadPane` by default (beside its
    /// parent thread) or in the main view when `open_in_main` is requested (Cmd-click / `↗` button).
    pub fn open_subagent_thread(
        &mut self,
        child_thread_id: String,
        title: String,
        driver: Option<String>,
        open_in_main: bool,
    ) {
        if open_in_main
            || self.selected_thread.is_none()
            || self.selected_thread.as_deref() == Some(child_thread_id.as_str())
        {
            self.select_thread(child_thread_id);
            return;
        }
        let Some(parent_id) = self.selected_thread.clone() else {
            self.select_thread(child_thread_id);
            return;
        };
        self.open_right_panel_subagent(&parent_id, child_thread_id, title, driver);
    }

    pub fn open_right_panel_subagent(
        &mut self,
        parent_thread_id: &str,
        child_thread_id: String,
        title: String,
        driver: Option<String>,
    ) {
        if self.active_tab != WorkspaceTab::Chat {
            self.switch_tab(WorkspaceTab::Chat);
        }
        let is_current_scope = self.selected_thread.as_deref() == Some(parent_thread_id);
        self.right_panel_open_surface_in_scope(
            parent_thread_id.to_owned(),
            RightPanelSurface {
                id: format!("subagent:{child_thread_id}"),
                kind: RightPanelSurfaceKind::Subagent {
                    thread_id: child_thread_id.clone(),
                    title,
                    driver,
                },
            },
        );
        if is_current_scope {
            self.mark_thread_visited(&child_thread_id);
        }
        self.subscribe_side_thread(&child_thread_id, false);
    }

    pub fn active_right_panel_thread_id(&self) -> Option<&str> {
        match self.active_right_panel_surface().map(|surf| &surf.kind) {
            Some(
                RightPanelSurfaceKind::SideChat { thread_id, .. }
                | RightPanelSurfaceKind::Subagent { thread_id, .. },
            ) => Some(thread_id.as_str()),
            _ => None,
        }
    }

    pub fn is_editable_side_chat_thread(&self, thread_id: &str) -> bool {
        if !self.is_right_panel_open() {
            return false;
        }
        match self.active_right_panel_surface().map(|surf| &surf.kind) {
            Some(RightPanelSurfaceKind::SideChat { thread_id: tid, .. }) => tid == thread_id,
            Some(RightPanelSurfaceKind::Subagent { thread_id: tid, .. }) if tid == thread_id => {
                let sub_shell = self.all_threads_iter().find(|t| t.id == thread_id);
                let live_rec = self.subagent_record_for_child(thread_id);
                let is_provider_native =
                    sub_shell.is_some_and(ThreadShell::is_provider_native_subagent)
                        || live_rec.is_some_and(|r| r.origin.as_deref() == Some("provider_native"));
                !is_provider_native
            }
            _ => false,
        }
    }

    pub fn side_chat_composer_mut(&mut self, side_thread_id: &str) -> &mut TextEdit {
        self.side_chat_composers
            .entry(side_thread_id.to_owned())
            .or_insert_with(|| crate::composer_md::new_edit(""))
    }

    pub fn send_side_chat_message(&mut self, side_thread_id: &str) {
        if !self.can("orchestration:operate") || self.is_connection_offline() {
            return;
        }
        let raw_text = self
            .side_chat_composers
            .get(side_thread_id)
            .map(|e| crate::composer_md::to_markdown(e).trim().to_owned())
            .unwrap_or_default();
        let has_citations = self
            .side_chat_citations
            .get(side_thread_id)
            .is_some_and(|c| !c.is_empty());
        if (raw_text.is_empty() && !has_citations) || self.needs_server_to_send() {
            return;
        }
        let citations = self
            .side_chat_citations
            .remove(side_thread_id)
            .unwrap_or_default();
        let text = Self::compose_message_with_citations(&raw_text, &citations);
        let plain_seed = if !raw_text.is_empty() {
            raw_text.clone()
        } else {
            citations
                .first()
                .and_then(|c| {
                    c.comment
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            let t = c.text.trim();
                            (!t.is_empty()).then_some(t)
                        })
                })
                .unwrap_or(&text)
                .to_owned()
        };
        if let Some(ed) = self.side_chat_composers.get_mut(side_thread_id) {
            *ed = crate::composer_md::new_edit("");
            ed.focused = true;
        }
        self.side_chat_model_picker_thread = None;
        self.side_chat_away_from_bottom.remove(side_thread_id);
        self.pending_side_chat_scroll_bottom = Some(side_thread_id.to_owned());

        let side_shell = self
            .all_threads_iter()
            .find(|t| t.id == side_thread_id)
            .cloned();
        let is_first_user_msg = !self.side_chat_has_user_message(side_thread_id);
        let title_seed = is_first_user_msg
            .then(|| crate::protocol::truncate_title_seed(&plain_seed, 100))
            .filter(|s| !s.is_empty());
        let model_selection = side_shell
            .as_ref()
            .or_else(|| self.active_thread())
            .map(|t| t.model_selection.clone());

        if self.connection.is_live() {
            let side_busy = side_shell.as_ref().is_some_and(ThreadShell::is_busy);
            let message_id = Uuid::new_v4().to_string();
            if !side_busy {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == side_thread_id) {
                    thr.status = "starting".to_owned();
                    thr.updated_at = now_iso8601_utc();
                }
                self.optimistic_running_threads
                    .insert(side_thread_id.to_owned(), Instant::now());
            }
            self.send_live(ClientCommand::SendMessage {
                thread_id: side_thread_id.to_owned(),
                message_id: message_id.clone(),
                draft: Box::new(MessageDraft::text_only(ComposerKind::SideChat, text.clone())),
                model_selection,
                title_seed,
                dispatch_mode: None,
                target_run_id: None,
            });
            if !side_busy {
                self.timelines
                    .entry(side_thread_id.to_owned())
                    .or_default()
                    .push(TimelineItem::UserMessage {
                        id: format!("local-{message_id}"),
                        message_id,
                        text,
                        attachments: Vec::new(),
                        timestamp: "now".to_owned(),
                        automation: None,
                    });
            }
        } else {
            let u_id = format!("local-side-u-{}", Uuid::new_v4());
            let a_id = format!("local-side-a-{}", Uuid::new_v4());
            let timeline = self.timelines.entry(side_thread_id.to_owned()).or_default();
            timeline.push(TimelineItem::UserMessage {
                id: u_id.clone(),
                message_id: u_id,
                text: text.clone(),
                attachments: Vec::new(),
                timestamp: "now".to_owned(),
                automation: None,
            });
            timeline.push(TimelineItem::AssistantMessage {
                id: a_id.clone(),
                message_id: a_id,
                text: format!("Side chat reply (demo) for:\n\n> {text}"),
                streaming: false,
                timestamp: "now".to_owned(),
                meta: None,
            });
            if let Some(thr) = self.threads.iter_mut().find(|t| t.id == side_thread_id) {
                if is_first_user_msg && thr.title == "Side chat" {
                    let seed = crate::protocol::truncate_title_seed(&text, 48);
                    if !seed.is_empty() {
                        thr.title = seed;
                    }
                }
                thr.item_count += 2;
            }
        }
    }

    pub fn side_chat_has_user_message(&self, side_thread_id: &str) -> bool {
        if self.timelines.get(side_thread_id).is_some_and(|items| {
            items
                .iter()
                .any(|it| matches!(it, TimelineItem::UserMessage { .. }))
        }) {
            return true;
        }
        self.all_threads_iter()
            .find(|t| t.id == side_thread_id)
            .is_some_and(|t| t.item_count > 0)
    }

    /// Matches Electron's `SideThreadPane` "Add to chat" button: attaches this side chat as a
    /// thread context reference on the main thread's next message and focuses the main composer.
    pub fn add_side_chat_to_main_composer(&mut self, side_thread_id: &str) {
        if !self.side_chat_has_user_message(side_thread_id) {
            return;
        }
        let title = self
            .all_threads_iter()
            .find(|t| t.id == side_thread_id)
            .map(|t| t.title.clone())
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Side chat".to_owned());
        let env_id = self.environment.environment_id.clone();
        if !self
            .composer_context_threads
            .iter()
            .any(|(_, tid, _)| tid == side_thread_id)
        {
            self.composer_context_threads
                .push((env_id, side_thread_id.to_owned(), title));
        }
        self.request_focus_composer();
    }

    pub fn remove_composer_context_thread(&mut self, thread_id: &str) {
        self.composer_context_threads
            .retain(|(_, tid, _)| tid != thread_id);
    }

    /// Matches Electron's `SideThreadPane` Delete button: deletes the side chat thread and closes its tab.
    pub fn delete_side_chat(&mut self, side_thread_id: &str) {
        if !self.can("orchestration:operate") {
            return;
        }
        self.forget_side_chat(side_thread_id);
        self.threads.retain(|t| t.id != side_thread_id);
        self.timelines.remove(side_thread_id);
        self.timeline_lru.retain(|id| id != side_thread_id);
        self.timeline_run_ids.remove(side_thread_id);
        self.thread_history.remove(side_thread_id);
        self.thread_subagents.remove(side_thread_id);
        self.thread_sequences.remove(side_thread_id);
        if self.send_live(ClientCommand::UnsubscribeSideThread(
            side_thread_id.to_owned(),
        )) {
            self.send_live(ClientCommand::DeleteThread(side_thread_id.to_owned()));
        }
        self.sync_right_panel_pane();
    }

    /// Drops what is kept for a side chat or subagent thread that was deleted: its tabs (open and
    /// closed) and its draft. Closes any right panel whose last tab was removed.
    pub(super) fn forget_side_chat(&mut self, side_thread_id: &str) {
        let side_surf_id = format!("side-chat:{side_thread_id}");
        let sub_surf_id = format!("subagent:{side_thread_id}");
        self.closed_right_panel_tabs
            .retain(|(_, surface)| surface.id != side_surf_id && surface.id != sub_surf_id);
        let active_scope = self.right_panel_scope_key();
        let scopes: Vec<String> = self.right_panel_by_thread.keys().cloned().collect();
        let mut closed_active_panel = false;
        for scope_key in scopes {
            for surf_id in [side_surf_id.as_str(), sub_surf_id.as_str()] {
                while let (Some(_), _, closed) =
                    self.remove_right_panel_surface_at(&scope_key, surf_id)
                {
                    if closed && scope_key == active_scope {
                        closed_active_panel = true;
                    }
                }
            }
        }
        if closed_active_panel {
            self.clear_active_tooltip();
            self.right_panel_add_menu_open = false;
            self.preserve_timeline_scroll_on_layout_change();
            self.close_right_panel_focus_sync();
        }
        self.side_chat_composers.remove(side_thread_id);
        self.side_chat_citations.remove(side_thread_id);
        self.side_chat_away_from_bottom.remove(side_thread_id);
        if self.side_chat_model_picker_thread.as_deref() == Some(side_thread_id) {
            self.side_chat_model_picker_thread = None;
        }
        self.composer_context_threads
            .retain(|(_, tid, _)| tid != side_thread_id);
        for draft in self.composer_drafts.values_mut() {
            draft.context_threads.retain(|(_, tid, _)| tid != side_thread_id);
        }
    }

    pub fn thread_side_chats(&self, parent_thread_id: &str) -> Vec<&ThreadShell> {
        let indices: Vec<usize> = {
            let mut cache = self.entity_cache.borrow_mut();
            let t_rev = self.threads.rev();
            if cache.side_chats_rev != t_rev {
                cache.side_chats_rev = t_rev;
                cache.side_chats_by_parent.clear();
                for (i, t) in self.threads.iter().enumerate() {
                    if t.deleted_at.is_none()
                        && t.is_side_chat()
                        && let Some(parent) = t.parent_thread_id()
                    {
                        cache
                            .side_chats_by_parent
                            .entry(parent.to_owned())
                            .or_default()
                            .push(i);
                    }
                }
            }
            match cache.side_chats_by_parent.get(parent_thread_id) {
                Some(v) => v.clone(),
                None => return Vec::new(),
            }
        };
        let mut list: Vec<&ThreadShell> = indices
            .into_iter()
            .filter_map(|i| self.threads.get(i))
            .collect();
        if list.len() > 1 {
            self.rank_side_chats(&mut list);
        }
        list
    }

    /// Advances the thinking/activity shimmer sweep at ~20Hz ONLY while a visible thread or open
    /// Side Chat is actively working; returns `false` (0 GPU work) whenever idle.
    pub fn open_side_chat_from_sidebar(&mut self, side_thread_id: &str) {
        let (parent_id, title) = match self.all_threads_iter().find(|t| t.id == side_thread_id) {
            Some(sc) => {
                let parent = sc
                    .lineage
                    .as_ref()
                    .and_then(|l| l.parent_thread_id.clone())
                    .or_else(|| self.selected_thread.clone());
                let title = if sc.title.trim().is_empty() {
                    "Side chat".to_owned()
                } else {
                    sc.title.clone()
                };
                (parent, title)
            }
            None => return,
        };
        let Some(parent_id) = parent_id else {
            return;
        };
        if self.selected_thread.as_deref() != Some(parent_id.as_str()) {
            self.select_thread(parent_id.clone());
        } else if !self.timelines.contains_key(&parent_id)
            && self.send_live(ClientCommand::SelectThread(parent_id.clone()))
        {
            self.loading_threads.insert(parent_id.clone());
        }
        self.mark_thread_visited(side_thread_id);
        self.open_right_panel_side_chat(&parent_id, side_thread_id.to_owned(), title, true);
        self.subscribe_side_thread(side_thread_id, false);
    }

    pub fn reopen_existing_side_chat(&mut self, side_thread_id: &str) {
        self.open_side_chat_from_sidebar(side_thread_id);
    }

    pub fn interrupt_side_chat(&mut self, side_thread_id: &str) {
        self.stop_thread_by_id(side_thread_id);
    }

    pub fn can_open_panel_option(&self, option: PanelOption) -> bool {
        let has_linked_prs =
            || self.active_thread().is_some_and(|t| !t.active_pull_requests().is_empty());
        match option {
            PanelOption::PullRequest => !self.pull_requests.is_empty() || has_linked_prs(),
            PanelOption::LinkedPullRequests => has_linked_prs(),
            PanelOption::SideChat => self.selected_thread.is_some(),
            PanelOption::Browser => self.selected_thread.is_some() && self.can_browse(),
            PanelOption::Diff
            | PanelOption::Files
            | PanelOption::Terminal
            | PanelOption::Details => true,
        }
    }

    pub fn open_panel_option(&mut self, option: PanelOption) {
        self.right_panel_add_menu_open = false;
        match option {
            PanelOption::Diff => self.open_right_panel_diff(),
            PanelOption::Files => self.open_right_panel_files(),
            PanelOption::PullRequest => self.open_right_panel_primary_pr(),
            PanelOption::LinkedPullRequests => self.open_right_panel_linked_prs(),
            PanelOption::SideChat => self.start_side_chat(None),
            PanelOption::Terminal => self.open_right_panel_terminal(),
            PanelOption::Browser => self.open_right_panel_browser(),
            PanelOption::Details => self.open_right_panel_details(),
        }
    }

    /// Whether a panel option's letter opens it right now: its list is on screen, and the letter
    /// isn't text for a field.
    pub fn panel_letters_active(&self) -> bool {
        self.active_tab == WorkspaceTab::Chat
            && self.is_right_panel_open()
            && self.active_modal == ActiveModal::None
            && (self.right_panel_add_menu_open
                || (self.active_right_panel_surface().is_none()
                    && !self.is_any_text_input_focused()))
    }

    pub fn open_right_panel_details(&mut self) {
        self.right_panel_open_surface(RightPanelSurface {
            id: "details".to_owned(),
            kind: RightPanelSurfaceKind::Details,
        });
    }

    pub fn open_right_panel_linked_prs(&mut self) {
        self.open_chat_right_panel_surface("linked-prs", RightPanelSurfaceKind::LinkedPullRequests);
    }

    pub fn open_right_panel_primary_pr(&mut self) {
        if let Some(thr) = self.active_thread().cloned() {
            let mut prs = thr.active_pull_requests();
            if let Some(pr) = prs.drain(..).next() {
                self.open_thread_pr(Some(thr.id), pr);
                return;
            }
        }
        if let Some(entry) = self.pull_requests.first().cloned() {
            self.open_pull_request_entry(&entry);
        }
    }

    pub(super) fn ensure_pr_view_loaded(&mut self, thread_id: Option<String>, pr: ResolvedThreadPr) {
        self.ensure_pr_view_loaded_in_env(thread_id, None, pr);
    }

    pub(super) fn ensure_pr_view_loaded_in_env(
        &mut self,
        thread_id: Option<String>,
        env_id: Option<String>,
        pr: ResolvedThreadPr,
    ) {
        self.note_user_activity();
        let is_new = self.show_pr_view_in_env(thread_id, env_id, pr);
        if is_new {
            self.request_active_pr_detail(false);
        } else {
            self.activate_active_pr_view(true);
        }
    }

    /// Ensures the active PR view has fresh detail, activity, stack (when supported), and review
    /// guide — reusing cached detail when it is fresh (< 60 s) or merged and not invalidated.
    fn activate_active_pr_view(&mut self, revalidate_when_stale: bool) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        if !view.can_load() {
            return;
        }
        let env_id = view.environment_id.clone();
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let now = Instant::now();
        let has_detail = view.detail.is_some();
        let is_merged = view
            .detail
            .as_ref()
            .is_some_and(|d| d.state.eq_ignore_ascii_case("merged"));
        let fresh_enough = has_detail
            && !view.invalidated
            && (is_merged
                || view.detail_loaded_at.is_some_and(|at| {
                    now.saturating_duration_since(at) < Duration::from_secs(PR_DETAIL_FRESH_SECS)
                }));
        let backed_off = self.is_pr_env_rate_limited(env_id.as_deref(), now);

        if fresh_enough || (has_detail && backed_off) {
            let key = view.key.clone();
            let loaded_at = view.detail_loaded_at.unwrap_or(now);
            if self.pr_follow.last_view_read_key() != Some(key.as_str()) {
                self.pr_follow.reads_view(&key, loaded_at);
            }
            if !backed_off {
                self.ensure_active_pr_activity_loaded();
                self.ensure_active_pr_stack_loaded();
                if self.env_review_guides_enabled(env_id.as_deref()) {
                    self.ensure_active_pr_review_guide_loaded();
                }
            }
            return;
        }

        if has_detail {
            let fresh = (revalidate_when_stale || view.invalidated) && !is_merged;
            self.request_active_pr_detail(fresh);
        } else {
            self.request_active_pr_detail(false);
        }
    }

    fn ensure_active_pr_stack_loaded(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let cmd = self.active_pr_view.as_mut().and_then(|view| {
            let supports_stacks = view
                .detail
                .as_ref()
                .and_then(|d| d.capabilities.as_ref())
                .is_some_and(|c| c.stacks == Some(true));
            if supports_stacks && !view.stack_requested && view.can_load() {
                view.stack_requested = true;
                Some(pr_cmd!(view, LoadPullRequestStack))
            } else {
                None
            }
        });
        if let Some(cmd) = cmd {
            self.send_to_pr_env(env_id.as_deref(), cmd);
        }
    }

    /// Makes `pr` the active view without loading it. Returns whether the view is new.
    fn show_pr_view_in_env(
        &mut self,
        thread_id: Option<String>,
        env_id: Option<String>,
        pr: ResolvedThreadPr,
    ) -> bool {
        let key = pr.key();
        let target_env = self.normalize_env_id(env_id.as_deref());
        if self.active_pr_view.as_ref().is_some_and(|v| {
            v.key == key && self.same_view_env(v.environment_id.as_deref(), target_env.as_deref())
        }) {
            return false;
        }
        // Neither belongs to the pull request that comes into view.
        self.close_pr_reply();
        self.pr_comment = TextEdit::default();
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        if let Some(prev) = self.active_pr_view.take() {
            self.cache_pr_view(prev);
        }
        if let Some(mut cached) = self.take_cached_pr_view(&key)
            && self.same_view_env(cached.environment_id.as_deref(), target_env.as_deref())
        {
            cached.prefetched_only = false;
            if cached.message_input.text.is_empty() {
                cached.message_new_thread = false;
            }
            self.active_pr_view = Some(cached);
            return false;
        }
        let project_id = if !pr.project_id.is_empty() {
            pr.project_id.clone()
        } else if self.is_focused_env(target_env.as_deref()) {
            self.active_thread()
                .map(|t| t.project_id.clone())
                .or_else(|| self.projects.first().map(|p| p.id.clone()))
                .unwrap_or_default()
        } else {
            self.projects_for_env(target_env.as_deref())
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default()
        };
        let repository = pr.repository_name();
        let mut view =
            OpenPullRequestView::new(project_id, pr.host, repository, pr.number, pr.url);
        view.environment_id = target_env;
        view.thread_id = thread_id;
        view.fallback_title = pr.title;
        view.fallback_state = pr.state;
        view.action_busy = self.pr_reviews.busy_action(&view.key);
        if self.env_is_live(view.environment_id.as_deref()) {
            view.loading = view.can_load();
            view.error = (!view.can_load()).then(|| {
                "This link doesn’t say which repository it is for. Open it in your browser."
                    .to_owned()
            });
        }
        self.active_pr_view = Some(view);
        true
    }

    /// Loads the open pull request with its comments and commits. `fresh` reads them from the host
    /// instead of the server's cache.
    fn request_active_pr_detail(&mut self, fresh: bool) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.can_load()) else {
            return;
        };
        view.loading = true;
        view.error = None;
        view.activity_requested = true;
        view.activity_error = None;
        let load = pr_cmd!(view, LoadPullRequestDetail, include_activity: true, fresh);
        let key = view.key.clone();
        self.pr_follow.reads_view(&key, Instant::now());
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    /// Reloads fresh detail, activity, stack, and (when viewing Files or previously loaded) diff
    /// for the active pull request directly from its host (`fresh: true`).
    pub fn refresh_active_pr_detail(&mut self) {
        self.note_user_activity();
        self.start_refresh_spin(RefreshTarget::PrDetail, false);
        self.reload_active_pr_detail_fresh();
    }

    /// Reads everything shown about the open pull request from its host again, and tries again
    /// what couldn't load.
    pub fn refresh_active_pr(&mut self) {
        self.refresh_active_pr_detail();
    }

    /// Forces a fresh (`fresh: true`) reload of the active PR's detail, activity, stack, and
    /// (when viewing Files or previously loaded) diff.
    pub(super) fn reload_active_pr_detail_fresh(&mut self) {
        let on_files_tab = self
            .active_pr_view
            .as_ref()
            .is_some_and(|v| v.tab == PrViewTab::Files);
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        self.clear_pr_rate_limit(env_id.as_deref());
        let mut fetch_stack: Option<ClientCommand> = None;
        let mut reload_diff = on_files_tab;
        if let Some(view) = self.active_pr_view.as_mut() {
            view.error = None;
            view.activity_error = None;
            view.stack_requested = false;
            view.stack_loaded = false;
            view.stack_error = None;
            view.bump_head_generation();
            if view
                .detail
                .as_ref()
                .and_then(|d| d.capabilities.as_ref())
                .is_some_and(|c| c.stacks == Some(true))
                && view.can_load()
            {
                view.stack_requested = true;
                fetch_stack = Some(pr_cmd!(view, LoadPullRequestStack));
            }
            if on_files_tab || view.diff.is_some() || view.diff_requested || view.diff_error.is_some() {
                view.drop_diff();
                reload_diff = true;
            }
        }
        self.request_active_pr_detail(true);
        if let Some(cmd) = fetch_stack {
            self.send_to_pr_env(env_id.as_deref(), cmd);
        }
        if reload_diff {
            self.request_active_pr_diff(true);
        }
    }

    pub fn retry_active_pr_diff(&mut self) {
        if let Some(view) = self.active_pr_view.as_mut() {
            view.drop_diff();
        }
        self.request_active_pr_diff(true);
    }

    pub fn show_more_pr_comments(&mut self) {
        if let Some(view) = self.active_pr_view.as_mut() {
            view.comments_shown += OpenPullRequestView::COMMENTS_PAGE;
        }
    }

    /// Opens `pr` on the Pull Requests page. `wait` holds the load back, so stepping through the
    /// list doesn't fetch every pull request on the way.
    #[cfg(test)]
    pub(super) fn select_page_pr(&mut self, pr: ResolvedThreadPr, wait: f64) {
        self.select_page_pr_in_env(None, pr, wait);
    }

    pub(super) fn select_page_pr_in_env(
        &mut self,
        env_id: Option<String>,
        pr: ResolvedThreadPr,
        wait: f64,
    ) {
        self.note_user_activity();
        self.pr_hover_prefetch_pending = None;
        self.pr_hover_prefetch_at = None;
        self.clear_active_tooltip();
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.close_pr_reply();
        self.show_pr_view_in_env(None, env_id, pr);
        self.pr_page_key = self.active_pr_view.as_ref().map(|v| v.key.clone());
        self.pr_page_load_wait = Some(wait);
    }

    /// Toggles the Finished (`merged`/`closed`) section on the Pull Requests list and lazily loads
    /// done PRs if only open PRs have been fetched so far.
    pub fn toggle_pr_done_open(&mut self) {
        self.note_user_activity();
        self.pr_done_open = !self.pr_done_open;
        if self.pr_done_open && self.pr_done_last_refreshed_at.is_none() {
            self.refresh_pull_requests_opts(true, true, true);
        }
    }

    /// Schedules or cancels a 50 ms hover-intent detail prefetch for a PR queue row so fast cursor
    /// sweeps across rows don't burst `pullRequests.detail` RPCs while deliberate hovers warm
    /// immediately before click.
    pub fn on_pr_row_hover(
        &mut self,
        env_id: Option<String>,
        key: &str,
        hovered: bool,
        tx: &mut Tx,
    ) {
        let norm_env = self.normalize_env_id(env_id.as_deref());
        if hovered {
            if !self.env_is_live(norm_env.as_deref())
                || self.is_pr_env_rate_limited(norm_env.as_deref(), Instant::now())
                || self
                    .pr_view(key)
                    .is_some_and(|v| self.same_view_env(v.environment_id.as_deref(), norm_env.as_deref()))
            {
                return;
            }
            self.pr_hover_prefetch_pending = Some((norm_env, key.to_owned()));
            self.pr_hover_prefetch_at = None;
            tx.wake_after(Duration::from_millis(50));
        } else if self.pr_hover_prefetch_pending.as_ref().is_some_and(|(e, k)| {
            k == key && self.same_view_env(e.as_deref(), norm_env.as_deref())
        }) {
            self.pr_hover_prefetch_pending = None;
            self.pr_hover_prefetch_at = None;
        }
    }

    /// Puts the page's own pull request back in view, or the first one that's waiting.
    pub(super) fn sync_pr_page(&mut self) {
        if self.active_tab != WorkspaceTab::PullRequests || self.pr_issues_subtab != 0 {
            return;
        }
        let entry: Option<(Option<String>, ResolvedThreadPr)> = self
            .pr_page_key
            .as_deref()
            .and_then(|key| self.find_env_pr_by_key(key))
            .map(|(eid, pr)| (Some(eid), make_resolved_pr_link(&pr)))
            .or_else(|| {
                crate::ui::prs_issues_view::open_env_pr_sections(self)
                    .first()
                    .and_then(|(_, prs)| prs.first().copied())
                    .map(|item| (Some(item.env_id.to_owned()), make_resolved_pr_link(item.pr)))
            });
        if let Some((env_id, pr)) = entry {
            self.select_page_pr_in_env(env_id, pr, 0.0);
        }
    }

    /// Moves the page's selection up or down the list and returns the row to bring into view.
    pub fn step_page_pr(&mut self, delta: isize) -> Option<String> {
        let mut rows: Vec<super::EnvPr<'_>> = crate::ui::prs_issues_view::open_env_pr_sections(self)
            .into_iter()
            .flat_map(|(_, prs)| prs)
            .collect();
        if pr_done_shown(self) {
            rows.extend(crate::ui::prs_issues_view::done_env_prs(self));
        }
        let at = rows
            .iter()
            .position(|p| Some(p.pr.key()) == self.pr_page_key);
        let next = match at {
            Some(i) => i.checked_add_signed(delta)?,
            None => 0,
        };
        let item = *rows.get(next)?;
        let row = pr_row_key(item.pr);
        let link = make_resolved_pr_link(item.pr);
        let env_id = (!item.env_id.is_empty()).then(|| item.env_id.to_owned());
        self.select_page_pr_in_env(env_id, link, 0.15);
        Some(row)
    }

    /// Whether the page shows its list and nothing beside it.
    pub fn pr_page_shows_only_list(&self) -> bool {
        self.pr_page_single_pane.get() && !self.pr_page_detail_open
    }

    /// Goes back from the pull request to the list, on a page with room for one of them.
    pub fn close_page_pr(&mut self) {
        self.clear_active_tooltip();
        self.pr_page_detail_open = false;
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.close_pr_reply();
        self.restore_prs_scroll();
    }

    /// Opens the pull request in view on the Pull Requests page at `file` if there is one to go to.
    pub fn open_active_pr_diff_on_page(&mut self, file: Option<usize>, tx: &mut Tx) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let env_id = view.environment_id.clone();
        let mut pr = make_resolved_pr_link(&view_entry(self, view));
        // The list may spell the repository another way, and this is to be the same view.
        pr.repository.clone_from(&view.repository);
        self.pr_issues_subtab = 0;
        self.switch_tab(WorkspaceTab::PullRequests);
        self.pr_page_detail_open = true;
        self.select_page_pr_in_env(env_id, pr, 0.0);
        self.set_pr_view_tab(PrViewTab::Files);
        if let (Some(file), Some(view)) = (file, self.active_pr_view.as_mut()) {
            view.diff_state.set_collapsed(file, false);
            view.diff_state.scroll_to_file(file, tx);
        }
        self.apply_pending_layout_effects(tx);
    }

    pub fn is_pr_page_refreshing(&self) -> bool {
        self.is_refresh_spinning(RefreshTarget::PrPage)
    }

    pub fn is_pr_detail_refreshing(&self) -> bool {
        self.is_refresh_spinning(RefreshTarget::PrDetail)
    }

    /// Reads the lists again, and the open pull request from its host.
    pub fn refresh_pr_page(&mut self) {
        self.note_user_activity();
        self.start_refresh_spin(RefreshTarget::PrPage, false);
        self.pr_page_load_wait = None;
        self.pr_page_load_at = None;
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
            })
            .map(|o| o.id.clone())
            .collect();
        // On the Issues subtab, refresh Issues directly without wiping server-side PR caches.
        if self.pr_issues_subtab == 1 {
            if focused_included {
                self.clear_issue_rate_limit(None);
            }
            for eid in &pooled_ids {
                self.clear_issue_rate_limit(Some(eid));
            }
            self.refresh_issues();
            return;
        }
        let now = Instant::now();
        let mut any_invalidated = false;
        if focused_included {
            self.clear_pr_rate_limit(None);
            if self.send_live(ClientCommand::InvalidatePullRequests {
                project_id: None,
                host: None,
                repository: None,
                number: None,
            }) {
                self.pr_page_invalidating = true;
                self.pr_follow.suppress_invalidate_echo(None, now);
                any_invalidated = true;
            }
        }
        for eid in pooled_ids {
            self.clear_pr_rate_limit(Some(&eid));
            if self.send_to_env(
                &eid,
                ClientCommand::InvalidatePullRequests {
                    project_id: None,
                    host: None,
                    repository: None,
                    number: None,
                },
            ) {
                self.pr_follow.suppress_invalidate_echo(Some(&eid), now);
                any_invalidated = true;
            }
        }
        if any_invalidated {
            if let Some(view) = self.active_pr_view.as_mut() {
                self.pr_page_detail_refresh_key = Some(view.key.clone());
                view.error = None;
            }
            return;
        }
        self.refresh_prs_and_issues();
        self.reload_active_pr_detail_fresh();
    }

    /// Scrolls the diff to the first open review comment, or lists them when none sits on a line.
    pub fn show_pr_comments(&mut self, tx: &mut Tx) {
        let first = self
            .active_pr_view
            .as_ref()
            .and_then(|v| {
                v.diff_state.annotations().iter().find(|a| !PrReviews::is_unsent(&a.id))
            })
            .map(|a| (a.file, a.at));
        let Some((file, at)) = first else {
            self.set_pr_view_tab(PrViewTab::Conversation);
            return;
        };
        self.set_pr_view_tab(PrViewTab::Files);
        if let Some(view) = self.active_pr_view.as_mut() {
            view.diff_state.set_collapsed(file, false);
            view.diff_state.scroll_to_line(file, at, tx);
        }
    }

    pub fn poll_pr_page(&mut self, t: f64, tx: &mut Tx) -> bool {
        let mut dirty = self.poll_refresh_spins(t, tx);
        if let Some((env_opt, key)) = self.pr_hover_prefetch_pending.as_ref() {
            let invalid = self.active_tab != WorkspaceTab::PullRequests
                || self.pr_issues_subtab != 0
                || !self.env_is_live(env_opt.as_deref())
                || self.is_pr_env_rate_limited(env_opt.as_deref(), Instant::now())
                || self.pr_view(key).is_some_and(|v| {
                    self.same_view_env(v.environment_id.as_deref(), env_opt.as_deref())
                });
            if invalid {
                self.pr_hover_prefetch_pending = None;
                self.pr_hover_prefetch_at = None;
            } else if let Some(fire_at) = self.pr_hover_prefetch_at {
                if t >= fire_at {
                    if let Some((env_opt, key)) = self.pr_hover_prefetch_pending.take() {
                        self.pr_hover_prefetch_at = None;
                        if let Some(entry) = self.find_env_pr_in(env_opt.as_deref(), &key) {
                            self.prefetch_pull_request_entry_in_env(env_opt, &entry);
                        }
                    }
                } else {
                    tx.wake_after(Duration::from_secs_f64((fire_at - t).max(0.005)));
                }
            } else {
                self.pr_hover_prefetch_at = Some(t + 0.05);
                tx.wake_after(Duration::from_millis(50));
            }
        }
        if let Some(wait) = self.pr_page_load_wait.take() {
            self.pr_page_load_at = Some(t + wait);
        }
        if let Some(at) = self.pr_page_load_at {
            if t < at {
                tx.wake_after(Duration::from_secs_f64(at - t));
            } else {
                self.pr_page_load_at = None;
                if self.active_tab == WorkspaceTab::PullRequests {
                    self.activate_active_pr_view(false);
                    if self
                        .active_pr_view
                        .as_ref()
                        .is_some_and(|v| v.tab == PrViewTab::Files)
                    {
                        self.ensure_active_pr_diff_loaded();
                    }
                }
                dirty = true;
            }
        }
        dirty
    }

    pub fn pr_view(&self, key: &str) -> Option<&OpenPullRequestView> {
        match self.active_pr_view.as_ref() {
            Some(view) if view.key == key => Some(view),
            _ => self.cached_pr_views.get(key),
        }
    }

    pub(super) fn pr_view_mut(&mut self, key: &str) -> Option<&mut OpenPullRequestView> {
        match self.active_pr_view.as_mut() {
            Some(view) if view.key == key => Some(view),
            _ => self.cached_pr_views.get_mut(key),
        }
    }

    /// Opens the reply to a review thread, with what was typed there before.
    pub fn open_pr_reply(&mut self, thread_id: &str) {
        let Some(key) = self.active_pr_view.as_ref().map(|v| v.key.clone()) else {
            return;
        };
        let target = (key, thread_id.to_owned());
        if self.pr_reply_target.as_ref() != Some(&target) {
            self.close_pr_reply();
            self.pr_reply = self.pr_reply_drafts.remove(&target).unwrap_or_default();
            self.pr_reply_target = Some(target);
        }
        self.pending_focus_key = Some("pr-reply-input".to_owned());
    }

    /// The review thread whose reply is open.
    pub fn pr_reply_thread(&self) -> Option<&str> {
        self.pr_reply_target.as_ref().map(|(_, thread)| thread.as_str())
    }

    pub fn has_pr_reply_draft(&self, pr_key: &str, thread_id: &str) -> bool {
        self.pr_reply_drafts.contains_key(&(pr_key.to_owned(), thread_id.to_owned()))
    }

    /// Closes the reply, or the comment on a line of the diff, and keeps what was typed for the
    /// next time it opens.
    pub fn close_pr_reply(&mut self) {
        self.close_line_comment();
        let mut reply = std::mem::take(&mut self.pr_reply);
        if let Some(target) = self.pr_reply_target.take()
            && !reply.text.trim().is_empty()
        {
            reply.focused = false;
            self.pr_reply_drafts.insert(target, reply);
        }
    }

    pub fn discard_pr_reply(&mut self) {
        self.pr_reply_target = None;
        self.pr_reply = TextEdit::default();
    }

    pub fn send_pr_reply(&mut self) {
        let body = self.pr_reply.text.trim().to_owned();
        let Some((pr_key, thread_id)) = self.pr_reply_target.clone() else {
            return;
        };
        let env_id = self
            .active_pr_view
            .as_ref()
            .filter(|v| v.key == pr_key)
            .and_then(|v| v.environment_id.clone());
        if body.is_empty() || !self.env_can(env_id.as_deref(), "orchestration:operate") {
            return;
        }
        let live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.key == pr_key) else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        if !live {
            let key = view.key.clone();
            if let Some(thread) = view
                .activity
                .as_mut()
                .and_then(|a| a.review_threads.iter_mut().find(|t| t.id == thread_id))
            {
                thread.comments.push(crate::protocol::PullRequestComment {
                    body,
                    author: Some(crate::protocol::PullRequestActor {
                        login: "you".to_owned(),
                        name: None,
                    }),
                    ..Default::default()
                });
            }
            self.finish_pr_action(&key, &format!("reply:{thread_id}"));
            return;
        }
        view.action_busy = Some(format!("reply:{thread_id}"));
        let reply = pr_cmd!(
            view,
            ReplyToPullRequestThread,
            review_thread_id: thread_id,
            body,
        );
        self.send_to_pr_env(env_id.as_deref(), reply);
    }

    pub fn resolve_pr_thread(&mut self, thread_id: &str, resolved: bool) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_can(env_id.as_deref(), "orchestration:operate") {
            return;
        }
        let live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.active_pr_view.as_mut() else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        let action = format!(
            "{}:{thread_id}",
            if resolved { "resolve" } else { "reopen" }
        );
        if !live {
            let key = view.key.clone();
            self.finish_pr_action(&key, &action);
            return;
        }
        view.action_busy = Some(action);
        let resolve = pr_cmd!(
            view,
            ResolvePullRequestThread,
            review_thread_id: thread_id.to_owned(),
            resolved,
        );
        self.send_to_pr_env(env_id.as_deref(), resolve);
    }

    pub fn toggle_active_pr_file_viewed(&mut self, file_idx: usize) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if self.env_is_live(env_id.as_deref()) && !self.env_can(env_id.as_deref(), "source-control:write") {
            return;
        }
        let changed = self
            .active_pr_view
            .as_mut()
            .and_then(|v| {
                let (path, viewed) = v.toggle_file_viewed(file_idx)?;
                v.pending_viewed_overrides.insert(path.clone(), viewed);
                Some((path, viewed))
            });
        let Some((path, viewed)) = changed else {
            return;
        };
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self.active_pr_view.as_ref().filter(|v| v.can_load()) else {
            return;
        };
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(
            view,
            SetPullRequestFilesViewed,
            head_generation,
            files: vec![(path, viewed)],
        );
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    pub fn send_pr_comment(&mut self) {
        let body = self.pr_comment.text.trim().to_owned();
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if body.is_empty() || !self.env_can(env_id.as_deref(), "source-control:write") {
            return;
        }
        let live = self.env_is_live(env_id.as_deref());
        let has_bridge = self.is_focused_env(env_id.as_deref()) && self.bridge.is_some();
        let Some(view) = self.active_pr_view.as_mut() else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        if !live {
            if has_bridge {
                self.set_error_banner(NOT_CONNECTED);
                return;
            }
            let key = view.key.clone();
            if let Some(act) = view.activity.as_mut() {
                act.comments.push(crate::protocol::PullRequestComment {
                    body,
                    author: Some(crate::protocol::PullRequestActor {
                        login: "you".to_owned(),
                        name: None,
                    }),
                    ..Default::default()
                });
            }
            self.finish_pr_action(&key, "comment:pr");
            return;
        }
        view.action_busy = Some("comment:pr".to_owned());
        let cmd = pr_cmd!(view, CommentOnPullRequest, body);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    pub fn ensure_active_pr_files_viewed_loaded(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self
            .active_pr_view
            .as_mut()
            .filter(|v| v.can_load() && !v.files_viewed_requested)
        else {
            return;
        };
        view.files_viewed_requested = true;
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, LoadPullRequestFilesViewed, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    pub fn ensure_active_pr_review_guide_loaded(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self
            .active_pr_view
            .as_mut()
            .filter(|v| v.can_load() && !v.review_guide_requested)
        else {
            return;
        };
        view.review_guide_requested = true;
        view.review_guide_loading = true;
        view.review_guide_error = None;
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, LoadPullRequestReviewGuide, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    pub fn generate_active_pr_review_guide(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) || !self.env_can(env_id.as_deref(), "orchestration:operate") {
            return;
        }
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.can_load()) else {
            return;
        };
        if view.review_guide_loading {
            return;
        }
        view.review_guide_requested = true;
        view.review_guide_loading = true;
        view.review_guide_error = None;
        view.review_guide_next_poll = None;
        view.review_guide_poll_attempts = 0;
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, GeneratePullRequestReviewGuide, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    /// Bounded periodic poll for a running PR review guide (`pullRequests.reviewGuide`).
    pub(super) fn poll_active_pr_review_guide(&mut self, tx: &mut rune::Tx) -> bool {
        const MAX_POLL_ATTEMPTS: u8 = 60;
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return false;
        }
        let now = Instant::now();
        let Some(view) = self.active_pr_view.as_mut() else {
            return false;
        };
        let is_running = view.review_guide.as_ref().is_some_and(|rg| {
            matches!(
                rg.run,
                Some(crate::protocol::PullRequestReviewGuideRun::Running { .. })
            )
        });
        if !is_running || !view.can_load() {
            view.review_guide_next_poll = None;
            return false;
        }
        if view.review_guide_loading {
            return false;
        }
        if view.review_guide_poll_attempts >= MAX_POLL_ATTEMPTS {
            view.review_guide_next_poll = None;
            return false;
        }
        let Some(due) = view.review_guide_next_poll else {
            return false;
        };
        if now < due {
            tx.wake_after(due.saturating_duration_since(now));
            return false;
        }
        view.review_guide_poll_attempts = view.review_guide_poll_attempts.saturating_add(1);
        view.review_guide_next_poll = None;
        view.review_guide_loading = true;
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, LoadPullRequestReviewGuide, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
        true
    }

    pub fn ensure_active_pr_artifacts_loaded(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self
            .active_pr_view
            .as_mut()
            .filter(|v| v.can_load() && !v.artifacts_requested)
        else {
            return;
        };
        view.artifacts_requested = true;
        view.artifacts_loading = true;
        view.artifacts_error = None;
        let head_sha = view.detail.as_ref().and_then(|d| d.head_sha.clone());
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, LoadPullRequestArtifacts, page: 1, head_sha, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    pub fn load_more_active_pr_artifacts(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.can_load()) else {
            return;
        };
        if view.artifacts_loading {
            return;
        }
        let next_page = view.artifacts_page.saturating_add(1).max(1);
        view.artifacts_requested = true;
        view.artifacts_loading = true;
        view.artifacts_error = None;
        let head_sha = view.detail.as_ref().and_then(|d| d.head_sha.clone());
        let head_generation = view.head_generation;
        let cmd = pr_cmd!(view, LoadPullRequestArtifacts, page: next_page, head_sha, head_generation);
        self.send_to_pr_env(env_id.as_deref(), cmd);
    }

    /// Shows what a finished action changed straight away; the reload that follows confirms it.
    pub(super) fn finish_pr_action(&mut self, key: &str, action: &str) {
        let (verb, thread_id) = action.split_once(':').unwrap_or((action, ""));
        match verb {
            "merge" => {
                let mut merged_repo = String::new();
                let mut merged_numbers: Vec<u64> = Vec::new();
                if let Some(view) = self.pr_view_mut(key) {
                    merged_repo = view.repository.clone();
                    merged_numbers.push(view.number);
                    if let Some(layers) = view.stack_merge_layers() {
                        for layer in layers {
                            if !merged_numbers.contains(&layer.number) {
                                merged_numbers.push(layer.number);
                            }
                        }
                    }
                    if let Some(stack) = view.stack.as_mut() {
                        for layer in &mut stack.layers {
                            if merged_numbers.contains(&layer.number) {
                                layer.state = "merged".to_owned();
                            }
                        }
                    }
                    view.fallback_state = Some("merged".to_owned());
                    if let Some(detail) = view.detail.as_mut() {
                        detail.state = "merged".to_owned();
                    }
                }
                for entry in &mut self.pull_requests {
                    if entry.key() == key
                        || (!merged_repo.is_empty()
                            && entry.repository.eq_ignore_ascii_case(&merged_repo)
                            && merged_numbers.contains(&entry.number))
                    {
                        entry.state = "merged".to_owned();
                        entry.is_draft = false;
                        entry.auto_merge_enabled = Some(false);
                        entry.auto_merge_method = None;
                        entry.merge_queue = None;
                    }
                }
                if !merged_repo.is_empty() && !merged_numbers.is_empty() {
                    for view in self.cached_pr_views.values_mut() {
                        if view.repository.eq_ignore_ascii_case(&merged_repo)
                            && merged_numbers.contains(&view.number)
                        {
                            view.fallback_state = Some("merged".to_owned());
                            view.invalidated = true;
                            if let Some(detail) = view.detail.as_mut() {
                                detail.state = "merged".to_owned();
                                detail.is_draft = false;
                                detail.auto_merge_enabled = Some(false);
                                detail.auto_merge_method = None;
                                detail.merge_queue = None;
                            }
                        }
                    }
                    for thr in self.threads.iter_mut().chain(&mut self.archived_threads) {
                        for link in &mut thr.pull_requests {
                            if link.repository.eq_ignore_ascii_case(&merged_repo)
                                && merged_numbers.contains(&link.number)
                            {
                                let snap = link.snapshot.get_or_insert_with(Default::default);
                                snap.state = Some("merged".to_owned());
                                snap.is_draft = Some(false);
                            }
                        }
                    }
                }
                for server in self.other_servers.list_mut() {
                    for entry in &mut server.live.pull_requests {
                        if entry.key() == key
                            || (!merged_repo.is_empty()
                                && entry.repository.eq_ignore_ascii_case(&merged_repo)
                                && merged_numbers.contains(&entry.number))
                        {
                            entry.state = "merged".to_owned();
                            entry.is_draft = false;
                            entry.auto_merge_enabled = Some(false);
                            entry.auto_merge_method = None;
                            entry.merge_queue = None;
                        }
                    }
                    if !merged_repo.is_empty() && !merged_numbers.is_empty() {
                        for view in server.live.cached_pr_views.values_mut() {
                            if view.repository.eq_ignore_ascii_case(&merged_repo)
                                && merged_numbers.contains(&view.number)
                            {
                                view.fallback_state = Some("merged".to_owned());
                                view.invalidated = true;
                                if let Some(detail) = view.detail.as_mut() {
                                    detail.state = "merged".to_owned();
                                    detail.is_draft = false;
                                    detail.auto_merge_enabled = Some(false);
                                    detail.auto_merge_method = None;
                                    detail.merge_queue = None;
                                }
                            }
                        }
                        for thr in server
                            .threads
                            .iter_mut()
                            .chain(&mut server.live.archived_threads)
                        {
                            for link in &mut thr.pull_requests {
                                if link.repository.eq_ignore_ascii_case(&merged_repo)
                                    && merged_numbers.contains(&link.number)
                                {
                                    let snap = link.snapshot.get_or_insert_with(Default::default);
                                    snap.state = Some("merged".to_owned());
                                    snap.is_draft = Some(false);
                                }
                            }
                        }
                    }
                }
                if !merged_repo.is_empty() {
                    for num in &merged_numbers {
                        self.note_master_pr_terminal(None, &merged_repo, *num, "merged", true);
                    }
                }
                let next: Option<(Option<String>, ResolvedThreadPr)> = self
                    .pr_after_merge
                    .take()
                    .filter(|(merged, _)| merged == key && self.pr_page_key.as_deref() == Some(key))
                    .and_then(|(_, next)| {
                        self.find_env_pr_by_key(&next)
                            .filter(|(_, p)| !p.state.eq_ignore_ascii_case("merged"))
                            .map(|(eid, p)| ((!eid.is_empty()).then_some(eid), make_resolved_pr_link(&p)))
                    })
                    .or_else(|| {
                        (self.pr_page_key.as_deref() == Some(key)).then(|| {
                            crate::ui::prs_issues_view::open_env_pr_sections(self)
                                .into_iter()
                                .flat_map(|(_, prs)| prs)
                                .find(|p| !p.pr.state.eq_ignore_ascii_case("merged"))
                                .map(|item| (
                                    (!item.env_id.is_empty()).then(|| item.env_id.to_owned()),
                                    make_resolved_pr_link(item.pr),
                                ))
                        })?
                    });
                if let Some((env_id, pr)) = next
                    && self.active_tab == WorkspaceTab::PullRequests
                {
                    self.select_page_pr_in_env(env_id, pr, 0.0);
                }
            }
            "enable-auto-merge" => {
                let method = self
                    .pr_view(key)
                    .and_then(OpenPullRequestView::effective_merge_method);
                self.mutate_pr_records(key, None, |pr| {
                    *pr.auto_merge_enabled = Some(true);
                    if pr.auto_merge_method.is_none() {
                        *pr.auto_merge_method = method.clone();
                    }
                });
                if self.pr_confirm_merge.as_ref().is_some_and(|c| c.key == key) {
                    self.pr_confirm_merge = None;
                }
            }
            "disable-auto-merge" => {
                self.mutate_pr_records(key, None, |pr| {
                    *pr.auto_merge_enabled = Some(false);
                    *pr.auto_merge_method = None;
                    *pr.merge_queue = None;
                });
            }
            "approve" => {
                if let Some(entry) = self.pull_requests.iter_mut().find(|p| p.key() == key) {
                    entry.viewer_review_requested = false;
                }
                for server in self.other_servers.list_mut() {
                    if let Some(entry) = server.live.pull_requests.iter_mut().find(|p| p.key() == key) {
                        entry.viewer_review_requested = false;
                    }
                }
            }
            "reply" => {
                let sent = (key.to_owned(), thread_id.to_owned());
                self.pr_reply_drafts.remove(&sent);
                if self.pr_reply_target.as_ref() == Some(&sent) {
                    self.discard_pr_reply();
                }
            }
            "comment" => {
                if self.active_pr_view.as_ref().is_some_and(|v| v.key == key) {
                    self.pr_comment = TextEdit::default();
                }
            }
            "resolve" | "reopen" => {
                if let Some(thread) = self
                    .pr_view_mut(key)
                    .and_then(|view| view.activity.as_mut())
                    .and_then(|a| a.review_threads.iter_mut().find(|t| t.id == thread_id))
                {
                    thread.is_resolved = verb == "resolve";
                }
                self.place_pr_comments(key);
            }
            "close" | "reopen-pr" => {
                let state = if verb == "close" { "closed" } else { "open" };
                let repo_num = self
                    .pr_view(key)
                    .map(|v| (v.repository.clone(), v.number));
                if let Some(view) = self.pr_view_mut(key) {
                    view.fallback_state = Some(state.to_owned());
                }
                self.mutate_pr_records(key, None, |pr| *pr.state = state.to_owned());
                if let Some((repo, num)) = repo_num
                    && !repo.is_empty()
                    && num > 0
                {
                    let update_threads = |threads: &mut [ThreadShell], archived: &mut [ThreadShell]| {
                        for thr in threads.iter_mut().chain(archived.iter_mut()) {
                            for link in &mut thr.pull_requests {
                                if link.number == num
                                    && link.repository.eq_ignore_ascii_case(&repo)
                                {
                                    let snap = link.snapshot.get_or_insert_with(Default::default);
                                    if !snap
                                        .state
                                        .as_deref()
                                        .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                                    {
                                        snap.state = Some(state.to_owned());
                                    }
                                }
                            }
                        }
                    };
                    update_threads(&mut self.threads, &mut self.archived_threads);
                    for server in self.other_servers.list_mut() {
                        update_threads(&mut server.threads, &mut server.live.archived_threads);
                    }
                    if verb == "close" {
                        self.note_master_pr_terminal(None, &repo, num, "closed", false);
                    } else {
                        self.master_feed
                            .pr_absent_from_open
                            .remove(&(repo.to_ascii_lowercase(), num));
                        self.master_feed.bump();
                    }
                }
            }
            _ => {}
        }
    }

    /// Updates matching PR fields in lockstep across both the cached/active `OpenPullRequestView`
    /// detail and `self.pull_requests` list entries.
    fn mutate_pr_records(
        &mut self,
        key: &str,
        repo_match: Option<(&str, u64)>,
        mut f: impl FnMut(&mut PrMutableFields<'_>),
    ) {
        if let Some(d) = self.pr_view_mut(key).and_then(|v| v.detail.as_mut()) {
            f(&mut PrMutableFields {
                state: &mut d.state,
                is_draft: &mut d.is_draft,
                mergeability: &mut d.mergeability,
                rebase_required: &mut d.rebase_required,
                auto_merge_enabled: &mut d.auto_merge_enabled,
                auto_merge_method: &mut d.auto_merge_method,
                merge_queue: &mut d.merge_queue,
                updated_at: &mut d.updated_at,
            });
        }
        for e in &mut self.pull_requests {
            let matched = e.key() == key
                || repo_match.is_some_and(|(repo, num)| {
                    e.number == num && !repo.is_empty() && e.repository.eq_ignore_ascii_case(repo)
                });
            if matched {
                let mut mq = e.merge_queue.as_deref().cloned();
                f(&mut PrMutableFields {
                    state: &mut e.state,
                    is_draft: &mut e.is_draft,
                    mergeability: &mut e.mergeability,
                    rebase_required: &mut e.rebase_required,
                    auto_merge_enabled: &mut e.auto_merge_enabled,
                    auto_merge_method: &mut e.auto_merge_method,
                    merge_queue: &mut mq,
                    updated_at: &mut e.updated_at,
                });
                e.merge_queue = mq.map(Box::new);
            }
        }
        for server in self.other_servers.list_mut() {
            for e in &mut server.live.pull_requests {
                let matched = e.key() == key
                    || repo_match.is_some_and(|(repo, num)| {
                        e.number == num && !repo.is_empty() && e.repository.eq_ignore_ascii_case(repo)
                    });
                if matched {
                    let mut mq = e.merge_queue.as_deref().cloned();
                    f(&mut PrMutableFields {
                        state: &mut e.state,
                        is_draft: &mut e.is_draft,
                        mergeability: &mut e.mergeability,
                        rebase_required: &mut e.rebase_required,
                        auto_merge_enabled: &mut e.auto_merge_enabled,
                        auto_merge_method: &mut e.auto_merge_method,
                        merge_queue: &mut mq,
                        updated_at: &mut e.updated_at,
                    });
                    e.merge_queue = mq.map(Box::new);
                }
            }
        }
    }

    /// Applies an action's returned `PullRequestSummary` immediately onto the cached view and
    /// list entry (e.g., when a merge action enqueues the PR into a GitHub merge queue or arms
    /// auto-merge rather than landing it synchronously).
    pub(super) fn apply_pr_action_summary(&mut self, key: &str, sum: &PullRequestEntry) {
        if !sum.state.is_empty()
            && let Some(view) = self.pr_view_mut(key)
        {
            view.fallback_state = Some(sum.state.clone());
        }
        self.mutate_pr_records(key, Some((&sum.repository, sum.number)), |pr| {
            pr.apply_summary(sum);
        });
        super::events::sync_pr_entry_to_threads(&mut self.threads, &mut self.archived_threads, sum);
        for server in self.other_servers.list_mut() {
            super::events::sync_pr_entry_to_threads(
                &mut server.threads,
                &mut server.live.archived_threads,
                sum,
            );
        }
        if (sum.merge_queue.is_some() || sum.auto_merge_enabled == Some(true))
            && self.pr_confirm_merge.as_ref().is_some_and(|c| c.key == key)
        {
            self.pr_confirm_merge = None;
        }
        self.reconcile_pr_merge_ui();
        self.observe_master_single_pr(None, sum);
    }

    /// Stores a background PR view in `cached_pr_views`, keeping full parsed diff/activity
    /// buffers only for the 6 most recently cached PRs and bounding total entries to 48.
    pub(super) fn cache_pr_view(&mut self, view: OpenPullRequestView) {
        const MAX_CACHED_PR_VIEWS: usize = 48;
        const MAX_HEAVY_CACHED_PR_VIEWS: usize = 6;

        let key = view.key.clone();
        // Remove any case-variant duplicate so stale entries under different repo casing can't linger.
        if !self.cached_pr_views.contains_key(&key)
            && let Some(dup_key) = self
                .cached_pr_views
                .keys()
                .find(|k| k.eq_ignore_ascii_case(&key))
                .cloned()
        {
            self.cached_pr_views.remove(&dup_key);
        }
        self.cached_pr_view_order.retain(|k| !k.eq_ignore_ascii_case(&key));
        self.cached_pr_view_order.push_back(key.clone());
        self.cached_pr_views.insert(key, view);

        while self.cached_pr_views.len() > MAX_CACHED_PR_VIEWS {
            let Some(oldest) = self.cached_pr_view_order.pop_front() else {
                break;
            };
            self.cached_pr_views.remove(&oldest);
        }
        let len = self.cached_pr_view_order.len();
        if len > MAX_HEAVY_CACHED_PR_VIEWS {
            for key in self.cached_pr_view_order.iter().take(len - MAX_HEAVY_CACHED_PR_VIEWS) {
                if let Some(v) = self.cached_pr_views.get_mut(key) {
                    v.evict_heavy_data();
                }
            }
        }
    }

    pub(super) fn take_cached_pr_view(&mut self, key: &str) -> Option<OpenPullRequestView> {
        let actual_key = if self.cached_pr_views.contains_key(key) {
            Some(key.to_owned())
        } else {
            self.cached_pr_views
                .keys()
                .find(|k| k.eq_ignore_ascii_case(key))
                .cloned()
        }?;
        self.cached_pr_view_order
            .retain(|k| !k.eq_ignore_ascii_case(&actual_key));
        self.cached_pr_views.remove(&actual_key)
    }

    /// Forgets the pull requests of a server that was left, with the replies written to them.
    pub(super) fn forget_pull_request_views(&mut self) {
        self.active_pr_view = None;
        self.cached_pr_views.clear();
        self.cached_pr_view_order.clear();
        self.pr_page_key = None;
        self.pr_page_detail_open = false;
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.pr_after_merge = None;
        self.discard_pr_reply();
        self.pr_reply_drafts.clear();
        self.forget_pr_reviews();
    }

    /// Reads `key` from its host again, if it is still open here.
    pub(super) fn recheck_open_pr(&mut self, key: &str) {
        let Some(view) = self.pr_view(key).filter(|view| view.can_load()) else {
            return;
        };
        let env_id = view.environment_id.clone();
        let load = pr_cmd!(view, LoadPullRequestDetail, include_activity: true, fresh: true);
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    /// Reads everything that decides whether `entry` can be merged from its host again, without
    /// bringing it into view.
    pub(super) fn recheck_pull_request_entry(&mut self, entry: &PullRequestEntry) {
        self.load_pull_request_entry_in_env(None, entry, true);
    }

    pub(super) fn load_pull_request_entry_in_env(
        &mut self,
        env_id: Option<String>,
        entry: &PullRequestEntry,
        fresh: bool,
    ) {
        if entry.project_id.is_empty() || entry.repository.is_empty() {
            return;
        }
        let target_env = self.normalize_env_id(env_id.as_deref());
        let key = entry.key();
        let host = (!entry.host.is_empty()).then(|| entry.host.clone());
        let same_cached = self
            .pr_view(&key)
            .is_some_and(|v| self.same_view_env(v.environment_id.as_deref(), target_env.as_deref()));
        if !same_cached {
            let mut view = OpenPullRequestView::new(
                entry.project_id.clone(),
                host.clone(),
                entry.repository.clone(),
                entry.number,
                entry.url.clone(),
            );
            view.environment_id = target_env.clone();
            view.fallback_title = Some(entry.title.clone());
            view.fallback_state = Some(entry.state.clone());
            view.action_busy = self.pr_reviews.busy_action(&view.key);
            self.cache_pr_view(view);
        }
        if !self.env_is_live(target_env.as_deref()) {
            return;
        }
        if let Some(view) = self.pr_view_for_env_mut(target_env.as_deref(), &key) {
            view.loading = true;
            view.error = None;
            view.prefetched_only = !fresh;
            // The stack is read again once the details are there (skipped for hover prefetches).
            view.stack_requested = false;
            view.stack_loaded = false;
            view.stack_error = None;
        }
        self.send_to_pr_env(
            target_env.as_deref(),
            ClientCommand::LoadPullRequestDetail {
                project_id: entry.project_id.clone(),
                host,
                repository: entry.repository.clone(),
                number: entry.number,
                include_activity: false,
                fresh,
            },
        );
    }

    pub fn ensure_active_pr_activity_loaded(&mut self) {
        let loaded = |v: &OpenPullRequestView| v.activity.is_some() || v.activity_requested;
        if !self.active_pr_view.as_ref().is_none_or(loaded) {
            self.request_active_pr_activity(false);
        }
    }

    pub fn retry_active_pr_activity(&mut self) {
        self.request_active_pr_activity(true);
    }

    fn request_active_pr_activity(&mut self, fresh: bool) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.can_load()) else {
            return;
        };
        view.activity_requested = true;
        view.activity_error = None;
        let load = pr_cmd!(view, LoadPullRequestActivity, fresh);
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    pub fn ensure_active_pr_diff_loaded(&mut self) {
        if self.active_pr_view.as_ref().is_some_and(|v| v.diff.is_none()) {
            self.request_active_pr_diff(false);
        }
        self.ensure_active_pr_files_viewed_loaded();
    }

    fn request_active_pr_diff(&mut self, fresh: bool) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) {
            return;
        }
        let Some(view) = self.active_pr_view.as_mut().filter(|v| v.can_load()) else {
            return;
        };
        if view.diff_requested {
            return;
        }
        view.diff_requested = true;
        view.diff_error = None;
        let load = pr_cmd!(view, LoadPullRequestDiff, fresh);
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    /// Opens the in-app GitHub Pull Request detail view as a tab in the Right Panel.
    pub fn open_thread_pr(&mut self, thread_id: Option<String>, pr: ResolvedThreadPr) {
        self.open_thread_pr_in_env(thread_id, None, pr);
    }

    pub fn open_thread_pr_in_env(
        &mut self,
        thread_id: Option<String>,
        env_id: Option<String>,
        pr: ResolvedThreadPr,
    ) {
        self.note_user_activity();
        self.dismiss_pr_hover_card();
        if self.is_master_page_active() {
            let target_env = env_id
                .as_deref()
                .map(super::master_feed::norm_env_id)
                .unwrap_or_else(|| super::master_feed::norm_env_id(&self.environment.environment_id));
            self.push_master_sheet_pr(target_env, thread_id, pr);
            return;
        }
        if thread_id.is_none() && self.active_tab == WorkspaceTab::PullRequests {
            self.pr_issues_subtab = 0;
            self.pr_page_detail_open = true;
            self.select_page_pr_in_env(env_id, pr, 0.0);
            return;
        }
        if let Some(tid) = thread_id.clone() {
            self.select_thread(tid);
        }
        let key = pr.key();
        self.ensure_pr_view_loaded_in_env(thread_id, env_id, pr.clone());
        self.pending_scroll_into_view
            .push(format!("pr-switch/{key}"));
        self.right_panel_open_surface(RightPanelSurface {
            id: format!("pr:{key}"),
            kind: RightPanelSurfaceKind::PullRequest(Box::new(pr)),
        });
    }

    /// Origins that serve T3 Code thread routes (`/{env}/{thread}` or `/threads/{env}/{thread}`).
    fn thread_link_app_origins(&self) -> Vec<String> {
        let mut origins = Vec::new();
        if let ConnectionState::Connected { base_url, .. } = &self.connection
            && !base_url.trim().is_empty()
        {
            origins.push(base_url.clone());
        }
        if let Some(local) = self.local_server_url.as_ref().filter(|u| !u.trim().is_empty()) {
            origins.push(local.clone());
        }
        origins
    }

    fn is_same_env_link(&self, env_id: Option<&str>) -> bool {
        env_id.is_none_or(|env| {
            self.environment.environment_id.is_empty() || env == self.environment.environment_id
        })
    }

    fn resolve_local_thread_link(
        &self,
        env_id: Option<&str>,
        thread_id: &str,
    ) -> Option<&ThreadShell> {
        if !self.is_same_env_link(env_id) {
            return None;
        }
        self.threads
            .iter()
            .chain(self.archived_threads.iter())
            .find(|t| t.id == thread_id && t.deleted_at.is_none())
    }

    /// Resolves a live display label for a bare `<t3-thread://...>` autolink when the target
    /// thread shell is known locally.
    pub fn resolve_thread_link_label(&self, link: &crate::protocol::ParsedThreadLink) -> Option<String> {
        link.candidates().iter().find_map(|tid| {
            let thr = self.resolve_local_thread_link(link.environment_id.as_deref(), tid)?;
            (!thr.title.trim().is_empty()).then(|| thr.title.clone())
        })
    }

    /// Opens a thread ID known to belong to the currently connected environment, mirroring
    /// Electron's `MarkdownThreadLink` / `ThreadContextChip`:
    /// - Side chats open as a tab in the right panel beside their parent (or main view on `⌘`-click).
    /// - Subagents open in the right-panel `SideThreadPane` (or main view on `⌘`-click).
    /// - Archived threads switch to the Archived filter and open in the main view.
    /// - Regular (or not-yet-hydrated) threads switch to Chat and open in the main view.
    pub(crate) fn open_resolved_thread_in_current_env(&mut self, tid: String, alt_open: bool) {
        if let Some(thr) = self
            .threads
            .iter()
            .find(|t| t.id == tid && t.deleted_at.is_none())
            .cloned()
        {
            if thr.is_side_chat() {
                if alt_open {
                    self.select_thread(tid);
                    self.request_focus_composer();
                } else {
                    self.open_side_chat_from_sidebar(&tid);
                }
                return;
            }
            if thr.is_subagent() {
                let title = if thr.title.trim().is_empty() {
                    "Subagent".to_owned()
                } else {
                    thr.title.clone()
                };
                let driver = thr
                    .model_selection
                    .provider
                    .clone()
                    .filter(|p| !p.trim().is_empty());
                self.open_subagent_thread(tid, title, driver, alt_open);
                return;
            }
            if self.thread_filter == ThreadFilter::Archived {
                self.thread_filter = ThreadFilter::Active;
            }
            self.select_thread(tid);
            self.request_focus_composer();
            return;
        }
        if self.archived_threads.iter().any(|t| t.id == tid) {
            self.thread_filter = ThreadFilter::Archived;
            self.select_thread(tid);
            self.request_focus_composer();
            return;
        }
        // Not in the local shell list yet (e.g. just launched on the server or omitted idle thread):
        // navigate directly and let `SelectThread` hydrate the projection + shell from the server.
        self.select_thread(tid);
        self.request_focus_composer();
    }

    /// Navigates to a parsed T3 Code thread link (`t3-thread://v1/...`, `t3-thread://v2/...`, or
    /// hosted `/threads/{env}/{thread}`), matching Electron's `MarkdownThreadLink` behavior.
    /// Opens a clickable `t3-context://v1/thread/...` pill from a sent user message, stacking it
    /// as a Slide-Over Sheet when in HQ or navigating directly when in normal chat. Also recovers
    /// legacy sanitized `thread_<clean_id>` references (where colons became `-`) cleanly.
    pub fn open_user_thread_ref(
        &mut self,
        environment_id: Option<String>,
        thread_id: String,
        label: &str,
        alt_open: bool,
    ) {
        let sanitize = |raw: &str| -> String {
            raw.chars()
                .map(|ch| {
                    if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                        ch
                    } else {
                        '-'
                    }
                })
                .collect()
        };
        let mut resolved_env = environment_id;
        let mut resolved_tid = thread_id;
        let check_env = resolved_env
            .clone()
            .unwrap_or_else(|| crate::app::master_feed::norm_env_id(&self.environment.environment_id));
        if self.thread_in_env(&check_env, &resolved_tid).is_none() {
            let clean_target = sanitize(&resolved_tid);
            if let Some(found) = self
                .threads_in_env(&check_env)
                .iter()
                .find(|t| sanitize(&t.id) == clean_target)
                .or_else(|| {
                    let trimmed = label.trim();
                    (!trimmed.is_empty()).then(|| {
                        self.threads_in_env(&check_env)
                            .iter()
                            .find(|t| crate::protocol::single_line_title(&t.title) == trimmed)
                    })?
                })
            {
                resolved_tid = found.id.clone();
                if resolved_env.is_none() {
                    resolved_env = Some(check_env);
                }
            }
        }
        self.open_thread_link(
            crate::protocol::ParsedThreadLink {
                environment_id: resolved_env,
                thread_id: resolved_tid,
                hosted: false,
            },
            alt_open,
        );
    }

    pub fn open_thread_link(&mut self, link: crate::protocol::ParsedThreadLink, alt_open: bool) {
        let candidates = link.candidates();
        if self.is_same_env_link(link.environment_id.as_deref()) {
            let resolved = candidates
                .iter()
                .find(|cid| self.resolve_local_thread_link(None, cid).is_some())
                .cloned()
                .unwrap_or_else(|| candidates[0].clone());
            // When clicking a thread link inside Master Control Center (or inside an open
            // Slide-Over Sheet), stack it right on top as the next slide-over layer instead of
            // tearing away from Master (`⌥`-click still jumps to full Chat tab).
            if self.is_master_page_active() && !alt_open && self.thread_by_id(&resolved).is_some() {
                let env = crate::app::master_feed::norm_env_id(&self.environment.environment_id);
                self.push_master_sheet_thread(env, resolved);
                return;
            }
            self.open_resolved_thread_in_current_env(resolved, alt_open);
            return;
        }
        let target_env = link.environment_id.as_deref().unwrap_or_default();
        let target_tid = candidates[0].clone();
        if self.is_master_page_active()
            && !alt_open
            && !target_env.is_empty()
            && self.thread_in_env(target_env, &target_tid).is_some()
        {
            self.push_master_sheet_thread(target_env.to_owned(), target_tid);
            return;
        }
        if !target_env.is_empty() && self.focus_environment(target_env, Some(target_tid.clone())) {
            return;
        }
        if self.open_thread_on_server(target_env, target_tid) {
            return;
        }
        let known_other_env = !target_env.is_empty()
            && (self.other_servers.get(target_env).is_some()
                || self
                    .persisted
                    .environment_catalog
                    .iter()
                    .any(|e| e.environment_id == target_env));
        // Fallback: if this link did not name a different known environment (e.g. fixture/v1
        // workspace) and the thread ID exists locally, open it.
        if !known_other_env
            && let Some(local_tid) = candidates
                .iter()
                .find(|cid| self.resolve_local_thread_link(None, cid).is_some())
        {
            self.open_resolved_thread_in_current_env(local_tid.clone(), alt_open);
            return;
        }
        self.set_notice_banner(format!(
            "Thread is on another environment ({target_env}) — connect to that environment to open it."
        ));
    }

    /// Handles clicking any Markdown link in a thread or PR description: T3 citations jump to
    /// their quoted passage, T3 thread links open the target thread (matching Electron),
    /// GitHub/GitLab PR URLs expand inside the Right Panel, workspace file paths open in the
    /// Files viewer, and all other links open in the OS browser.
    #[allow(dead_code)]
    pub fn handle_markdown_link(&mut self, url: &str) {
        self.handle_markdown_link_with_mods(url, false);
    }

    fn handle_markdown_link_with_mods(&mut self, url: &str, alt_open: bool) {
        self.dismiss_pr_link_hover_card();
        let trimmed = url.trim();
        if let Some(citation) = crate::protocol::parse_assistant_citation_href(trimmed) {
            self.jump_to_citation(&citation);
            return;
        }
        if let Some(thread_link) =
            crate::protocol::parse_thread_link_href(trimmed, &self.thread_link_app_origins())
        {
            self.open_thread_link(thread_link, alt_open);
            return;
        }
        if let Some((host, repository, number)) = parse_pr_url(trimmed) {
            let existing = self
                .active_thread()
                .and_then(|t| {
                    t.active_pull_requests().into_iter().find(|pr| {
                        pr.number == number
                            && (pr.repository.eq_ignore_ascii_case(&repository)
                                || pr.repository.is_empty())
                    })
                })
                .or_else(|| {
                    self.threads.iter().find_map(|t| {
                        t.active_pull_requests().into_iter().find(|pr| {
                            pr.number == number && pr.repository.eq_ignore_ascii_case(&repository)
                        })
                    })
                });
            let resolved = if let Some(mut pr) = existing {
                if pr.repository.is_empty() {
                    pr.repository = repository;
                }
                if pr.url.is_empty() {
                    pr.url = trimmed.to_owned();
                }
                if pr.host.is_none() {
                    pr.host = Some(host);
                }
                pr
            } else if let Some(entry) = self
                .pull_requests
                .iter()
                .find(|p| p.number == number && p.repository.eq_ignore_ascii_case(&repository))
            {
                let mut pr = make_resolved_pr_link(entry);
                pr.host = Some(host);
                pr.url = trimmed.to_owned();
                pr
            } else {
                let project_id = self.resolve_project_id_for_pr_repo(&repository, number);
                ResolvedThreadPr {
                    project_id,
                    host: Some(host),
                    repository,
                    number,
                    url: trimmed.to_owned(),
                    state: None,
                    is_draft: false,
                    title: None,
                    head_branch: None,
                    base_branch: None,
                    checks_state: None,
                    review_decision: None,
                    mergeability: None,
                    rebase_required: None,
                    additions: None,
                    deletions: None,
                }
            };
            let from_thread = self
                .selected_thread
                .clone()
                .filter(|_| self.active_tab != WorkspaceTab::PullRequests);
            self.open_thread_pr(from_thread, resolved);
            return;
        }
        if let Some(file_link) = parse_markdown_file_link(trimmed) {
            self.open_markdown_file_link(file_link);
            return;
        }
        if !self.open_link_on_server(trimmed) {
            open_external_url(trimmed);
        }
    }

    pub fn handle_markdown_link_tx(&mut self, url: &str, tx: &mut rune::Tx) {
        let mods = tx.mods();
        let before = self.selected_thread.clone();
        self.handle_markdown_link_with_mods(url, mods.cmd || mods.ctrl);
        let from_popout = super::master_thread::in_popout_window(tx);
        if !from_popout {
            self.apply_pending_layout_effects(tx);
        }
        if from_popout
            && self.selected_thread != before
            && self.selected_thread.is_some()
        {
            tx.focus_window("main");
            self.window_focused = true;
        }
    }

    /// Resolves a project ID for an arbitrary PR URL (matching `handle_markdown_link`).
    fn resolve_project_id_for_pr_repo(&self, repository: &str, number: u64) -> String {
        if let Some(entry) = self
            .pull_requests
            .iter()
            .find(|p| p.number == number && p.repository.eq_ignore_ascii_case(repository))
            && !entry.project_id.is_empty()
        {
            return entry.project_id.clone();
        }
        let repo_short = repository.rsplit('/').next().unwrap_or(repository);
        self.projects
            .iter()
            .find(|p| {
                p.title.eq_ignore_ascii_case(repository)
                    || p.title.eq_ignore_ascii_case(repo_short)
            })
            .map(|p| p.id.clone())
            .or_else(|| self.active_thread().map(|t| t.project_id.clone()))
            .or_else(|| self.projects.first().map(|p| p.id.clone()))
            .unwrap_or_default()
    }

    /// Prefetches a lightweight `pullRequests.preview` for an inline Markdown PR link if not yet
    /// cached, known locally, rate-limited, or in-flight.
    fn request_pr_link_preview(&mut self, host: &str, repository: &str, number: u64) {
        let key = format!("{repository}#{number}");
        if self.pr_link_previews.contains_key(&key)
            || self.pr_link_preview_in_flight.contains(&key)
            || self.pr_link_preview_failed.contains(&key)
            || self.resolve_pr_link_preview(repository, number).is_some()
        {
            return;
        }
        if !self.connection.is_live() || self.is_pr_env_rate_limited(None, Instant::now()) {
            return;
        }
        let project_id = self.resolve_project_id_for_pr_repo(repository, number);
        if project_id.is_empty() {
            return;
        }
        if self.send_live(ClientCommand::LoadPullRequestPreview {
            project_id,
            host: (!host.is_empty()).then(|| host.to_owned()),
            repository: repository.to_owned(),
            number,
        }) {
            self.pr_link_preview_in_flight.insert(key);
        }
    }

    /// Resolves the best available preview metadata for a hovered inline PR link (from
    /// `pr_link_previews` cache, open `pr_views`, loaded `pull_requests` list, or thread PR links).
    pub fn resolve_pr_link_preview(
        &self,
        repository: &str,
        number: u64,
    ) -> Option<PullRequestPreview> {
        let key = format!("{repository}#{number}");
        if let Some(preview) = self.pr_link_previews.get(&key) {
            return Some(preview.clone());
        }
        if let Some(view) = self
            .active_pr_view
            .as_ref()
            .filter(|v| v.key.eq_ignore_ascii_case(&key))
            .or_else(|| self.cached_pr_views.get(&key))
            && let Some(detail) = view.detail.as_ref()
        {
            return Some(pr_preview_from_detail(detail));
        }
        if let Some(entry) = self
            .pull_requests
            .iter()
            .find(|p| p.number == number && p.repository.eq_ignore_ascii_case(repository))
        {
            return Some(pr_preview_from_entry(entry));
        }
        for thr in &self.threads {
            if let Some(pr) = thr.active_pull_requests().into_iter().find(|pr| {
                pr.number == number && pr.repository.eq_ignore_ascii_case(repository)
            }) && let Some(title) = pr.title.filter(|t| !t.trim().is_empty())
            {
                return Some(PullRequestPreview {
                    project_id: pr.project_id,
                    repository: pr.repository,
                    number: pr.number,
                    title,
                    url: pr.url,
                    author: None,
                    state: pr.state.unwrap_or_else(|| "open".to_owned()),
                    is_draft: pr.is_draft,
                    created_at: String::new(),
                    updated_at: None,
                });
            }
        }
        None
    }

    /// Handles pointer hover enter/switch/leave on any Markdown link, opening Electron-style
    /// `PullRequestLinkPreview` cards for GitHub/GitLab PR links.
    pub fn handle_markdown_link_hover(
        &mut self,
        url: Option<&str>,
        rect: Option<[f32; 4]>,
        tx: &mut rune::Tx,
    ) {
        if let (Some(raw), Some(r)) = (url, rect) {
            let trimmed = raw.trim();
            if let Some(thread_link) =
                crate::protocol::parse_thread_link_href(trimmed, &self.thread_link_app_origins())
                && self.is_same_env_link(thread_link.environment_id.as_deref())
            {
                let candidates = thread_link.candidates();
                let target_tid = candidates
                    .iter()
                    .find(|cid| self.resolve_local_thread_link(None, cid).is_some())
                    .unwrap_or(&candidates[0]);
                self.prefetch_thread_intent(target_tid);
            }
            if let Some((host, repository, number)) = parse_pr_url(trimmed) {
                let key = format!("{repository}#{number}");
                self.request_pr_link_preview(&host, &repository, number);
                let next = PrLinkHoverState {
                    url: trimmed.to_owned(),
                    key,
                    host,
                    repository,
                    number,
                    rect: r,
                };
                if self.pr_link_hover.enter_trigger(next) {
                    tx.wake_after(Duration::from_millis(230));
                }
                return;
            }
        }
        if self.pr_link_hover.leave_trigger() {
            tx.wake_after(Duration::from_millis(170));
        }
    }

    pub fn on_pr_link_hover_card_hover(&mut self, hovered: bool) {
        self.pr_link_hover.set_card_over(hovered);
    }

    pub fn dismiss_pr_link_hover_card(&mut self) {
        self.pr_link_hover.dismiss();
    }

    pub fn poll_pr_link_hover_card(&mut self, t: f64, tx: &mut rune::Tx) -> bool {
        self.pr_link_hover.poll(t, 0.22, 0.16, Some(tx))
    }

    /// Resolves a parsed Markdown file link (absolute host path, `~/...`, or workspace-relative path)
    /// and opens it in the Right Panel's native Files viewer, highlighting and scrolling to any target line(s).
    pub fn open_markdown_file_link(&mut self, link: ParsedFileLink) {
        let active_cwd = self.active_workspace_cwd();
        let line_range = link
            .start_line
            .map(|start| (start, link.end_line.unwrap_or(start).max(start)));

        let strip_under_root = |abs: &str, root: &str| -> Option<String> {
            let trimmed_root = root.trim_end_matches('/');
            if trimmed_root.is_empty() {
                return None;
            }
            let rest = abs.strip_prefix(trimmed_root)?.strip_prefix('/')?;
            (!rest.is_empty()).then(|| rest.to_owned())
        };

        let (cwd, relative_path, in_active_workspace) = if link.path.starts_with('/') {
            if let Some(ref cur_cwd) = active_cwd
                && let Some(rel) = strip_under_root(&link.path, cur_cwd)
            {
                (cur_cwd.clone(), rel, true)
            } else {
                // Outside the active workspace: `projects.readFile` natively reads absolute host paths
                // when given any valid `cwd` (active workspace, matching project root, or parent dir).
                let fallback_cwd = active_cwd
                    .or_else(|| {
                        self.projects
                            .iter()
                            .find(|p| strip_under_root(&link.path, &p.workspace_root).is_some())
                            .map(|p| p.workspace_root.clone())
                    })
                    .or_else(|| {
                        link.path
                            .rsplit_once('/')
                            .map(|(dir, _)| if dir.is_empty() { "/".to_owned() } else { dir.to_owned() })
                    })
                    .unwrap_or_else(|| "/".to_owned());
                (fallback_cwd, link.path, false)
            }
        } else if link.path.starts_with("~/") {
            if let Some(ref cur_cwd) = active_cwd
                && let Some(rel) = strip_under_root(&link.path, cur_cwd)
            {
                (cur_cwd.clone(), rel, true)
            } else {
                let fallback_cwd = active_cwd
                    .or_else(|| self.projects.first().map(|p| p.workspace_root.clone()))
                    .unwrap_or_else(|| "/".to_owned());
                (fallback_cwd, link.path, false)
            }
        } else {
            let Some(cwd) = active_cwd
                .or_else(|| self.projects.first().map(|p| p.workspace_root.clone()))
            else {
                self.set_notice_banner(format!("No active workspace to open `{}`.", link.path));
                return;
            };
            (cwd, link.path, true)
        };

        self.open_workspace_file_at(cwd, relative_path, line_range, in_active_workspace);
    }

    pub fn open_pull_request_entry(&mut self, entry: &PullRequestEntry) {
        self.open_thread_pr(None, make_resolved_pr_link(entry));
    }

    pub fn set_pr_view_tab(&mut self, tab: PrViewTab) {
        self.note_user_activity();
        self.close_pr_reply();
        if let Some(view) = self.active_pr_view.as_mut() {
            view.tab = tab;
        }
        match tab {
            PrViewTab::Files => self.ensure_active_pr_diff_loaded(),
            PrViewTab::Commits | PrViewTab::Conversation => self.ensure_active_pr_activity_loaded(),
            PrViewTab::Checks => self.ensure_active_pr_artifacts_loaded(),
        }
    }

    /// Merges the open pull request with `method`, once it is merged.
    pub fn set_active_pr_merge_method(&mut self, method: &str) {
        self.pr_merge_menu = None;
        if let Some(view) = self.active_pr_view.as_mut() {
            view.merge_method = method.to_owned();
        }
    }

    /// Lists the ways to merge the open pull request, or stops listing them.
    pub fn toggle_pr_merge_menu(&mut self) {
        self.clear_active_tooltip();
        self.pr_merge_menu = match self.pr_merge_menu {
            Some(_) => None,
            None => self.active_pr_key(),
        };
    }

    pub fn close_pr_merge_menu(&mut self) {
        self.pr_merge_menu = None;
    }

    pub fn has_pr_merge_menu_state(&self) -> bool {
        self.pr_merge_menu.is_some()
    }

    /// Whether the merge-method menu is open for the currently visible pull request.
    pub fn is_pr_merge_menu_open(&self) -> bool {
        self.is_active_pr_on_screen()
            && self.pr_confirm_merge.is_none()
            && self.active_pr_view.as_ref().is_some_and(|view| {
                view.action_busy.is_none()
                    && self.pr_merge_menu.as_ref() == Some(&view.key)
                    && crate::ui::pr_detail_view::can_show_pr_merge_menu(self, view)
            })
    }

    fn pr_merge_snapshot(
        &self,
        view: &OpenPullRequestView,
        gate: &PrGate,
        action: &'static str,
    ) -> Option<PrConfirmMerge> {
        let method = gate.merge_method.clone().or_else(|| view.effective_merge_method())?;
        let use_stack = if action == "enable-auto-merge" {
            view.supports_stack_auto_merge()
        } else {
            view.supports_stack_actions()
        };
        let stack_heads = if use_stack {
            match view.stack_merge_payload(self.env_is_live(view.environment_id.as_deref())) {
                Ok(Some((_, heads))) => Some(
                    heads
                        .into_iter()
                        .map(|h| (h.number, h.head_sha))
                        .collect::<Vec<_>>(),
                ),
                Ok(None) => None,
                Err(_) => return None,
            }
        } else {
            None
        };
        Some(PrConfirmMerge {
            key: view.key.clone(),
            action,
            method,
            head_sha: view.detail.as_ref().and_then(|d| d.head_sha.clone()),
            stack_heads,
        })
    }

    /// Whether `view` has an active confirmation matching the exact merge/auto-merge operation
    /// currently rendered by its button.
    pub fn is_confirming_pr_merge(&self, view: &OpenPullRequestView, gate: &PrGate) -> bool {
        if !gate.merge_button_enabled() {
            return false;
        }
        let Some(confirm) = self.pr_confirm_merge.as_ref() else {
            return false;
        };
        if confirm.key != view.key || view.is_auto_merge_armed() {
            return false;
        }
        let action = if gate.prefer_auto_merge {
            "enable-auto-merge"
        } else {
            "merge"
        };
        self.pr_merge_snapshot(view, gate, action).as_ref() == Some(confirm)
    }

    /// Drops stale merge confirmations or merge-method menus whenever PR eligibility, head SHA,
    /// stack heads, or merge method changed under them.
    pub(super) fn reconcile_pr_merge_ui(&mut self) {
        let valid_confirm = self.pr_confirm_merge.as_ref().is_some_and(|confirm| {
            self.pr_view(&confirm.key)
                .zip(self.pr_gate(&confirm.key))
                .is_some_and(|(view, gate)| self.is_confirming_pr_merge(view, &gate))
        });
        if !valid_confirm {
            self.pr_confirm_merge = None;
        }
        if self.pr_merge_menu.is_some() && !self.is_pr_merge_menu_open() {
            self.pr_merge_menu = None;
        }
    }

    /// What the viewer may do to the pull request `key`.
    pub(super) fn pr_gate(&self, key: &str) -> Option<PrGate> {
        self.pr_view(key).map(|view| PrGate::of(self, view))
    }

    fn active_pr_key(&self) -> Option<String> {
        self.active_pr_view.as_ref().map(|view| view.key.clone())
    }

    pub fn approve_active_pr(&mut self) {
        let Some(key) = self.active_pr_key() else {
            return;
        };
        // What was written so far would be left behind.
        if self.pr_reviews.is_started(&key) {
            self.open_pr_review(Some(ReviewVerdict::Approve));
        } else {
            self.approve_pr(&key);
        }
    }

    pub(super) fn approve_pr(&mut self, key: &str) {
        if !self.pr_gate(key).is_some_and(|gate| gate.can_approve && !gate.approved) {
            return;
        }
        let env_id = self.pr_view(key).and_then(|v| v.environment_id.clone());
        let live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.pr_view_mut(key) else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        if live {
            view.action_busy = Some("approve".to_owned());
            let expected_head_sha = view.detail.as_ref().and_then(|d| d.head_sha.clone());
            let cmd = pr_cmd!(
                view,
                SubmitPullRequestReview,
                verdict: ReviewVerdict::Approve,
                body: String::new(),
                comments: Vec::new(),
                expected_head_sha,
            );
            self.send_to_pr_env(env_id.as_deref(), cmd);
        } else {
            let number = view.number;
            self.show_review_decision(key, "approved");
            self.set_notice_banner(format!("Approved PR #{number} (Demo)"));
        }
    }

    /// Shows what a review decided, where no server says it.
    pub(super) fn show_review_decision(&mut self, key: &str, decision: &str) {
        if let Some(detail) = self.pr_view_mut(key).and_then(|view| view.detail.as_mut()) {
            detail.review_decision = Some(decision.to_owned());
        }
        for entry in self.pull_requests.iter_mut().filter(|p| p.key() == key) {
            entry.review_decision = Some(decision.to_owned());
        }
        for server in self.other_servers.list_mut() {
            for entry in server.live.pull_requests.iter_mut().filter(|p| p.key() == key) {
                entry.review_decision = Some(decision.to_owned());
            }
        }
    }

    /// The open pull request after `key` in the list, or the one before when it's the last.
    fn open_pr_beside(&self, key: &str) -> Option<String> {
        let keys: Vec<String> = open_pr_sections(self)
            .into_iter()
            .flat_map(|(_, prs)| prs)
            .map(PullRequestEntry::key)
            .collect();
        let at = keys.iter().position(|k| k == key)?;
        keys.get(at + 1).or_else(|| keys.get(at.checked_sub(1)?)).cloned()
    }

    /// Asks once before merging.
    pub fn confirm_or_merge_active_pr(&mut self) {
        self.confirm_or_run_active_pr_merge("merge");
    }

    /// Asks once before enabling auto-merge from the Pull Requests page or drawer.
    pub fn confirm_or_enable_auto_merge_active_pr(&mut self) {
        self.confirm_or_run_active_pr_merge("enable-auto-merge");
    }

    fn confirm_or_run_active_pr_merge(&mut self, action: &'static str) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        if view.is_auto_merge_armed() {
            self.pr_confirm_merge = None;
            return;
        }
        let key = view.key.clone();
        let Some(gate) = self.pr_gate(&key) else {
            return;
        };
        let allowed = if action == "enable-auto-merge" {
            gate.can_enable_auto_merge && !gate.is_draft && !gate.conflicting
        } else {
            gate.merge_ready()
        };
        if !allowed {
            self.pr_confirm_merge = None;
            return;
        }
        let Some(snapshot) = self
            .active_pr_view
            .as_ref()
            .and_then(|v| self.pr_merge_snapshot(v, &gate, action))
        else {
            self.pr_confirm_merge = None;
            self.run_pr_merge(&key, action);
            return;
        };
        if self.pr_confirm_merge.as_ref() == Some(&snapshot) {
            self.pr_confirm_merge = None;
            self.run_pr_merge(&key, action);
        } else {
            self.pr_merge_menu = None;
            self.pr_confirm_merge = Some(snapshot);
        }
    }

    /// Merges the open pull request the way its buttons say, if the viewer and its repository allow
    /// that.
    pub(super) fn run_pr_merge(&mut self, key: &str, action: &'static str) {
        let Some((view, gate)) = self.pr_view(key).zip(self.pr_gate(key)) else {
            return;
        };
        if view.action_busy.is_some() || view.is_auto_merge_armed() {
            return;
        }
        let allowed = if action == "enable-auto-merge" {
            gate.can_enable_auto_merge && !gate.is_draft && !gate.conflicting
        } else {
            gate.merge_ready()
        };
        if !allowed {
            return;
        }
        let Some(merge_method) = gate.merge_method.or_else(|| view.effective_merge_method()) else {
            self.set_error_banner("No merge method is allowed for this pull request.");
            return;
        };
        let env_id = view.environment_id.clone();
        let is_live = self.env_is_live(env_id.as_deref());
        let use_stack = if action == "enable-auto-merge" {
            view.supports_stack_auto_merge()
        } else {
            view.supports_stack_actions()
        };
        let (stack_number, expected_stack_heads) = if use_stack {
            match view.stack_merge_payload(is_live) {
                Ok(Some((sn, heads))) => (Some(sn), Some(heads)),
                Ok(None) => (None, None),
                Err(reason) => {
                    // If stack lookup failed or hasn't started yet, kick off a fresh read.
                    let retry_stack = is_live && !view.stack_requested && view.can_load();
                    if retry_stack
                        && let Some(v) = self.pr_view_mut(key)
                    {
                        v.stack_requested = true;
                        v.stack_error = None;
                        let cmd = pr_cmd!(v, LoadPullRequestStack);
                        self.send_to_pr_env(env_id.as_deref(), cmd);
                    }
                    self.set_notice_banner(reason);
                    return;
                }
            }
        } else {
            (None, None)
        };
        let expected_head_sha = view.detail.as_ref().and_then(|d| d.head_sha.clone());
        let number = view.number;
        let key = view.key.clone();
        let stack_count = expected_stack_heads.as_ref().map_or(0, Vec::len);
        if action == "merge" {
            self.pr_after_merge = self.open_pr_beside(&key).map(|next| (key.clone(), next));
        }
        let Some(view) = self.pr_view_mut(&key) else {
            return;
        };
        view.merge_method = merge_method.clone();

        if is_live {
            view.action_busy = Some(action.to_owned());
            let cmd = pr_cmd!(
                view,
                RunPullRequestAction,
                action: action.to_owned(),
                merge_method: Some(merge_method),
                expected_head_sha,
                stack_number,
                expected_stack_heads,
            );
            self.send_to_pr_env(env_id.as_deref(), cmd);
        } else {
            self.finish_pr_action(&key, action);
            let notice = if action == "enable-auto-merge" {
                format!("Enabled auto-merge on PR #{number} ({merge_method}) (Demo)")
            } else if stack_number.is_some() && stack_count > 1 {
                format!(
                    "Merged stack through PR #{number} ({stack_count} PRs, {merge_method}) (Demo)"
                )
            } else {
                format!("Merged PR #{number} ({merge_method}) (Demo)")
            };
            self.set_notice_banner(notice);
        }
    }

    pub fn disable_active_pr_auto_merge(&mut self) {
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        if !self.env_can(env_id.as_deref(), "orchestration:operate") {
            return;
        }
        let is_live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        let was_in_queue = view
            .detail
            .as_ref()
            .is_some_and(|d| d.merge_queue.is_some())
            || self
                .pull_requests_for_env(env_id.as_deref())
                .iter()
                .any(|p| p.key() == view.key && p.merge_queue.is_some());
        let stack_number = if !was_in_queue && view.supports_stack_auto_merge() {
            view.stack.as_ref().map(|st| st.number)
        } else {
            None
        };
        let number = view.number;
        let key = view.key.clone();
        let Some(view) = self.active_pr_view.as_mut() else {
            return;
        };
        if is_live {
            view.action_busy = Some("disable-auto-merge".to_owned());
            let cmd = pr_cmd!(
                view,
                RunPullRequestAction,
                action: "disable-auto-merge".to_owned(),
                merge_method: None,
                expected_head_sha: None,
                stack_number,
                expected_stack_heads: None,
            );
            self.send_to_pr_env(env_id.as_deref(), cmd);
        } else {
            self.finish_pr_action(&key, "disable-auto-merge");
            self.set_notice_banner(if was_in_queue {
                format!("Removed PR #{number} from merge queue (Demo)")
            } else {
                format!("Disabled auto-merge on PR #{number} (Demo)")
            });
        }
    }

    /// Keeps a pull request whose merge was only asked for open, and says where it stands.
    pub(super) fn note_merge_requested(&mut self, key: &str, outcome: MergeOutcome) {
        self.pr_after_merge = None;
        self.mutate_pr_records(key, None, |pr| pr.apply_merge_outcome(outcome));
    }

    pub fn mark_active_pr_ready(&mut self) {
        if !self.active_pr_key().and_then(|k| self.pr_gate(&k)).is_some_and(|g| g.can_mark_ready) {
            return;
        }
        let env_id = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.environment_id.clone());
        let live = self.env_is_live(env_id.as_deref());
        let Some(view) = self.active_pr_view.as_mut() else {
            return;
        };
        if view.action_busy.is_some() {
            return;
        }
        if live {
            view.action_busy = Some("ready".to_owned());
            let cmd = pr_cmd!(
                view,
                RunPullRequestAction,
                action: "ready".to_owned(),
                merge_method: None,
                expected_head_sha: None,
                stack_number: None,
                expected_stack_heads: None,
            );
            self.send_to_pr_env(env_id.as_deref(), cmd);
        } else {
            let number = view.number;
            let repository = view.repository.clone();
            if let Some(detail) = view.detail.as_mut() {
                detail.is_draft = false;
            }
            if let Some(entry) = self
                .pull_requests
                .iter_mut()
                .find(|p| p.number == number && p.repository.eq_ignore_ascii_case(&repository))
            {
                entry.is_draft = false;
            }
            self.set_notice_banner(format!("Marked PR #{number} ready for review (Demo)"));
        }
    }

    pub fn switch_tab(&mut self, tab: WorkspaceTab) {
        self.note_user_activity();
        self.clear_active_tooltip();
        if tab == WorkspaceTab::Diff {
            self.open_right_panel_diff();
            return;
        }
        if tab == WorkspaceTab::Files {
            self.open_right_panel_files();
            return;
        }
        let prev_nav = self.current_nav_entry();
        if self.active_tab == WorkspaceTab::Chat && tab != WorkspaceTab::Chat {
            self.minimap_hovered_turn = None;
            self.minimap_rail_hovered = false;
            self.minimap_scrubbing = false;
            self.minimap_visible_turns.clear();
            self.visible_user_prompts.clear();
            self.timeline_away_from_bottom = false;
        }
        if self.active_tab != tab {
            self.pending_cold_trim = true;
        }
        self.active_tab = tab;
        self.pr_project_menu_open = false;
        self.pr_sort_menu_open = false;
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        self.close_pr_reply();
        if tab != WorkspaceTab::Chat {
            self.composer.focused = false;
            self.search.focused = false;
            self.thread_find_query.focused = false;
            self.terminal_focused = false;
            for edit in self.side_chat_composers.values_mut() {
                edit.focused = false;
            }
            self.dismiss_pr_hover_card();
            self.close_group_menu();
            self.sidebar_snooze_menu_thread = None;
            self.sidebar_thread_menu = None;
            self.sidebar_hovered_thread = None;
            self.clear_sidebar_drag();
        }
        if tab != WorkspaceTab::Master {
            self.master.input.focused = false;
            self.master_feed.to_menu_open = false;
            self.master_feed.close_pr_picker();
            if !self.on_hub_workspace() {
                self.master_feed.working_popover_open = false;
            }
            if matches!(
                self.pending_focus_key.as_deref(),
                Some(super::MASTER_INPUT_KEY | "master-sheet-reply-input")
            ) {
                self.pending_focus_key = None;
            }
            for layer in &mut self.master_feed.sheet_stack {
                layer.reply_input.focused = false;
            }
        }
        if tab != WorkspaceTab::PullRequests {
            self.pr_search_query.focused = false;
            self.pr_reply.focused = false;
            self.pr_hover_prefetch_pending = None;
            self.pr_hover_prefetch_at = None;
        }
        if let Some(next_nav) = self.current_nav_entry() {
            self.record_nav_transition(prev_nav, next_nav);
        }
        match tab {
            WorkspaceTab::Master => {
                // Single active Master surface invariant: entering full Master closes the
                // companion chatbox.
                self.master.open = false;
                self.master.mention_open = false;
                self.master.switch_menu_open = false;
                self.ensure_master_subscribed();
                self.ensure_hub_scheduled_tasks_subscribed();
                self.refresh_open_pull_requests_if_stale();
                self.prefetch_recent_master_previews();
                self.sync_top_master_sheet_native_thread();
                self.master.pending_scroll_bottom = true;
                self.sync_dock_badge();
            }
            WorkspaceTab::Chat => {
                if let Some(tid) = self.selected_thread.clone() {
                    self.mark_thread_opened(&tid);
                }
                self.request_focus_composer();
            }
            WorkspaceTab::Diff | WorkspaceTab::Files => {}
            WorkspaceTab::PullRequests => {
                self.restore_prs_scroll();
                self.refresh_prs_and_issues_if_stale();
                self.sync_pr_page();
            }
            WorkspaceTab::Automations => self.refresh_automations(),
            WorkspaceTab::Usage => self.refresh_usage_summary(),
            WorkspaceTab::Panel => {}
        }
        self.sync_right_panel_pane();
    }

    /// Scrolls the list that comes back on screen to where it was left.
    fn restore_prs_scroll(&mut self) {
        let subtab = self.pr_issues_subtab;
        let saved_y = self
            .prs_scroll_positions
            .borrow()
            .get(&subtab)
            .copied()
            .unwrap_or(0.0);
        let restore = (saved_y > 0.5).then_some((subtab, saved_y));
        *self.prs_scroll_restore_guard.borrow_mut() = restore.map(|(subtab, _)| subtab);
        self.pending_restore_prs_scroll = restore;
    }

    pub fn set_pr_issues_subtab(&mut self, subtab: usize) {
        self.note_user_activity();
        if self.pr_issues_subtab == subtab {
            return;
        }
        self.pr_issues_subtab = subtab;
        self.pr_project_menu_open = false;
        self.pr_sort_menu_open = false;
        self.pr_confirm_merge = None;
        self.pr_merge_menu = None;
        if subtab != 0 {
            self.pr_hover_prefetch_pending = None;
            self.pr_hover_prefetch_at = None;
        }
        self.sync_pr_page();
        if self.active_tab == WorkspaceTab::PullRequests {
            if subtab == 1 {
                self.refresh_issues_if_stale();
            } else {
                self.refresh_prs_and_issues_if_stale();
            }
        }
        let saved_y = self
            .prs_scroll_positions
            .borrow()
            .get(&subtab)
            .copied()
            .unwrap_or(0.0);
        *self.prs_scroll_restore_guard.borrow_mut() = Some(subtab);
        self.pending_restore_prs_scroll = Some((subtab, saved_y));
    }

    pub fn refresh_prs_and_issues_if_stale(&mut self) {
        const PR_VIEW_STALE_SECS: u64 = 60;
        if self.pr_issues_subtab == 1 {
            self.refresh_issues_if_stale();
            return;
        }
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        let now = Instant::now();
        let focused_needs_open = focused_included
            && self.connection.is_live()
            && self.bridge.is_some()
            && !self.is_pr_env_rate_limited(None, now)
            && (!self.prs_loaded_once
                || self
                    .pr_last_refreshed_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(PR_VIEW_STALE_SECS)));
        let focused_needs_done_only = !focused_needs_open
            && focused_included
            && self.connection.is_live()
            && self.bridge.is_some()
            && !self.is_pr_env_rate_limited(None, now)
            && self.pr_done_last_refreshed_at.is_none();
        if focused_needs_open {
            self.refresh_focused_pull_requests_opts(true, true, false, true);
        } else if focused_needs_done_only {
            // Startup quiet fetch loaded open PRs < 60 s ago; only fetch merged/closed now.
            self.refresh_focused_pull_requests_opts(false, true, true, true);
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
                    && (!o.live.prs_loaded_once
                        || o.live
                            .pr_last_refreshed_at
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(PR_VIEW_STALE_SECS)))
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_ids {
            self.refresh_pooled_pull_requests_opts(&eid, true, false, true);
        }
        // Pre-warm issues once for any participating env that has not loaded them yet so the
        // first visit to the Issues subtab is instant (without re-fetching empty repos on later
        // PR refreshes).
        self.warm_unloaded_issues(now);
    }

    /// Loads issues once for any participating live environment that hasn't loaded them yet,
    /// respecting rate-limit backoff and cross-env repository deduplication.
    fn warm_unloaded_issues(&mut self, now: Instant) {
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        if focused_included
            && !self.issues_loaded_once
            && self.connection.is_live()
            && self.bridge.is_some()
            && !self.is_issue_env_rate_limited(None, now)
        {
            self.refresh_focused_issues();
        }
        let pooled_unloaded: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
                    && !o.live.issues_loaded_once
                    && !self.is_issue_env_rate_limited(Some(&o.id), now)
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_unloaded {
            self.refresh_pooled_issues(&eid);
        }
    }

    pub fn refresh_issues_if_stale(&mut self) {
        let now = Instant::now();
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        if focused_included
            && self.connection.is_live()
            && self.bridge.is_some()
            && !self.is_issue_env_rate_limited(None, now)
            && (!self.issues_loaded_once
                || self
                    .issue_last_refreshed_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(ISSUE_VIEW_STALE_SECS)))
        {
            self.refresh_focused_issues();
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
                    && !self.is_issue_env_rate_limited(Some(&o.id), now)
                    && (!o.live.issues_loaded_once
                        || o.live.issue_last_refreshed_at.is_none_or(|t| {
                            t.elapsed() >= Duration::from_secs(ISSUE_VIEW_STALE_SECS)
                        }))
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_ids {
            self.refresh_pooled_issues(&eid);
        }
    }

    pub fn refresh_prs_and_issues(&mut self) {
        // Explicit / manual refresh clears rate-limit backoff and forces done PRs so Retry works.
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        if focused_included {
            self.clear_pr_rate_limit(None);
            if self.pr_issues_subtab == 1 {
                self.clear_issue_rate_limit(None);
            }
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in &pooled_ids {
            self.clear_pr_rate_limit(Some(eid));
            if self.pr_issues_subtab == 1 {
                self.clear_issue_rate_limit(Some(eid));
            }
        }
        self.refresh_pull_requests_opts(true, true, false);
        if self.pr_issues_subtab == 1 {
            self.refresh_issues();
        } else {
            self.warm_unloaded_issues(Instant::now());
        }
    }

    pub(super) fn refresh_pull_requests_for_env(&mut self, env_id: Option<&str>, force_done: bool) {
        if self.is_focused_env(env_id) {
            self.refresh_focused_pull_requests_opts(true, true, force_done, true);
        } else if let Some(eid) = env_id {
            self.refresh_pooled_pull_requests_opts(eid, true, force_done, true);
        }
    }

    /// Refreshes `"open"` PR lists across focused and live pooled environments when absent or
    /// older than 60 s (used by Hub so PR pills never stay stale across merges/conflicts without
    /// fetching merged/closed history or issues).
    pub(super) fn refresh_open_pull_requests_if_stale(&mut self) {
        const HUB_OPEN_STALE_SECS: u64 = 60;
        let now = Instant::now();
        let focused_stale = self.connection.is_live()
            && self.bridge.is_some()
            && !self.is_pr_env_rate_limited(None, now)
            && (!self.prs_loaded_once
                || self
                    .pr_last_refreshed_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(HUB_OPEN_STALE_SECS)));
        if focused_stale {
            self.refresh_focused_pull_requests_opts(true, false, false, true);
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && (!o.live.prs_loaded_once
                        || o.live
                            .pr_last_refreshed_at
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(HUB_OPEN_STALE_SECS)))
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_ids {
            self.refresh_pooled_pull_requests_opts(&eid, false, false, true);
        }
    }

    pub(super) fn refresh_open_pull_requests_for_env(&mut self, env_id: Option<&str>) {
        self.refresh_open_pull_requests_for_env_opts(env_id, true);
    }

    pub(super) fn refresh_open_pull_requests_for_env_opts(
        &mut self,
        env_id: Option<&str>,
        respect_backoff: bool,
    ) {
        if self.is_focused_env(env_id) {
            self.refresh_focused_pull_requests_opts(true, false, false, respect_backoff);
        } else if let Some(eid) = env_id {
            self.refresh_pooled_pull_requests_opts(eid, false, false, respect_backoff);
        }
    }

    pub(super) fn refresh_pull_requests_opts(
        &mut self,
        include_done: bool,
        force_done: bool,
        respect_backoff: bool,
    ) {
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        if focused_included {
            self.refresh_focused_pull_requests_opts(true, include_done, force_done, respect_backoff);
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_ids {
            self.refresh_pooled_pull_requests_opts(&eid, include_done, force_done, respect_backoff);
        }
    }

    /// Dispatches a PR list refresh for the focused environment.
    /// Always uses `limit: 99` so the server's 3× cheaper delta-search cache stays active, skips
    /// merged/closed when fresh (`PR_DONE_STALE_SECS`), only queries `"open"` per selected project
    /// when a global batch also runs, and respects cross-env repo deduplication.
    pub(super) fn refresh_focused_pull_requests_opts(
        &mut self,
        include_open: bool,
        include_done: bool,
        force_done: bool,
        respect_backoff: bool,
    ) {
        if !self.connection.is_live() || self.bridge.is_none() {
            return;
        }
        let now = Instant::now();
        if respect_backoff && self.is_pr_env_rate_limited(None, now) {
            return;
        }
        let assigned = self.assigned_pr_projects_for_env(None);
        let focused_env_id = self.environment.environment_id.clone();
        let active_projs: Vec<String> = self
            .pr_filter_project_ids
            .iter()
            .filter_map(|key| {
                let (owner, pid) = self.env_for_project_filter_key(key)?;
                (owner == focused_env_id).then_some(pid)
            })
            .collect();
        if assigned.is_none() && active_projs.is_empty() {
            self.prs_loaded_once = true;
            self.pr_last_refreshed_at = Some(now);
            self.pr_refresh_expected_batches = 0;
            self.pr_refresh_received_batches = 0;
            self.pr_refresh_error = None;
            self.pr_follow.reads_lists(now);
            return;
        }
        let done_stale = self
            .pr_done_last_refreshed_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(PR_DONE_STALE_SECS));
        let fetch_done = force_done || (include_done && done_stale);
        let mut global_states: Vec<&'static str> = Vec::with_capacity(3);
        if include_open {
            global_states.push("open");
        }
        if fetch_done {
            global_states.push("merged");
            global_states.push("closed");
        }
        if global_states.is_empty() {
            return;
        }
        let single_matches_tracked = match assigned.as_deref() {
            Some([only]) => active_projs.len() == 1 && active_projs[0] == *only,
            _ => false,
        };
        let run_global = assigned.is_some() && !single_matches_tracked;
        let per_proj_states: Vec<&'static str> = if run_global {
            if include_open {
                vec!["open"]
            } else {
                Vec::new()
            }
        } else {
            global_states.clone()
        };
        let global_batches = if run_global { global_states.len() } else { 0 };
        self.pr_follow.reads_lists(now);
        self.prs_loaded_once = true;
        if include_open {
            self.pr_last_refreshed_at = Some(now);
        }
        if fetch_done {
            self.pr_done_last_refreshed_at = Some(now);
        }
        // Only run an epoch-settling batch when `open` is included; a done-only top-up merges
        // merged/closed PRs without pruning already-fresh open PRs.
        let pr_epoch = if include_open {
            self.pr_refresh_epoch = self.pr_refresh_epoch.saturating_add(1);
            self.pr_refresh_expected_batches =
                global_batches + active_projs.len() * per_proj_states.len();
            self.pr_refresh_received_batches = 0;
            self.pr_refresh_seen_keys.clear();
            self.pr_refresh_error = None;
            self.pr_refresh_includes_done = fetch_done;
            self.pr_refresh_incomplete = false;
            self.pr_refresh_errored_projects.clear();
            self.pr_refresh_covered_projects = {
                let mut covered = assigned.clone().unwrap_or_default();
                for pid in &active_projs {
                    if !covered.iter().any(|existing| existing == pid) {
                        covered.push(pid.clone());
                    }
                }
                covered
            };
            self.pr_refresh_epoch
        } else {
            0
        };
        if run_global && let Some(tracked_ids) = assigned {
            for &state in &global_states {
                self.send_live(ClientCommand::LoadPullRequests {
                    state: state.to_owned(),
                    project_id: None,
                    project_ids: tracked_ids.clone(),
                    limit: 99,
                    cursors: HashMap::new(),
                    page: 0,
                    merge: true,
                    refresh_epoch: pr_epoch,
                });
            }
        }
        for pid in active_projs {
            for &state in &per_proj_states {
                self.send_live(ClientCommand::LoadPullRequests {
                    state: state.to_owned(),
                    project_id: Some(pid.clone()),
                    project_ids: Vec::new(),
                    limit: 99,
                    cursors: HashMap::new(),
                    page: 0,
                    merge: true,
                    refresh_epoch: pr_epoch,
                });
            }
        }
    }

    fn refresh_focused_issues(&mut self) {
        if !self.connection.is_live() || self.bridge.is_none() {
            return;
        }
        let now = Instant::now();
        let focused_env_id = self.environment.environment_id.clone();
        let mut projects = self.pr_filter_project_ids.iter().filter_map(|key| {
            let (owner, pid) = self.env_for_project_filter_key(key)?;
            (owner == focused_env_id).then_some(pid)
        });
        let project_id = projects.next().filter(|_| projects.next().is_none());
        let exclude_project_ids = if project_id.is_some() {
            Some(Vec::new())
        } else {
            self.excluded_issue_projects_for_env(None)
        };
        let Some(exclude_project_ids) = exclude_project_ids else {
            self.issues_loaded_once = true;
            self.issue_last_refreshed_at = Some(now);
            self.issue_refresh_error = None;
            return;
        };
        self.issue_refresh_epoch = self.issue_refresh_epoch.saturating_add(1);
        self.issue_refresh_error = None;
        self.issues_loaded_once = true;
        self.issue_last_refreshed_at = Some(now);
        self.send_live(ClientCommand::LoadIssues {
            state: self.pr_filter_state.clone(),
            project_id,
            exclude_project_ids,
            limit: 99,
            merge: true,
            refresh_epoch: self.issue_refresh_epoch,
        });
    }

    /// Loads the issues that the filters ask for, in place of the ones shown.
    pub fn refresh_issues(&mut self) {
        let focused_included = self
            .pr_filter_env_id
            .as_deref()
            .is_none_or(|eid| self.is_focused_env(Some(eid)));
        if focused_included {
            self.refresh_focused_issues();
        }
        let pooled_ids: Vec<String> = self
            .other_servers
            .list()
            .iter()
            .filter(|o| {
                o.reach == super::Reach::Live
                    && o.bridge.is_some()
                    && self
                        .pr_filter_env_id
                        .as_deref()
                        .is_none_or(|eid| eid == o.id)
            })
            .map(|o| o.id.clone())
            .collect();
        for eid in pooled_ids {
            self.refresh_pooled_issues(&eid);
        }
    }

    /// Whether some of the focused environment's current PR refresh has yet to answer.
    pub(super) fn focused_pull_requests_loading(&self) -> bool {
        self.pr_refresh_received_batches < self.pr_refresh_expected_batches
    }

    /// Whether some of the current refresh of the pull requests has yet to answer.
    pub fn pull_requests_loading(&self) -> bool {
        self.focused_pull_requests_loading() || self.pooled_pull_requests_loading()
    }

    pub fn issues_loading(&self) -> bool {
        self.issue_refresh_settled < self.issue_refresh_epoch || self.pooled_issues_loading()
    }

    /// Counts one answered list of a refresh. Once all are in, drops what none of them listed,
    /// unless one failed: what it would have listed is not known.
    pub(super) fn settle_pr_batch(&mut self, refresh_epoch: u64) {
        if refresh_epoch == 0
            || refresh_epoch != self.pr_refresh_epoch
            || !self.focused_pull_requests_loading()
        {
            return;
        }
        self.pr_refresh_received_batches += 1;
        if self.focused_pull_requests_loading() {
            return;
        }
        self.pr_refresh_epoch_started = refresh_epoch;
        if let Some(error) = &self.pr_refresh_error {
            // With nothing to list, the list says it itself.
            if !self.pull_requests.is_empty()
                && self.active_tab == WorkspaceTab::PullRequests
                && self.pr_issues_subtab == 0
            {
                self.set_error_banner(error.clone());
            }
            return;
        }
        if self.pr_refresh_incomplete {
            return;
        }
        let seen = &self.pr_refresh_seen_keys;
        let includes_done = self.pr_refresh_includes_done;
        let errored_projects = &self.pr_refresh_errored_projects;
        self.pull_requests.retain(|pr| {
            (!includes_done && !pr.state.eq_ignore_ascii_case("open"))
                || (!pr.project_id.is_empty() && errored_projects.contains(&pr.project_id))
                || seen.contains(&(pr.repository.to_ascii_lowercase(), pr.number))
        });
    }

    /// Forgets the refreshes under way, whose answers a new connection will not bring.
    pub(super) fn reset_pr_refreshes(&mut self) {
        self.pr_refresh_expected_batches = 0;
        self.pr_refresh_received_batches = 0;
        self.pr_refresh_error = None;
        self.pr_refresh_incomplete = false;
        self.pr_refresh_covered_projects.clear();
        self.pr_refresh_errored_projects.clear();
        self.issue_refresh_settled = self.issue_refresh_epoch;
        self.issue_refresh_error = None;
    }

    pub fn set_pr_filter_state(&mut self, state: &str) {
        self.note_user_activity();
        self.pr_filter_state = state.to_owned();
        // State filter ("open"/"closed"/"all") applies exclusively to Issues, never Pull Requests.
        self.refresh_issues();
    }

    pub fn set_pr_filter_author(&mut self, filter: PrAuthorFilter) {
        self.pr_filter_author = filter;
        self.reconcile_pr_merge_ui();
    }

    pub fn set_pr_filter_status(&mut self, filter: PrStatusFilter) {
        self.pr_filter_status = filter;
        self.reconcile_pr_merge_ui();
    }

    pub fn set_pr_sort_order(&mut self, order: crate::storage::PrSortOrder) {
        self.pr_sort_menu_open = false;
        if self.pr_sort_order != order {
            self.pr_sort_order = order;
            self.persisted.pr_sort_order = order;
            self.save_persisted();
        }
    }

    pub fn active_pr_filter_count(&self) -> usize {
        let mut n = 0usize;
        if self.pr_filter_env_id.is_some() {
            n += 1;
        }
        if !self.pr_filter_project_ids.is_empty() {
            n += 1;
        }
        if self.pr_issues_subtab == 0 {
            if self.pr_filter_author != PrAuthorFilter::All {
                n += 1;
            }
            if self.pr_filter_status != PrStatusFilter::Any {
                n += 1;
            }
        }
        n
    }

    pub fn toggle_pr_project_menu(&mut self) {
        self.pr_project_menu_open = !self.pr_project_menu_open;
    }

    fn mark_issues_stale_for_filter_change(&mut self) {
        self.issue_last_refreshed_at = None;
        for o in self.other_servers.list_mut() {
            o.live.issue_last_refreshed_at = None;
        }
    }

    fn mark_prs_stale_for_filter_change(&mut self) {
        self.pr_last_refreshed_at = None;
        for o in self.other_servers.list_mut() {
            o.live.pr_last_refreshed_at = None;
        }
    }

    pub fn clear_pr_filter_projects(&mut self) {
        self.note_user_activity();
        let was_filtered = !self.pr_filter_project_ids.is_empty();
        self.pr_filter_project_ids.clear();
        self.pr_project_menu_open = false;
        if was_filtered {
            if self.pr_issues_subtab == 1 {
                // They can have been loaded for one project alone.
                self.refresh_issues();
                self.mark_prs_stale_for_filter_change();
            } else {
                self.mark_issues_stale_for_filter_change();
            }
        }
    }

    pub fn clear_all_pr_filters(&mut self) {
        self.note_user_activity();
        let env_was_filtered = self.pr_filter_env_id.take().is_some();
        let projects_were_filtered = !self.pr_filter_project_ids.is_empty();
        self.pr_filter_project_ids.clear();
        self.pr_filter_author = PrAuthorFilter::All;
        self.pr_filter_status = PrStatusFilter::Any;
        self.pr_project_menu_open = false;
        if env_was_filtered {
            self.refresh_prs_and_issues_if_stale();
        } else if projects_were_filtered {
            if self.pr_issues_subtab == 1 {
                self.refresh_issues();
                self.mark_prs_stale_for_filter_change();
            } else {
                self.mark_issues_stale_for_filter_change();
            }
        }
    }

    pub fn toggle_pr_filter_project(&mut self, project_id: String) {
        self.note_user_activity();
        let added = !self.pr_filter_project_ids.remove(&project_id);
        if added {
            self.pr_filter_project_ids.insert(project_id.clone());
        }
        if self.pr_issues_subtab == 1 {
            self.mark_prs_stale_for_filter_change();
            if added {
                if let Some((owner_env, raw_pid)) = self.env_for_project_filter_key(&project_id) {
                    self.send_to_pr_env(
                        Some(owner_env.as_str()),
                        ClientCommand::LoadIssues {
                            state: self.pr_filter_state.clone(),
                            project_id: Some(raw_pid),
                            exclude_project_ids: Vec::new(),
                            limit: 99,
                            merge: true,
                            refresh_epoch: 0,
                        },
                    );
                }
            } else if self.pr_filter_project_ids.is_empty() {
                self.refresh_issues();
            }
            return;
        }
        // Pull Requests subtab: never query `issues.list`, and fetch only `"open"` PRs for the
        // newly selected project (avoiding redundant merged/closed queries).
        self.mark_issues_stale_for_filter_change();
        if added
            && let Some((owner_env, raw_pid)) = self.env_for_project_filter_key(&project_id)
        {
            self.send_to_pr_env(
                Some(owner_env.as_str()),
                ClientCommand::LoadPullRequests {
                    state: "open".to_owned(),
                    project_id: Some(raw_pid),
                    project_ids: Vec::new(),
                    limit: 99,
                    cursors: HashMap::new(),
                    page: 0,
                    merge: true,
                    refresh_epoch: 0,
                },
            );
        }
    }

    /// Whether `project` is the scratch folder or an umbrella/home directory containing other
    /// workspace projects (e.g. `/Users/demo` containing `/Users/demo/r3`), rather than a
    /// standalone repository project.
    pub fn is_umbrella_or_scratch_project(&self, project: &ProjectShell) -> bool {
        if self.is_project_scratch(project) {
            return true;
        }
        let root = project.workspace_root.trim_end_matches(['/', '\\']);
        if root.is_empty() {
            return false;
        }
        self.projects.iter().any(|other| {
            other.id != project.id
                && other.workspace_root.starts_with(root)
                && matches!(
                    other.workspace_root.as_bytes().get(root.len()),
                    Some(b'/' | b'\\')
                )
        })
    }

    /// Whether `project_id` is acting as a catch-all bucket for pull requests across unrelated
    /// repositories (scratch dir, umbrella parent dir, or a project ID holding >1 distinct repo).
    pub fn is_pr_catch_all_project_id(&self, project_id: &str) -> bool {
        let pid = project_id.trim();
        if pid.is_empty() {
            return true;
        }
        self.with_pr_project_index(|idx| idx.catch_all_ids.contains(pid))
    }

    /// Whether `r3` is actively tracking at least one non-archived, non-umbrella/scratch workspace
    /// project for pull requests.
    pub fn has_tracked_pr_projects(&self) -> bool {
        self.with_pr_project_index(|idx| idx.has_tracked)
    }

    /// Active tracked workspace project IDs (capped at 100 matching `PULL_REQUEST_LIST_PROJECT_LIMIT`)
    /// used to scope global `pullRequests.list` requests away from archived/untracked repos.
    pub fn tracked_pr_project_ids(&self) -> Vec<String> {
        self.with_pr_project_index(|idx| {
            self.projects
                .iter()
                .filter(|p| {
                    p.archived_at.is_none()
                        && !p.id.trim().is_empty()
                        && !idx.catch_all_ids.contains(p.id.trim())
                })
                .map(|p| p.id.clone())
                .take(100)
                .collect()
        })
    }

    /// Pins the derived PR project index for the duration of a single immutable UI render pass so
    /// every `resolved_pr_project` / `is_pr_catch_all_project_id` call resolves in O(1) without
    /// rehashing `projects` and `pull_requests`.
    pub fn pin_pr_project_index(&self) -> PrProjectIndexPin<'_> {
        self.sync_pr_project_index();
        let prev = self.pr_project_index_pinned.replace(true);
        PrProjectIndexPin { app: self, prev }
    }

    fn pr_project_index_fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.projects.len().hash(&mut h);
        self.scratch_workspace_root.hash(&mut h);
        for p in &self.projects {
            p.id.hash(&mut h);
            p.title.hash(&mut h);
            p.workspace_root.hash(&mut h);
            p.archived_at.is_some().hash(&mut h);
        }
        self.pull_requests.len().hash(&mut h);
        for pr in &self.pull_requests {
            pr.project_id.hash(&mut h);
            pr.repository.hash(&mut h);
        }
        h.finish()
    }

    fn build_pr_project_index(&self) -> PrProjectIndex {
        fn short_repo(repo: &str) -> &str {
            let trimmed = repo.trim();
            trimmed
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed)
        }
        let mut catch_all_ids: HashSet<String> = HashSet::new();
        for p in &self.projects {
            if self.is_umbrella_or_scratch_project(p) {
                catch_all_ids.insert(p.id.trim().to_owned());
            }
        }
        let mut first_repo_by_pid: HashMap<&str, &str> = HashMap::new();
        for pr in &self.pull_requests {
            let pid = pr.project_id.trim();
            if pid.is_empty() || catch_all_ids.contains(pid) {
                continue;
            }
            let repo = pr.repository.trim();
            if repo.is_empty() {
                continue;
            }
            // Compare short repo names (`org/repo` -> `repo`) so forks of one repository
            // (e.g. `t3tools/t3code` + `pingdotgg/t3code`) never trip catch-all detection,
            // while multi-repo umbrella folders (`billing-api` + `legacy-svn`) still do.
            let short = short_repo(repo);
            match first_repo_by_pid.get(pid) {
                None => {
                    first_repo_by_pid.insert(pid, short);
                }
                Some(prev) if !prev.eq_ignore_ascii_case(short) => {
                    catch_all_ids.insert(pid.to_owned());
                }
                Some(_) => {}
            }
        }
        let mut active_projects: HashMap<String, String> = HashMap::new();
        let mut short_to_project: HashMap<String, (String, String)> = HashMap::new();
        for p in &self.projects {
            if p.archived_at.is_some() {
                continue;
            }
            let pid = p.id.trim();
            if pid.is_empty() || catch_all_ids.contains(pid) {
                continue;
            }
            let title = crate::protocol::single_line_title(&p.title);
            active_projects.insert(pid.to_owned(), title.clone());
            let title_key = p.title.trim().to_ascii_lowercase();
            short_to_project
                .entry(title_key)
                .or_insert_with(|| (p.id.clone(), title));
        }
        let mut repo_to_project: HashMap<String, (String, String)> = HashMap::new();
        for pr in &self.pull_requests {
            let pid = pr.project_id.trim();
            let repo = pr.repository.trim();
            if pid.is_empty() || repo.is_empty() {
                continue;
            }
            if let Some(title) = active_projects.get(pid) {
                repo_to_project
                    .entry(repo.to_ascii_lowercase())
                    .or_insert_with(|| (pid.to_owned(), title.clone()));
            }
        }
        let has_tracked = !active_projects.is_empty();
        PrProjectIndex {
            catch_all_ids,
            has_tracked,
            active_projects,
            repo_to_project,
            short_to_project,
        }
    }

    fn sync_pr_project_index(&self) {
        let fp = self.pr_project_index_fingerprint();
        let valid = self
            .pr_project_index
            .borrow()
            .as_ref()
            .is_some_and(|(cached_fp, _)| *cached_fp == fp);
        if !valid {
            let built = self.build_pr_project_index();
            *self.pr_project_index.borrow_mut() = Some((fp, built));
        }
    }

    fn with_pr_project_index<R>(&self, f: impl FnOnce(&PrProjectIndex) -> R) -> R {
        if !self.pr_project_index_pinned.get() || self.pr_project_index.borrow().is_none() {
            self.sync_pr_project_index();
        }
        let borrow = self.pr_project_index.borrow();
        let (_, idx) = borrow.as_ref().expect("pr_project_index synced");
        f(idx)
    }

    /// Canonical `(filter_key, display_label, is_workspace_project)` for a pull request.
    ///
    /// Wire `pr.project_id` is preserved untouched for server RPCs, while UI grouping, filtering,
    /// labels, and search refuse to treat scratch/umbrella/archived/multi-repo catch-all project
    /// IDs (such as a `/Users/<user>` home folder) as the PR's project.
    pub fn resolved_pr_project(&self, pr: &PullRequestEntry) -> (String, String, bool) {
        let short_repo = |repo: &str| {
            let trimmed = repo.trim();
            trimmed
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(trimmed)
                .to_owned()
        };
        self.with_pr_project_index(|idx| {
            let pid = pr.project_id.trim();
            if !pid.is_empty()
                && let Some(title) = idx.active_projects.get(pid)
            {
                return (pid.to_owned(), title.clone(), true);
            }

            let repo = pr.repository.trim();
            if !repo.is_empty() {
                let repo_lower = repo.to_ascii_lowercase();
                if let Some((mapped_id, title)) = idx.repo_to_project.get(&repo_lower) {
                    return (mapped_id.clone(), title.clone(), true);
                }
                let short = short_repo(repo);
                if let Some((mapped_id, title)) = idx.short_to_project.get(&short.to_ascii_lowercase())
                {
                    return (mapped_id.clone(), title.clone(), true);
                }
                return (format!("repo:{repo}"), short, false);
            }

            if !pr.project_title.trim().is_empty()
                && !pid.is_empty()
                && !idx.catch_all_ids.contains(pid)
            {
                let label = crate::protocol::single_line_title(&pr.project_title);
                return (format!("repo:{label}"), label, false);
            }
            ("repo:other".to_owned(), "Other".to_owned(), false)
        })
    }

    /// Canonical `(filter_key, display_label)` for an issue, avoiding scratch/umbrella catch-alls.
    pub fn resolved_issue_project(&self, issue: &IssueEntry) -> (String, String) {
        let pid = issue.project_id.trim();
        if !pid.is_empty()
            && !self
                .project_for(pid)
                .is_some_and(|p| self.is_umbrella_or_scratch_project(p))
        {
            let label = self
                .project_for(pid)
                .map(|p| crate::protocol::single_line_title(&p.title))
                .filter(|t| !t.is_empty())
                .or_else(|| {
                    (!issue.project_title.trim().is_empty())
                        .then(|| crate::protocol::single_line_title(&issue.project_title))
                })
                .unwrap_or_else(|| issue.scope.clone());
            return (pid.to_owned(), label);
        }
        let scope = issue.scope.trim();
        let label = scope
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(scope)
            .to_owned();
        (
            format!("repo:{scope}"),
            if label.is_empty() {
                "Other".to_owned()
            } else {
                label
            },
        )
    }

    /// Open pull requests the user has to act on across all live environments: their own blocked
    /// ones and ones to review, deduplicated by PR identity.
    pub fn prs_requiring_action(&self) -> impl Iterator<Item = (&PullRequestEntry, PrLane)> {
        let mut seen = HashSet::new();
        self.all_live_env_prs().into_iter().filter_map(move |item| {
            let lane = crate::ui::prs_issues_view::classify_pr_lane_in_env(self, item.env_id, item.pr);
            (matches!(lane, PrLane::FixAndShip | PrLane::ReviewQueue)
                && seen.insert(item.pr.key().to_ascii_lowercase()))
                .then_some((item.pr, lane))
        })
    }

    pub fn prs_waiting_on_user(&self) -> usize {
        let viewers_hash = {
            use std::hash::{Hash, Hasher};
            let mut xor = 0u64;
            for (h, v) in &self.pr_viewers {
                let mut eh = crate::ui::theme::FastHasher::new();
                h.hash(&mut eh);
                v.hash(&mut eh);
                xor ^= eh.finish();
            }
            xor ^ (self.pr_viewers.len() as u64).rotate_left(19) ^ self.other_servers.rev().rotate_left(31)
        };
        let key = (self.pull_requests.rev(), viewers_hash);
        if let Some(count) = {
            let cache = self.entity_cache.borrow();
            (cache.prs_cache_key == Some(key)).then_some(cache.prs_waiting_count)
        } {
            return count;
        }
        let count = self.prs_requiring_action().count();
        let mut cache = self.entity_cache.borrow_mut();
        cache.prs_cache_key = Some(key);
        cache.prs_waiting_count = count;
        count
    }

    pub fn is_pr_authored_by_other_user(&self, pr: &PullRequestEntry) -> bool {
        let Some(author_login) = pr
            .author
            .as_ref()
            .map(|a| a.login.trim())
            .filter(|l| !l.is_empty())
        else {
            return pr.viewer_review_requested;
        };
        let host = pr.host.trim();
        let viewer = pr
            .viewer
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| {
                (!host.is_empty())
                    .then(|| {
                        self.pr_viewers
                            .iter()
                            .find(|(h, _)| h.eq_ignore_ascii_case(host))
                            .map(|(_, v)| v.as_str())
                    })
                    .flatten()
            })
            .or_else(|| {
                (self.pr_viewers.len() == 1)
                    .then(|| self.pr_viewers.values().next().map(String::as_str))
                    .flatten()
            });
        match viewer {
            Some(v) if !v.trim().is_empty() => !author_login.eq_ignore_ascii_case(v.trim()),
            _ => pr.viewer_review_requested,
        }
    }

    fn thread_links_other_pr(t: &ThreadShell, pr: &PullRequestEntry) -> bool {
        t.active_pull_requests().iter().any(|linked| {
            linked.number != pr.number
                || (!pr.repository.is_empty()
                    && !linked.repository.is_empty()
                    && !linked.repository.eq_ignore_ascii_case(&pr.repository))
        })
    }

    fn titles_share_prefix(a: &str, b: &str) -> bool {
        let norm = |s: &str| {
            s.trim()
                .trim_end_matches('…')
                .trim_end_matches("...")
                .trim()
                .to_ascii_lowercase()
        };
        let na = norm(a);
        let nb = norm(b);
        if na.is_empty() || nb.is_empty() {
            return false;
        }
        if na == nb || na.starts_with(&nb) || nb.starts_with(&na) {
            return true;
        }
        let prefix_a: String = na.chars().take(16).collect();
        let prefix_b: String = nb.chars().take(16).collect();
        prefix_a.chars().count() >= 12 && prefix_a == prefix_b
    }

    pub(crate) fn is_pr_action_title(title: &str, pr: &PullRequestEntry) -> bool {
        let t = title.trim();
        if t.is_empty() {
            return false;
        }
        let pr_num = format!("#{}", pr.number);
        let pr_prefix = format!("PR #{}:", pr.number);
        let pr_exact = format!("PR #{}", pr.number);
        if t == pr_exact || t.starts_with(&pr_prefix) {
            return true;
        }
        let pr_title = pr.title.trim();
        // Unmistakable PR-magic-button-only prefixes from `pr_quick_action_thread_title`.
        const DEDICATED_PREFIXES: &[&str] = &[
            "Rebase & fix ",
            "Resolve conflicts ",
            "Fix CI & review ",
            "Address feedback ",
            "Fix review ",
        ];
        if DEDICATED_PREFIXES.iter().any(|prefix| {
            t.strip_prefix(prefix).is_some_and(|rest| {
                rest == pr_num
                    || (pr_title.is_empty() && !rest.trim().is_empty())
                    || Self::titles_share_prefix(rest, pr_title)
            })
        }) {
            return true;
        }
        // Shorter prefixes require matching `#number` or sharing the PR's title prefix so a
        // user's ordinary thread (e.g. "Review our docs") never false-matches an unrelated PR.
        const SHORT_ACTION_PREFIXES: &[&str] = &["Review ", "Fix CI ", "Rebase "];
        SHORT_ACTION_PREFIXES.iter().any(|prefix| {
            t.strip_prefix(prefix).is_some_and(|rest| {
                rest == pr_num
                    || (!pr_title.is_empty() && Self::titles_share_prefix(rest, pr_title))
            })
        })
    }

    fn is_fork_of_linked_parent(t: &ThreadShell, linked: &[&ThreadShell]) -> bool {
        t.lineage.as_ref().is_some_and(|l| {
            l.relationship_to_parent.as_deref() == Some("fork")
                && l.parent_thread_id
                    .as_deref()
                    .is_some_and(|pid| pid != t.id && linked.iter().any(|other| other.id == pid))
        })
    }

    pub(super) fn is_eligible_pr_action_thread_pub(t: &ThreadShell) -> bool {
        Self::is_eligible_pr_action_thread(t)
    }

    pub(super) fn is_dedicated_pr_action_thread_pub(
        t: &ThreadShell,
        pr: &PullRequestEntry,
        linked: &[&ThreadShell],
    ) -> bool {
        Self::is_dedicated_pr_action_thread(t, pr, linked)
    }

    fn is_eligible_pr_action_thread(t: &ThreadShell) -> bool {
        t.deleted_at.is_none() && !t.is_archived() && !t.is_side_chat()
    }

    fn is_dedicated_pr_action_thread(
        t: &ThreadShell,
        pr: &PullRequestEntry,
        linked: &[&ThreadShell],
    ) -> bool {
        Self::is_eligible_pr_action_thread(t)
            && (Self::is_pr_action_title(&t.title, pr)
                || (!Self::thread_links_other_pr(t, pr)
                    && Self::is_fork_of_linked_parent(t, linked)))
    }

    pub fn record_pr_quick_fix_thread(&mut self, pr: &ResolvedThreadPr, thread_id: &str) {
        if !pr.repository.trim().is_empty() && pr.number > 0 && !thread_id.trim().is_empty() {
            if self.persisted.pr_thread_memory_version < 2 {
                // Keep only legacy entries pointing to verified dedicated PR threads (never shared
                // multi-PR or original parent threads saved by older builds) before upgrading to v2.
                let keep_keys: HashSet<(String, u64)> = self
                    .pr_quick_fix_threads
                    .iter()
                    .filter_map(|((repo, num), tid)| {
                        let thr = self
                            .threads
                            .iter()
                            .find(|t| t.id == *tid && Self::is_eligible_pr_action_thread(t))?;
                        let pr_entry = self
                            .pull_requests
                            .iter()
                            .find(|p| p.number == *num && p.repository.eq_ignore_ascii_case(repo))
                            .cloned()
                            .unwrap_or_else(|| PullRequestEntry {
                                repository: repo.clone(),
                                number: *num,
                                ..PullRequestEntry::default()
                            });
                        let linked = self.threads_linked_to_pr(&pr_entry);
                        Self::is_dedicated_pr_action_thread(thr, &pr_entry, &linked)
                            .then(|| (repo.clone(), *num))
                    })
                    .collect();
                self.pr_quick_fix_threads.retain(|k, _| keep_keys.contains(k));
                self.persisted.pr_thread_memory.retain(|k, _| {
                    k.rsplit_once('#')
                        .and_then(|(r, n)| {
                            n.parse::<u64>()
                                .ok()
                                .map(|num| (r.to_ascii_lowercase(), num))
                        })
                        .is_some_and(|pair| keep_keys.contains(&pair))
                });
                self.persisted.pr_thread_memory_version = 2;
            }
            let repo_l = pr.repository.to_ascii_lowercase();
            self.pr_quick_fix_threads
                .insert((repo_l.clone(), pr.number), thread_id.to_owned());
            let mem_key = format!("{repo_l}#{}", pr.number);
            if self.persisted.pr_thread_memory.get(&mem_key).map(String::as_str)
                != Some(thread_id)
            {
                if self.persisted.pr_thread_memory.len() >= 400
                    && !self.persisted.pr_thread_memory.contains_key(&mem_key)
                    && let Some(evict) = self.persisted.pr_thread_memory.keys().next().cloned()
                {
                    self.persisted.pr_thread_memory.remove(&evict);
                }
                self.persisted
                    .pr_thread_memory
                    .insert(mem_key, thread_id.to_owned());
                self.save_persisted();
            }
        }
    }

    /// Returns ONLY an existing dedicated PR action thread for this pull request:
    /// 1. Explicitly recorded in `pr_quick_fix_threads` / `persisted.pr_thread_memory` (v2+) when
    ///    forked or created by the PR magic action button (never a multi-PR parent thread).
    /// 2. Or a linked single-PR thread forked from another thread on this PR (or titled via
    ///    `pr_quick_action_thread_title`), so cross-device / post-restart sessions still find it.
    ///
    /// Original parent threads that merely authored or mentioned the PR (whether single-PR or
    /// multi-PR) are intentionally excluded so clicking the PR magic button always forks a clean
    /// dedicated PR thread, and when nothing needs action the magic button stays hidden until a
    /// dedicated PR thread exists.
    pub fn pr_action_thread_for_pr(&self, pr: &PullRequestEntry) -> Option<&ThreadShell> {
        let linked = self.threads_linked_to_pr(pr);
        let is_dedicated = |t: &ThreadShell| Self::is_dedicated_pr_action_thread(t, pr, &linked);
        let key = (pr.repository.to_ascii_lowercase(), pr.number);
        let remembered = self
            .pr_quick_fix_threads
            .get(&key)
            .and_then(|tid| {
                self.threads
                    .iter()
                    .find(|t| t.id == *tid && Self::is_eligible_pr_action_thread(t))
            })
            .filter(|thr| {
                // v2 only records threads freshly forked/created by the PR magic button; keep
                // them even if a rebase agent inspected a sibling PR in a stack.
                self.persisted.pr_thread_memory_version >= 2 || is_dedicated(thr)
            });
        // If a remembered dedicated PR thread is actively working/waiting or needs attention,
        // return it right away; otherwise prefer any actively running dedicated PR thread first.
        if let Some(thr) = remembered
            && (thr.is_working_or_waiting() || thr.needs_attention())
        {
            return Some(thr);
        }
        if let Some(active) = linked
            .iter()
            .copied()
            .find(|t| is_dedicated(t) && (t.is_working_or_waiting() || t.needs_attention()))
        {
            return Some(active);
        }
        if let Some(thr) = remembered {
            return Some(thr);
        }
        linked
            .iter()
            .copied()
            .find(|t| is_dedicated(t) && !t.is_settled())
            .or_else(|| linked.iter().copied().find(|t| is_dedicated(t)))
    }

    /// Alias kept for callers and tests querying the remembered dedicated PR action thread.
    #[cfg(test)]
    pub fn remembered_thread_for_pr(&self, pr: &PullRequestEntry) -> Option<&ThreadShell> {
        self.pr_action_thread_for_pr(pr)
    }

    /// Finds listed threads associated with a pull request (either via explicit PR link,
    /// active quick-fix fork link, or matching branch + project).
    pub fn threads_linked_to_pr(&self, pr: &PullRequestEntry) -> Vec<&ThreadShell> {
        let quick_fix_tid = (self.persisted.pr_thread_memory_version >= 2)
            .then(|| {
                self.pr_quick_fix_threads
                    .get(&(pr.repository.to_ascii_lowercase(), pr.number))
                    .map(String::as_str)
            })
            .flatten();
        let mut matched: Vec<&ThreadShell> = self
            .all_threads_iter()
            .filter(|t| {
                if !t.is_listed() {
                    return false;
                }
                if quick_fix_tid == Some(t.id.as_str()) {
                    return true;
                }
                let linked_by_pr = t.active_pull_requests().iter().any(|linked| {
                    linked.number == pr.number
                        && ((!pr.repository.is_empty()
                            && linked.repository.eq_ignore_ascii_case(&pr.repository))
                            || (!pr.url.is_empty() && linked.url == pr.url)
                            || (!pr.project_id.is_empty() && linked.project_id == pr.project_id))
                });
                if linked_by_pr {
                    return true;
                }
                !pr.head_branch.is_empty()
                    && t.branch.as_deref() == Some(pr.head_branch.as_str())
                    && (pr.project_id.is_empty() || t.project_id == pr.project_id)
            })
            .collect();
        matched.sort_by(|a, b| {
            let a_qf = quick_fix_tid == Some(a.id.as_str());
            let b_qf = quick_fix_tid == Some(b.id.as_str());
            b_qf.cmp(&a_qf)
                .then_with(|| b.is_working_or_waiting().cmp(&a.is_working_or_waiting()))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        matched
    }

    /// Asks again for what the page on screen could not load while the connection was down.
    pub(super) fn reload_after_reconnect(&mut self) {
        match self.active_tab {
            WorkspaceTab::Usage => {
                if self.usage_error.is_some() {
                    self.refresh_usage_summary();
                }
                if self.limits_error.is_some() {
                    self.refresh_provider_limits();
                }
            }
            WorkspaceTab::PullRequests => {
                let now = Instant::now();
                if self.pr_issues_subtab == 1 {
                    if self.any_issue_refresh_error().is_some()
                        && !self.is_issue_env_rate_limited(None, now)
                    {
                        self.refresh_issues();
                    }
                } else if self.any_pr_refresh_error().is_some()
                    && !self.is_pr_env_rate_limited(None, now)
                {
                    self.refresh_pull_requests_opts(true, false, true);
                }
            }
            WorkspaceTab::Automations
                if self.workflows_feed != FeedState::Ready
                    || self.scheduled_tasks_feed != FeedState::Ready =>
            {
                self.refresh_automations();
            }
            _ => {}
        }
        self.reload_failed_pr_parts();
    }

    /// Loads what the pull requests were waiting for when their connection was replaced by another
    /// one to the same server.
    pub(super) fn resume_pull_request_views(&mut self) {
        let views = self.cached_pr_views.values_mut().chain(&mut self.active_pr_view);
        for view in views {
            view.fail_unanswered("The connection was replaced before this loaded.");
        }
        self.reload_failed_pr_parts();
    }

    fn reload_failed_pr_parts(&mut self) {
        if let Some(view) = &self.active_pr_view {
            let (detail, activity) = (view.error.is_some(), view.activity_error.is_some());
            let diff = view.diff_error.is_some();
            if detail {
                self.request_active_pr_detail(false);
            } else if activity {
                self.request_active_pr_activity(false);
            }
            if diff {
                self.request_active_pr_diff(false);
            }
        }
    }

    /// Subscribes to scheduled tasks on the focused server and all live pooled servers when Hub
    /// is active so bound automation threads are classified without extra traffic on non-Hub tabs.
    pub(super) fn ensure_hub_scheduled_tasks_subscribed(&mut self) {
        if self.connection.is_live()
            && !self.scheduled_tasks_subscribed
            && self.send_live(ClientCommand::SubscribeScheduledTasks)
        {
            self.scheduled_tasks_subscribed = true;
            if self.scheduled_tasks.is_empty() {
                self.scheduled_tasks_feed = FeedState::Loading;
            }
        }
        for server in self.other_servers.list_mut() {
            if server.reach == super::Reach::Live
                && !server.live.scheduled_tasks_subscribed
                && let Some(bridge) = server.bridge.as_ref()
            {
                bridge.send(ClientCommand::SubscribeScheduledTasks);
                server.live.scheduled_tasks_subscribed = true;
                if server.live.scheduled_tasks.is_empty() {
                    server.live.scheduled_tasks_feed = FeedState::Loading;
                }
            }
        }
    }

    pub fn refresh_automations(&mut self) {
        let live = self.connection.is_live() && self.bridge.is_some();
        self.start_refresh_spin(RefreshTarget::Automations, live);
        if live {
            for feed in [&mut self.workflows_feed, &mut self.scheduled_tasks_feed] {
                if *feed != FeedState::Ready {
                    *feed = FeedState::Loading;
                }
            }
            self.scheduled_tasks_subscribed = true;
            self.send_live(ClientCommand::SubscribeWorkflows);
            self.send_live(ClientCommand::SubscribeScheduledTasks);
        }
    }

    pub fn refresh_usage_summary(&mut self) {
        if self.connection.is_live() {
            self.start_refresh_spin(RefreshTarget::Usage, false);
        }
        self.load_usage_summary_inner(false);
    }

    pub fn refresh_usage_summary_fresh(&mut self) {
        self.start_refresh_spin(RefreshTarget::Usage, false);
        if self.usage_metric == UsageMetric::Limits {
            self.refresh_provider_limits();
        } else {
            self.load_usage_summary_inner(true);
        }
    }

    pub fn refresh_provider_limits(&mut self) {
        self.start_refresh_spin(RefreshTarget::Usage, false);
        if self.bridge.is_none() {
            return;
        }
        self.limits_loading = self.connection.is_live();
        self.limits_error = (!self.limits_loading).then(|| NOT_CONNECTED.to_owned());
        if self.limits_loading {
            self.usage_loading = true;
            self.send_live(ClientCommand::RefreshProviderLimits);
        }
    }

    pub fn set_usage_window(&mut self, window: UsageWindow) {
        if self.usage_window == window {
            return;
        }
        // Until now it covered the window it was loaded for.
        self.usage_summary_window.get_or_insert(self.usage_window);
        self.usage_window = window;
        self.usage_chart_hover_idx = None;
        if let Some(cached) = self.usage_cache.get(&window) {
            self.usage_summary = cached.clone();
            self.usage_summary_window = Some(window);
        }
        if self.connection.is_live() {
            self.start_refresh_spin(RefreshTarget::Usage, false);
        }
        self.load_usage_summary_inner(false);
    }

    /// The range that `usage_summary` covers.
    pub fn usage_shown_window(&self) -> UsageWindow {
        self.usage_summary_window.unwrap_or(self.usage_window)
    }

    /// How the numbers in `usage_summary` stand to the range that is picked.
    pub fn usage_load(&self) -> UsageLoad<'_> {
        let shown = self.usage_shown_window();
        let has_summary = !self.usage_summary.since_day.is_empty();
        let is_current = has_summary && shown == self.usage_window;
        match self.usage_error.as_deref() {
            Some(error) if is_current => UsageLoad::Ready { refresh_error: Some(error) },
            Some(error) => UsageLoad::Failed(error),
            None if is_current || !self.usage_loading => UsageLoad::Ready { refresh_error: None },
            None if has_summary => UsageLoad::Stale(shown),
            None => UsageLoad::Loading,
        }
    }

    /// Forgets the usage of a server that was left.
    pub(super) fn reset_usage(&mut self) {
        self.usage_summary = std::sync::Arc::new(UsageSummary::default());
        self.usage_summary_window = None;
        self.usage_cache.clear();
        self.usage_loading = false;
        self.usage_awaiting_fresh = false;
        self.usage_error = None;
        self.limits_loading = false;
        self.limits_error = None;
    }

    pub fn set_usage_metric(&mut self, metric: UsageMetric) {
        if self.usage_metric == metric {
            return;
        }
        self.usage_metric = metric;
        self.usage_chart_hover_idx = None;
        if metric == UsageMetric::Limits {
            self.refresh_provider_limits();
        }
    }

    pub fn set_usage_breakdown(&mut self, mode: UsageBreakdownMode) {
        self.usage_breakdown = mode;
    }

    pub fn toggle_usage_provider(&mut self, provider: &str) {
        toggle_set(&mut self.usage_hidden_providers, provider);
        self.usage_chart_hover_idx = None;
    }

    pub fn open_wrapped_modal(&mut self) {
        self.open_modal(ActiveModal::Wrapped);
    }

    pub fn ensure_wrapped_history_loaded(&mut self) {
        if self.wrapped_history.is_none() && !self.wrapped_loading {
            self.load_wrapped_history();
        }
    }

    pub fn load_wrapped_history(&mut self) {
        if self.connection.is_live() {
            self.wrapped_loading = true;
            self.wrapped_error = None;
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|b| b.try_send(ClientCommand::LoadWrappedHistory));
            if !sent {
                self.wrapped_loading = false;
                self.wrapped_error = Some(NOT_CONNECTED.to_owned());
            }
        } else if self.bridge.is_none() {
            self.wrapped_loading = false;
            self.wrapped_error = None;
            self.wrapped_history = Some(Box::new(demo_wrapped_history()));
        } else {
            self.wrapped_loading = false;
            self.wrapped_error = Some(NOT_CONNECTED.to_owned());
        }
    }

    pub(super) fn finish_wrapped_history_loaded(
        &mut self,
        result: Result<Box<crate::protocol::WrappedHistory>, String>,
    ) {
        self.wrapped_loading = false;
        match result {
            Ok(history) => {
                self.wrapped_history = Some(history);
                self.wrapped_error = None;
            }
            Err(error) => {
                self.wrapped_error = Some(error);
            }
        }
    }

    pub(super) fn load_usage_summary_inner(&mut self, await_refresh: bool) {
        let bounds = usage_window_bounds(self.usage_window.days(), self.usage_window.is_hourly());
        self.usage_bounds = bounds.clone();
        self.usage_activity.take();
        if self.bridge.is_none() {
            return;
        }
        self.usage_loading = self.connection.is_live();
        self.usage_awaiting_fresh = self.usage_loading && await_refresh;
        self.usage_error = (!self.usage_loading).then(|| NOT_CONNECTED.to_owned());
        if self.usage_loading {
            self.send_live(ClientCommand::LoadUsageSummary {
                bounds: Box::new(bounds),
                await_refresh,
                recap_id: None,
            });
        }
    }

    pub fn toggle_thread_workspace_card(&mut self) {
        self.clear_active_tooltip();
        let in_sheet = self.is_master_focused_thread_chat_sheet_open();
        if self.thread_card_fits.get() {
            if in_sheet {
                self.master_feed.sheet_details_open = !self.master_feed.sheet_details_open;
                self.master_feed.bump();
            } else {
                self.thread_workspace_card_open = !self.thread_workspace_card_open;
            }
            self.thread_card_popover = false;
        } else {
            self.thread_card_popover = !self.thread_card_popover;
            if in_sheet {
                self.master_feed.sheet_details_open = self.thread_card_popover;
                self.master_feed.bump();
            } else {
                self.thread_workspace_card_open = self.thread_card_popover;
            }
        }
        if self.thread_card_shown() {
            if self.diff_dirty {
                self.rebuild_diff_state();
            }
            self.refresh_vcs();
            self.refresh_active_thread_linked_prs(Instant::now());
        } else {
            self.thread_card_menu = None;
        }
    }

    pub fn thread_card_shown(&self) -> bool {
        if self.thread_card_fits.get() {
            if self.is_master_focused_thread_chat_sheet_open() {
                self.master_feed.sheet_details_open
            } else {
                self.thread_workspace_card_open
            }
        } else {
            self.thread_card_popover
        }
    }

    pub fn close_thread_card_popover(&mut self) {
        self.thread_card_popover = false;
        self.thread_card_menu = None;
    }

    /// Whether a local-checkout branch PR (`vcs.status.pr`) already belongs to another thread in
    /// the same project (mirroring Electron's `useBranchPullRequestLinkedElsewhere`), so a local
    /// thread sharing the project's root checkout doesn't hijack another thread's PR.
    fn is_branch_pr_linked_elsewhere(
        &self,
        thr: &ThreadShell,
        pr_repo: &str,
        pr_number: u64,
    ) -> bool {
        if thr.worktree_path.as_deref().is_some_and(|w| !w.trim().is_empty()) {
            return false;
        }
        let repo_number_matches = |repo: &str, number: u64| {
            number == pr_number
                && (repo.is_empty() || pr_repo.is_empty() || repo.eq_ignore_ascii_case(pr_repo))
        };
        if thr
            .active_pull_requests()
            .iter()
            .any(|p| repo_number_matches(&p.repository, p.number))
        {
            return false;
        }
        self.threads.iter().any(|other| {
            other.id != thr.id
                && !other.is_archived()
                && other.project_id == thr.project_id
                && if !other.pull_requests.is_empty() {
                    other.pull_requests.iter().any(|l| {
                        l.source != "stack"
                            && l.source != "stack-dismissed"
                            && repo_number_matches(&l.repository, l.number)
                    })
                } else {
                    other
                        .linked_pull_request
                        .as_ref()
                        .is_some_and(|l| repo_number_matches(&l.repository, l.number))
                }
        })
    }

    /// The pull request open for the checked-out branch, as the PR views take it.
    pub fn vcs_pull_request(&self) -> Option<crate::protocol::ResolvedThreadPr> {
        let pr = self.vcs_status.as_ref()?.pr.as_ref().filter(|pr| pr.number > 0)?;
        if !pr.state.is_empty() && !pr.state.eq_ignore_ascii_case("open") {
            return None;
        }
        let repo = extract_github_repo_from_url(&pr.url).unwrap_or_default();
        let active_thread = self.active_thread();
        if let Some(thr) = active_thread {
            let repo_number_matches = |other_repo: &str, other_number: u64| {
                other_number == pr.number
                    && (other_repo.is_empty()
                        || repo.is_empty()
                        || other_repo.eq_ignore_ascii_case(&repo))
            };
            if thr
                .pull_requests
                .iter()
                .any(|l| l.source == "stack-dismissed" && repo_number_matches(&l.repository, l.number))
            {
                return None;
            }
            let is_local_checkout = thr
                .worktree_path
                .as_deref()
                .is_none_or(|w| w.trim().is_empty());
            let active_links = thr.active_pull_requests();
            if is_local_checkout
                && !active_links.is_empty()
                && !active_links
                    .iter()
                    .any(|p| repo_number_matches(&p.repository, p.number))
            {
                return None;
            }
            if self.is_branch_pr_linked_elsewhere(thr, &repo, pr.number) {
                return None;
            }
        }
        let resolved = crate::protocol::ResolvedThreadPr {
            project_id: active_thread.map(|t| t.project_id.clone()).unwrap_or_default(),
            host: None,
            repository: repo,
            number: pr.number,
            url: pr.url.clone(),
            state: (!pr.state.is_empty()).then(|| pr.state.clone()),
            is_draft: false,
            title: (!pr.title.is_empty()).then(|| pr.title.clone()),
            head_branch: None,
            base_branch: None,
            checks_state: None,
            review_decision: None,
            mergeability: None,
            rebase_required: None,
            additions: None,
            deletions: None,
        };
        let live = self.resolved_live_thread_pr(active_thread, &resolved);
        if live.state.as_deref().is_some_and(|st| {
            st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed")
        }) {
            return None;
        }
        Some(live)
    }

    /// Mirrors Electron's `resolveChangesTotals` (`GitActionsControl.logic.ts`):
    /// prefer `vcs.status.branchChanges` (full branch diff vs default/base ref, including
    /// committed PR changes), then uncommitted `workingTree`, then loaded `diff_state`.
    pub fn resolved_vcs_changes(&self) -> (String, usize, usize) {
        if self.is_active_thread_preparing_worktree() {
            let label = self
                .selected_thread
                .as_deref()
                .and_then(|tid| self.thread_preparing_worktree_base(tid))
                .map(str::trim)
                .filter(|b| !b.is_empty() && !b.eq_ignore_ascii_case("HEAD"))
                .map(|b| format!("from {}", b.strip_prefix("refs/remotes/").unwrap_or(b)))
                .unwrap_or_else(|| "Setting up…".to_owned());
            return (label, 0, 0);
        }
        let default_base = self
            .vcs_refs
            .iter()
            .find(|r| r.is_default)
            .map(|r| format!("vs origin/{}", r.name))
            .unwrap_or_else(|| "vs origin/main".to_owned());
        let label_for_base = |base_ref: Option<&str>| -> String {
            match base_ref.filter(|r| !r.trim().is_empty()) {
                Some(r) => format!("vs {r}"),
                None => "Uncommitted".to_owned(),
            }
        };

        let branch = self.vcs_status.as_ref().and_then(|s| s.branch_changes.as_ref());
        let (uncommitted_ins, uncommitted_del) = self
            .vcs_status
            .as_ref()
            .map_or((0, 0), |s| (s.working_tree.insertions, s.working_tree.deletions));
        if let Some(b) = branch
            && (b.insertions > 0 || b.deletions > 0)
        {
            return (label_for_base(b.base_ref.as_deref()), b.insertions, b.deletions);
        }
        if uncommitted_ins > 0 || uncommitted_del > 0 {
            return ("Uncommitted".to_owned(), uncommitted_ins, uncommitted_del);
        }
        let (diff_ins, diff_del) = if self.diff_dirty {
            if let Some(cached) = *self.diff_dirty_counts.borrow() {
                cached
            } else {
                let totals = self
                    .active_diff_patch()
                    .map(|p| count_patch_line_totals(p))
                    .unwrap_or((0, 0));
                *self.diff_dirty_counts.borrow_mut() = Some(totals);
                totals
            }
        } else {
            let mut ins = 0usize;
            let mut del = 0usize;
            for f in self.diff_state.files() {
                ins += f.additions();
                del += f.deletions();
            }
            (ins, del)
        };
        if diff_ins > 0 || diff_del > 0 {
            let label = branch
                .and_then(|b| b.base_ref.as_deref())
                .map(|r| format!("vs {r}"))
                .unwrap_or(default_base);
            return (label, diff_ins, diff_del);
        }
        if let Some(b) = branch {
            return (label_for_base(b.base_ref.as_deref()), b.insertions, b.deletions);
        }
        (default_base, 0, 0)
    }

    pub fn toggle_thread_card_menu(&mut self, menu: ThreadCardMenu) {
        if self.thread_card_menu == Some(menu) {
            self.thread_card_menu = None;
        } else {
            self.thread_card_menu = Some(menu);
            self.branch_filter = TextEdit::new("");
        }
    }

    /// The branches with every word of `query` in their name, in the server's order.
    pub fn branches_matching(&self, query: &str) -> Vec<&crate::protocol::VcsRef> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.vcs_refs
            .iter()
            .filter(|r| {
                let name = r.name.to_lowercase();
                words.iter().all(|word| name.contains(word.as_str()))
            })
            .collect()
    }

    /// Whether a field that filters branches is on screen and typed in.
    pub(super) fn is_filtering_branches(&self) -> bool {
        let on_chat =
            self.active_tab == WorkspaceTab::Chat || self.is_master_focused_thread_chat_sheet_open();
        on_chat
            && ((self.branch_filter.focused
                && self.thread_card_menu == Some(ThreadCardMenu::Branch)
                && self.thread_card_shown())
                || (self.active_tab == WorkspaceTab::Chat
                    && self.details_branch_filter.focused
                    && self.is_right_panel_open()
                    && matches!(
                        self.active_right_panel_surface().map(|surface| &surface.kind),
                        Some(RightPanelSurfaceKind::Details)
                    )))
    }
    pub fn primary_editor_id(&self) -> String {
        if let Some(pref) = self.preferred_editor.as_deref()
            && !pref.is_empty()
        {
            return pref.to_owned();
        }
        for preferred in ["zed", "cursor", "vscode", "vscode-insiders", "antigravity"] {
            if self.available_editors.iter().any(|e| e == preferred) {
                return preferred.to_owned();
            }
        }
        self.available_editors
            .first()
            .cloned()
            .unwrap_or_else(|| "zed".to_owned())
    }

    pub fn open_in_editor(&mut self, editor_override: Option<String>) {
        let editor = editor_override.unwrap_or_else(|| self.primary_editor_id());
        self.preferred_editor = Some(editor.clone());
        self.thread_card_menu = None;
        let Some(cwd) = self.active_workspace_cwd() else {
            self.notice_banner = Some(if self.is_active_thread_preparing_worktree() {
                "Waiting for worktree setup to finish…".to_owned()
            } else {
                "No workspace path for active thread".to_owned()
            });
            return;
        };
        if !self.send_live(ClientCommand::OpenInEditor {
            cwd: cwd.clone(),
            editor: editor.clone(),
        }) {
            let label = crate::protocol::editor_display_label(&editor);
            self.notice_banner = Some(format!("Opened `{cwd}` in {label} (Demo)"));
        }
    }

    /// The open file's text for reading, its content hash, and its precomputed ascending byte
    /// offsets for each logical line: a final newline ends the last line rather than starting an
    /// empty one, as editors count lines. Edits and saves keep the text as it is.
    pub fn file_view_text_cached(&self) -> (Rc<str>, u64, Rc<[usize]>) {
        let mut cache = self.file_view_text.borrow_mut();
        if !Rc::ptr_eq(&cache.0, &self.selected_file_contents) || cache.3.is_empty() {
            let full = &self.selected_file_contents;
            let shown = full.strip_suffix('\n').map(|t| t.strip_suffix('\r').unwrap_or(t));
            let view: Rc<str> = match shown {
                Some(t) if !t.is_empty() => Rc::from(t),
                _ => full.clone(),
            };
            let mut h = crate::ui::theme::FastHasher::new();
            std::hash::Hash::hash(view.as_ref(), &mut h);
            let hash = std::hash::Hasher::finish(&h);
            let mut starts = Vec::new();
            starts.push(0usize);
            for (idx, b) in view.bytes().enumerate() {
                if b == b'\n' {
                    starts.push(idx + 1);
                }
            }
            *cache = (full.clone(), view, hash, Rc::from(starts));
        }
        (cache.1.clone(), cache.2, cache.3.clone())
    }

    /// The open file's text for reading; see [`Self::file_view_text_cached`].
    #[cfg(test)]
    pub fn file_view_text(&self) -> Rc<str> {
        self.file_view_text_cached().0
    }

    /// The Files tree is beside the open file. A narrow panel keeps its width for the code until
    /// the user asks for the tree or searches, as results show in its place; with no file open
    /// there is only the tree to show.
    pub fn files_tree_shown(&self) -> bool {
        const ROOM_FOR_TREE_AND_CODE: f32 = 700.0;
        self.selected_file.is_none()
            || self.files_tree_open.unwrap_or_else(|| {
                self.showing_file_search() || self.right_panel_w.get() >= ROOM_FOR_TREE_AND_CODE
            })
    }

    /// How many lines the Files viewer shows: those being edited, or the ones of the open file.
    pub fn file_line_count(&self) -> usize {
        if self.file_editing {
            self.file_editor.text.bytes().filter(|b| *b == b'\n').count() + 1
        } else {
            self.file_view_text_cached().2.len()
        }
    }

    /// Where the terminal is on screen. The right panel's tab wins over the drawer, so that only
    /// one place at a time sets the terminal's size and takes its keys.
    pub fn terminal_host(&self) -> Option<TerminalHost> {
        let in_right_panel = self.is_right_panel_open()
            && self
                .active_right_panel_surface()
                .is_some_and(|s| s.kind == RightPanelSurfaceKind::Terminal);
        if in_right_panel {
            Some(TerminalHost::RightPanel)
        } else {
            self.terminal_open.then_some(TerminalHost::Drawer)
        }
    }

    fn right_panel_place(&self) -> PanelPlace {
        PanelPlace {
            thread: self.selected_thread.clone(),
            floats: self.right_panel_floats.get(),
            is_whole: self.is_right_panel_maximized(),
        }
    }

    /// Follows the keyboard to and from `key` in the right panel. What the panel shows is made
    /// anew where it goes when it no longer fits beside the page, which isn't a reason to stop
    /// typing.
    pub(super) fn follow_panel_keyboard(&mut self, key: &str, focused: bool) {
        let place = self.right_panel_place();
        if focused {
            self.panel_place = place;
        } else if place != self.panel_place
            && place.thread == self.panel_place.thread
            && self.pending_focus_key.is_none()
        {
            self.pending_focus_key = Some(key.to_owned());
        }
    }

    pub fn terminal_focus_changed(&mut self, focused: bool) {
        self.terminal_focused = focused;
        if self.terminal_host() == Some(TerminalHost::RightPanel) {
            self.follow_panel_keyboard("ghostty-terminal-surface", focused);
        }
    }

    /// Whether keys go to the terminal.
    pub fn is_terminal_focused(&self) -> bool {
        self.terminal_focused && self.terminal_host().is_some()
    }

    /// Whether the terminal's program is gone, so that only a restart brings it back.
    pub fn terminal_has_ended(&self) -> bool {
        self.terminal_status.starts_with("exited")
            || matches!(self.terminal_status.as_str(), "closed" | "error")
    }

    /// The thread whose running terminal is on screen, which is where keys and sizes go.
    pub(super) fn live_terminal_thread(&self) -> Option<String> {
        self.terminal_attached_thread
            .clone()
            .filter(|_| self.connection.is_live() && !self.terminal_has_ended())
    }

    /// Shows the terminal below the page, or hides it wherever it is. Its session keeps running.
    pub fn toggle_terminal(&mut self) {
        self.clear_active_tooltip();
        if self.terminal_host().is_some() {
            self.hide_terminal();
        } else {
            self.terminal_open = true;
            self.focus_terminal();
        }
    }

    /// Whether ending the terminal could still kill a live shell on the host. A failed terminal
    /// subscription reports `"closed"` even when the remote PTY survived, so only an explicit
    /// `"exited"` or `"disconnected"` state skips confirmation.
    pub fn terminal_session_runs(&self) -> bool {
        let confirmed_dead = self.terminal_status.eq_ignore_ascii_case("exited")
            || self.terminal_status.eq_ignore_ascii_case("disconnected");
        !confirmed_dead && (self.bridge.is_none() || self.terminal_attached_thread.is_some())
    }

    pub fn is_confirming_end_terminal(&self) -> bool {
        self.terminal_session_runs()
            && self.confirm_end_terminal.as_ref()
                == Some(&(self.terminal_attached_thread.clone(), self.terminal_generation))
    }

    /// Ends the terminal's session, asking first whenever its shell may still be running.
    pub fn ask_end_terminal(&mut self) {
        if !self.can("terminal:operate") {
            return;
        }
        if self.terminal_session_runs() {
            self.clear_active_tooltip();
            self.confirm_end_terminal =
                Some((self.terminal_attached_thread.clone(), self.terminal_generation));
        } else {
            self.end_shown_terminal();
        }
    }

    pub fn confirm_end_terminal(&mut self) {
        // The shell the question was about may have been left, restarted, or exited since.
        let matches = self.confirm_end_terminal.take()
            == Some((self.terminal_attached_thread.clone(), self.terminal_generation));
        if matches && self.can("terminal:operate") {
            self.end_shown_terminal();
        }
    }

    fn end_shown_terminal(&mut self) {
        let shown = self.terminal_tabs().into_iter().find(|tab| tab.on_screen);
        match shown {
            Some(tab) => self.end_terminal(&tab.id),
            None => self.hide_terminal(),
        }
    }

    pub fn cancel_end_terminal(&mut self) {
        self.confirm_end_terminal = None;
    }

    /// Makes the terminal below the page `height` tall, as far as a window `win_h` tall has room.
    pub fn resize_terminal_drawer(&mut self, height: f32, win_h: f32) {
        self.terminal_drawer_h = Self::terminal_drawer_fit(height, win_h);
    }

    /// The height the terminal below the page has in a window `win_h` tall.
    pub fn terminal_drawer_fit(height: f32, win_h: f32) -> f32 {
        let [min, first, max] = TERMINAL_DRAWER_H;
        let height = if height.is_finite() { height } else { first };
        height.clamp(min, (win_h - PAGE_ABOVE_TERMINAL_H).clamp(min, max)).round()
    }

    /// How wide the Files tree is beside the open file.
    pub fn files_tree_width(&self) -> f32 {
        let panel = self.right_panel_w.get();
        self.files_tree_w.map_or_else(
            || (panel * 0.26).clamp(212.0, 280.0),
            |width| Self::files_tree_fit(width, panel),
        )
    }

    pub fn resize_files_tree(&mut self, width: f32) {
        if width.is_finite() {
            self.files_tree_w = Some(Self::files_tree_fit(width, self.right_panel_w.get()));
        }
    }

    fn files_tree_fit(width: f32, panel: f32) -> f32 {
        let [min, max] = FILES_TREE_W;
        width.clamp(min, (panel - FILE_BESIDE_TREE_W).clamp(min, max)).round()
    }

    /// Hides the terminal wherever it is on screen, and gives the keyboard back to the message box.
    /// Its session keeps running.
    pub fn hide_terminal(&mut self) {
        self.confirm_end_terminal = None;
        self.leave_terminal_link();
        let host = self.terminal_host();
        let has_panel_terminal = self
            .active_right_panel()
            .is_some_and(|p| p.surfaces.iter().any(|s| s.id == "terminal"));
        self.terminal_open = false;
        if host == Some(TerminalHost::RightPanel) || has_panel_terminal {
            self.right_panel_close_surface("terminal");
        }
        self.terminal_focused = false;
        self.close_right_panel_focus_sync();
    }

    /// Gives the terminal on screen the keyboard, and its thread's session.
    fn focus_terminal(&mut self) {
        self.take_terminal_keyboard();
        self.attach_terminal(true, None);
    }

    /// Fills the terminal on screen with the open thread's session. One that ended stays as it is:
    /// starting another shell is up to the user.
    pub(super) fn attach_visible_terminal(&mut self) {
        if self.terminal_host().is_some() && self.terminal_attached_thread != self.selected_thread {
            self.attach_terminal(false, None);
        }
    }

    /// Lets go of the terminal shown, whose thread is no longer the open one.
    pub(super) fn detach_terminal(&mut self) {
        self.terminal_wheel_accum = 0.0;
        self.leave_terminal_link();
        self.confirm_end_terminal = None;
        self.terminal_generation = self.terminal_generation.wrapping_add(1);
        // The fixtures have one terminal for every thread.
        if self.bridge.is_none() {
            return;
        }
        self.pending_terminal_command = None;
        self.terminal_cwd = None;
        self.terminal_attached_thread = None;
        self.terminal_status = "disconnected".to_owned();
        self.terminal_vt.reset();
    }

    /// Attaches again after the socket that carried the terminal closed.
    pub(super) fn reattach_terminal(&mut self) {
        let waiting = self.pending_terminal_command.take();
        self.detach_terminal();
        self.pending_terminal_command = waiting;
        self.attach_visible_terminal();
    }

    /// Starts a new shell where the last one ended.
    pub fn restart_terminal(&mut self) {
        if !self.can("terminal:operate") {
            return;
        }
        self.confirm_end_terminal = None;
        self.terminal_generation = self.terminal_generation.wrapping_add(1);
        self.terminal_attached_thread = None;
        self.pending_terminal_command = None;
        self.terminal_cwd = None;
        if self.bridge.is_none() {
            self.terminal_vt.reset();
            self.terminal_vt.feed(b"\x1b[32m$\x1b[0m ");
            self.terminal_status = "running".to_owned();
        }
        self.focus_terminal();
    }

    /// Whether an event of `thread_id`'s terminal belongs on screen. One of a thread left since
    /// can still arrive.
    pub(super) fn shows_terminal_of(&self, thread_id: &str, terminal_id: &str) -> bool {
        terminal_id == self.attached_terminal()
            && self.terminal_attached_thread.as_deref() == Some(thread_id)
            && self.selected_thread.as_deref() == Some(thread_id)
    }

    pub(super) fn terminal_write_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.bridge.is_none() && !self.connection.is_live() {
            self.terminal_vt.handle_demo_input(bytes);
        } else if let Some(thread_id) = self.live_terminal_thread() {
            self.send_live(ClientCommand::TerminalWrite {
                thread_id,
                terminal_id: self.attached_terminal().to_owned(),
                data: String::from_utf8_lossy(bytes).into_owned(),
            });
        }
    }

    pub(super) fn terminal_feed_and_reply(&mut self, bytes: &[u8]) {
        for reply in self.terminal_vt.feed(bytes) {
            if self.live_terminal_thread().is_some() {
                self.terminal_write_bytes(&reply);
            }
        }
        if self.terminal_host().is_some() {
            self.refresh_terminal_link();
        }
    }

    pub fn terminal_update_cell_metrics(&mut self, cell_w: f32, cell_h: f32) {
        if !cell_w.is_finite() || !cell_h.is_finite() || cell_w < 3.0 || cell_h < 8.0 {
            return;
        }
        // Every column adds this error again, so it has to stay small.
        if (self.terminal_cell_w - cell_w).abs() < 0.005
            && (self.terminal_cell_h - cell_h).abs() < 0.05
        {
            return;
        }
        self.terminal_cell_w = cell_w;
        self.terminal_cell_h = cell_h;
        let (vp_w, vp_h) = self.terminal_viewport_px;
        if vp_w > 0.0 && vp_h > 0.0 {
            self.terminal_resize_to_pixels(vp_w, vp_h);
        }
    }

    pub fn terminal_resize_to_pixels(&mut self, width_px: f32, height_px: f32) {
        if !width_px.is_finite() || !height_px.is_finite() || width_px < 40.0 || height_px < 40.0 {
            return;
        }
        self.terminal_viewport_px = (width_px, height_px);
        let pad_x = 2.0 * TERM_PAD_X;
        let pad_y = 2.0 * TERM_PAD_Y;
        let cols = ((width_px - pad_x).max(120.0) / self.terminal_cell_w.max(4.0)).floor() as u16;
        let rows = ((height_px - pad_y).max(60.0) / self.terminal_cell_h.max(10.0)).floor() as u16;
        let resized = self.terminal_vt.resize(
            cols,
            rows,
            self.terminal_cell_w.round().max(1.0) as u32,
            self.terminal_cell_h.round().max(1.0) as u32,
        );
        if resized && let Some(thread_id) = self.live_terminal_thread() {
            self.send_live(ClientCommand::TerminalResize {
                thread_id,
                terminal_id: self.attached_terminal().to_owned(),
                cols: self.terminal_vt.cols(),
                rows: self.terminal_vt.rows(),
            });
        }
    }

    pub fn terminal_handle_key(&mut self, ev: &KeyEvent) -> bool {
        if self.active_modal != ActiveModal::None || !self.can("terminal:operate") {
            return false;
        }
        // Leave `⌃Tab` / `⌃⇧Tab` (thread switching) and non-Mac `⌃⌥[` / `⌃⌥]` (terminal cycling)
        // to the window handler, matching Electron's `ThreadTerminalDrawer`.
        if ev.key == Key::Tab && ev.mods.ctrl && !ev.mods.cmd && !ev.mods.alt {
            return false;
        }
        if !cfg!(target_os = "macos")
            && ev.mods.ctrl
            && ev.mods.alt
            && !ev.mods.shift
            && !ev.mods.logo
            && (matches!(&ev.key, Key::Command('[' | ']'))
                || matches!(&ev.key, Key::Text(s) if matches!(s.as_str(), "[" | "]")))
        {
            return false;
        }
        if cfg!(target_os = "macos")
            && ev.mods.cmd
            && !ev.mods.ctrl
            && !ev.mods.alt
            && !ev.mods.shift
        {
            let special: Option<&[u8]> = if ev.is_command('k') {
                Some(b"\x0c")
            } else if ev.key == Key::Backspace {
                Some(b"\x15")
            } else if ev.key == Key::Left && !self.terminal_vt.is_alt_screen() {
                Some(b"\x01")
            } else if ev.key == Key::Right && !self.terminal_vt.is_alt_screen() {
                Some(b"\x05")
            } else {
                None
            };
            if let Some(bytes) = special {
                self.terminal_vt.clear_selection();
                if self.terminal_vt.snapshot().scrollbar.is_scrolled_up() {
                    self.terminal_vt.scroll_to_bottom();
                }
                self.terminal_write_bytes(bytes);
                return true;
            }
        }
        if ev.mods.cmd || ev.mods.logo {
            return false;
        }
        if ev.mods.shift && matches!(ev.key, Key::PageUp | Key::PageDown) {
            let step = (self.terminal_vt.rows() as isize / 2).max(1);
            let delta = if ev.key == Key::PageUp { -step } else { step };
            self.terminal_vt.scroll_lines(delta);
            return true;
        }
        let Some(bytes) = self.terminal_vt.encode_key(ev) else {
            return false;
        };
        self.terminal_vt.clear_selection();
        if self.terminal_vt.snapshot().scrollbar.is_scrolled_up() {
            self.terminal_vt.scroll_to_bottom();
        }
        self.terminal_write_bytes(&bytes);
        true
    }

    pub fn terminal_handle_paste(&mut self, text: &str) {
        if self.active_modal != ActiveModal::None
            || !self.can("terminal:operate")
            || text.is_empty()
        {
            return;
        }
        let encoded = self.terminal_vt.encode_paste(text);
        self.terminal_vt.clear_selection();
        self.terminal_vt.scroll_to_bottom();
        self.terminal_write_bytes(&encoded);
    }

    /// The column and row of the viewport at a point of the terminal's surface.
    pub(super) fn terminal_cell_at(&self, x: f32, y: f32) -> (u16, u16) {
        let at = |px: f32, pad: f32, cell: f32| ((px - pad) / cell).floor().clamp(0.0, 9999.0) as u16;
        (
            at(x, TERM_PAD_X, self.terminal_cell_w.max(4.0)),
            at(y, TERM_PAD_Y, self.terminal_cell_h.max(10.0)),
        )
    }

    /// Selects text as the pointer drags over it: by word after a double click, by line after a
    /// triple one.
    pub fn terminal_handle_drag(&mut self, drag: &rune::Drag) {
        /// A press that moves less than this is a click.
        const MIN_TRAVEL: f32 = 3.0;
        let cell = self.terminal_cell_at(drag.x, drag.y);
        match drag.phase {
            rune::Phase::Down => self.terminal_vt.begin_selection(cell, drag.clicks),
            rune::Phase::Move if drag.dx.hypot(drag.dy) >= MIN_TRAVEL => {
                // Past an edge, there is more to select further up or down.
                if drag.y < 0.0 {
                    self.terminal_vt.scroll_lines(-1);
                } else if drag.y > drag.h {
                    self.terminal_vt.scroll_lines(1);
                }
                self.terminal_vt.extend_selection(cell);
            }
            _ => {}
        }
    }

    /// Scrolls with the pointer at `x`, `y`: the scrollback, or the program that fills the screen.
    pub fn terminal_handle_wheel(&mut self, dy: f32, x: f32, y: f32) -> bool {
        if !dy.is_finite() {
            return false;
        }
        let line_px = self.terminal_cell_h.max(14.0);
        self.terminal_wheel_accum += dy;
        // Positive `dy` pulls content downward (revealing earlier scrollback above).
        let whole_lines = (self.terminal_wheel_accum / line_px).trunc() as isize;
        if whole_lines != 0 {
            self.terminal_wheel_accum -= whole_lines as f32 * line_px;
            let cell = self.terminal_cell_at(x, y);
            if let TerminalWheel::Send(bytes) = self.terminal_vt.wheel(whole_lines, cell)
                && self.can("terminal:operate")
            {
                self.terminal_write_bytes(&bytes);
            }
            self.refresh_terminal_link();
        }
        true
    }

    pub fn send_terminal_ctrl_c(&mut self) {
        self.terminal_vt.scroll_to_bottom();
        self.terminal_write_bytes(b"\x03");
    }

    pub fn clear_terminal(&mut self) {
        self.terminal_vt.clear_screen();
        if let Some(thread_id) = self.live_terminal_thread() {
            self.send_live(ClientCommand::TerminalClear {
                thread_id,
                terminal_id: self.attached_terminal().to_owned(),
            });
        }
    }

    pub fn is_code_block_wrapped(&self, block_id: &str) -> bool {
        self.code_block_wrap_overrides
            .get(block_id)
            .copied()
            .unwrap_or(true)
    }

    pub fn toggle_code_block_wrap(&mut self, block_id: &str) {
        let next = !self.is_code_block_wrapped(block_id);
        self.code_block_wrap_overrides
            .insert(block_id.to_owned(), next);
    }

    pub fn is_mermaid_showing_source(&self, block_id: &str) -> bool {
        self.mermaid_source_blocks.contains(block_id)
    }

    pub fn toggle_mermaid_source(&mut self, block_id: &str) {
        if !self.mermaid_source_blocks.remove(block_id) {
            self.mermaid_source_blocks.insert(block_id.to_owned());
        }
    }

    pub fn mark_code_block_copied(&mut self, block_id: String) {
        self.copied_code_block = Some(block_id);
        self.copied_message_id = None;
        self.expire_copied_later();
    }

    pub fn mark_message_copied(&mut self, message_id: String) {
        self.copied_message_id = Some(message_id);
        self.copied_code_block = None;
        self.expire_copied_later();
    }

    fn expire_copied_later(&mut self) {
        self.copied_expires_at = Some(Instant::now() + COPIED_SHOWN_FOR);
        self.schedule_banner_wake(COPIED_SHOWN_FOR);
    }

    /// Turns "Copied" back into "Copy" once it has been read.
    pub fn poll_copied(&mut self) -> bool {
        if self.copied_expires_at.is_none_or(|at| Instant::now() < at) {
            return false;
        }
        self.copied_expires_at = None;
        self.copied_code_block = None;
        self.copied_message_id = None;
        true
    }

    /// A code block needs its own thread's folder. Never fall back to the first project.
    pub fn terminal_command_cwd(&self, owner: &str) -> Option<&str> {
        let cwd = self.thread_folder(owner)?;
        // Where the server lists what each terminal does, one that waits there is picked.
        let elsewhere = !self.lists_terminals()
            && self.terminal_cwd.as_deref().is_some_and(|actual| actual != cwd);
        if elsewhere || self.terminal_attached_thread.as_deref().is_some_and(|id| id != owner) {
            return None;
        }
        Some(cwd)
    }

    pub fn set_user_prompt_visible(&mut self, turn_id: &str, visible: bool) {
        if visible {
            self.visible_user_prompts.insert(turn_id.to_owned());
        } else {
            self.visible_user_prompts.remove(turn_id);
        }
    }

    pub fn set_minimap_visible_turn_range(&mut self, turn_ids: &[String]) -> bool {
        if self.minimap_visible_turns.len() == turn_ids.len()
            && turn_ids
                .iter()
                .all(|id| self.minimap_visible_turns.contains(id))
        {
            return false;
        }
        self.minimap_visible_turns.clear();
        for id in turn_ids {
            self.minimap_visible_turns.insert(id.clone());
        }
        true
    }

    /// Whether a minimap jump may still be scrolling.
    fn is_minimap_jumping(&self) -> bool {
        self.minimap_jumped_at.is_some_and(|at| at.elapsed() < MINIMAP_JUMP_TIME)
    }

    /// Notes whether the timeline shows its end. Leaving it by hand ends the last jump.
    pub fn set_timeline_at_bottom(&mut self, at_bottom: bool) {
        self.timeline_at_bottom = at_bottom;
        if !at_bottom && !self.is_minimap_jumping() {
            self.minimap_active_turn_id = None;
        }
    }

    /// The turn Previous and Next step from: the first one on screen. A turn just jumped to comes
    /// before it while the timeline scrolls there, and near the end of the conversation, where a
    /// turn can't reach the top.
    pub fn minimap_position(&self) -> MinimapPosition {
        let turns = || {
            self.active_timeline()
                .iter()
                .filter(|it| matches!(it, TimelineItem::UserMessage { .. }))
                .map(TimelineItem::id)
        };
        let jumped_to =
            self.minimap_active_turn_id.as_deref().and_then(|id| turns().position(|t| t == id));
        let first_visible = turns().position(|t| self.minimap_visible_turns.contains(t));
        let holds = jumped_to.is_some()
            && (self.is_minimap_jumping()
                || self.timeline_at_bottom
                    && self
                        .minimap_active_turn_id
                        .as_ref()
                        .is_some_and(|id| self.minimap_visible_turns.contains(id)));
        let count = turns().count();
        let last = count.saturating_sub(1);
        let current = if holds { jumped_to } else { first_visible.or(jumped_to) }.unwrap_or(last);
        MinimapPosition {
            current,
            has_previous: current > 0,
            has_next: current < last && (holds || self.timeline_away_from_bottom),
        }
    }

    /// Goes to the turn before or after the current one.
    pub fn step_minimap_turn(&mut self, tx: &mut Tx, forward: bool) {
        let at = self.minimap_position();
        let target = match (forward, at.has_previous, at.has_next) {
            (true, _, true) => at.current + 1,
            (false, true, _) => at.current - 1,
            _ => return,
        };
        let mut turns = self
            .active_timeline()
            .iter()
            .filter(|it| matches!(it, TimelineItem::UserMessage { .. }))
            .skip(target);
        if let Some(turn_id) = turns.next().map(|it| it.id().to_owned()) {
            let is_last = turns.next().is_none();
            self.jump_to_minimap_turn(tx, turn_id, is_last);
        }
    }

    pub fn jump_to_minimap_turn(&mut self, tx: &mut Tx, turn_id: String, is_last_turn: bool) {
        *self.scroll_restore_guard.borrow_mut() = None;
        self.pending_scroll_to_bottom_instant = false;
        self.pending_restore_scroll = None;
        self.minimap_active_turn_id = Some(turn_id.clone());
        self.minimap_jumped_at = Some(Instant::now());
        let scroll_key = self.active_timeline_scroll_key();
        if !is_last_turn {
            tx.release_stick_bottom(&scroll_key);
        }
        tx.scroll_key_to(format!("turn/{turn_id}"), MINIMAP_JUMP_TOP);
    }

    pub fn open_files_find(&mut self) {
        if self.selected_file.is_none()
            || self.selected_file_image_key.is_some()
            || self.selected_file_loading
            || self.selected_file_error.is_some()
        {
            return;
        }
        self.files_find.focus();
        self.pending_focus_key = Some("files-find-input".to_owned());
    }

    pub fn close_files_find(&mut self) {
        self.files_find = InlineFind::default();
        if self.pending_focus_key.as_deref() == Some("files-find-input") {
            self.pending_focus_key = None;
        }
    }

    pub fn update_files_find(&mut self) {
        let find = &mut self.files_find;
        if !find.open {
            return;
        }
        let text = if self.file_editing {
            self.file_editor.text.as_str()
        } else {
            &self.selected_file_contents
        };
        let (mut line, mut offset) = (0, 0);
        let prev = find.current;
        find.matches = Fold::default()
            .find(text, &find.query.text)
            .into_iter()
            .map(|range| {
                line += text[offset..range.start]
                    .bytes()
                    .filter(|b| *b == b'\n')
                    .count();
                offset = range.start;
                (line, range)
            })
            .collect();
        find.current = if find.matches.is_empty() {
            0
        } else {
            prev.min(find.matches.len() - 1)
        };
    }

    /// A zero step starts a new search. Subsequent steps reuse the indexed matches.
    pub fn step_files_find(&mut self, delta: isize, tx: &mut Tx) {
        if delta == 0 {
            self.update_files_find();
        }
        if let Some(line) = self.files_find.step(delta) {
            let y = line as f32 * self.file_view_line_px.get() - 96.0;
            self.pending_file_scroll_line = None;
            tx.scroll_to_instant("file-code-scroll", 0.0, y.max(0.0));
        }
    }

    pub fn open_diff_find(&mut self) {
        self.diff_files_menu = None;
        self.diff_find.focus();
        self.pending_focus_key = Some("diff-find-input".to_owned());
    }

    pub fn close_diff_find(&mut self) {
        self.diff_find = InlineFind::default();
        if self.pending_focus_key.as_deref() == Some("diff-find-input") {
            self.pending_focus_key = None;
        }
    }

    pub fn step_diff_find(&mut self, delta: isize, tx: &mut Tx) {
        if delta == 0 {
            self.recompute_diff_find_matches(false);
        }
        if let Some(line) = self.diff_find.step(delta) {
            self.pending_diff_file = None;
            self.diff_state.scroll_to_line(line.file, line.at, tx);
        }
    }

    fn recompute_diff_find_matches(&mut self, keep_current: bool) {
        let find = &mut self.diff_find;
        let prev = find.current;
        find.matches.clear();
        find.by_key.clear();
        find.current = 0;
        if find.query.text.is_empty() {
            return;
        }
        for (file, diff) in self.diff_state.files().iter().enumerate() {
            for line in diff.hunks.iter().flat_map(|h| &h.lines) {
                // Context appears on both sides in Split, but counts only once.
                let at = match (line.new, line.old) {
                    (Some(n), _) => LineRef::new(Side::New, n),
                    (None, Some(n)) => LineRef::new(Side::Old, n),
                    _ => continue,
                };
                let start = find.matches.len();
                let key = DiffLine { file, at };
                for range in Fold::default().find(&line.text, &find.query.text) {
                    find.matches.push((key, range));
                }
                let end = find.matches.len();
                if end > start {
                    find.by_key.insert(key, start..end);
                }
            }
        }
        if keep_current && !find.matches.is_empty() {
            find.current = prev.min(find.matches.len() - 1);
        }
    }

    pub(super) fn reset_panel_searches(&mut self) {
        self.close_files_find();
        self.close_diff_find();
        self.diff_thread = None;
        self.diff_scope = DiffScope::All;
        self.scoped_diffs.clear();
        self.scoped_diff_order.clear();
        self.diff_commits = DiffCommits::default();
        self.diff_files_menu = None;
        self.diff_load = DiffLoad::Settled;
        self.pending_diff_file = None;
        self.pending_diff_note = None;
    }

    /// Defers unified-diff parsing when neither the Diff panel nor the workspace card is visible,
    /// immediately freeing the previous thread's parsed `FileDiff`s on thread switch.
    pub(crate) fn mark_diff_dirty(&mut self) {
        *self.diff_dirty_counts.borrow_mut() = None;
        if self.is_diff_visible() || self.thread_card_shown() {
            self.rebuild_diff_state();
            return;
        }
        let same_thread = self.diff_thread == self.selected_thread;
        if !same_thread || self.selected_thread.is_none() {
            self.reset_panel_searches();
            self.diff_thread = self.selected_thread.clone();
            if !self.diff_state.files().is_empty() {
                self.diff_state.set_files(Vec::new());
            }
        }
        self.diff_dirty = self.selected_thread.is_some();
    }

    pub fn rebuild_diff_state(&mut self) {
        self.diff_dirty = false;
        *self.diff_dirty_counts.borrow_mut() = None;
        let same_thread = self.diff_thread == self.selected_thread;
        if !same_thread || self.selected_thread.is_none() {
            self.reset_panel_searches();
            self.diff_thread = self.selected_thread.clone();
        }
        if self.selected_thread.is_none() {
            self.diff_state.set_files(Vec::new());
            return;
        }
        if !self.is_diff_scope_left(&self.diff_scope) {
            self.close_diff_find();
            self.diff_scope = DiffScope::All;
            self.diff_load = DiffLoad::Settled;
            self.scoped_diffs.clear();
            self.scoped_diff_order.clear();
        }
        let mut files: Vec<FileDiff> = Vec::new();
        let patch = self.active_diff_patch();
        if let Some(raw_patch) = patch
            && !raw_patch.trim().is_empty()
        {
            files = parse_diff(patch_lines(raw_patch));
        }
        // An empty patch means that the repository has no changes left. Without a repository it
        // means nothing, and what the agent said it edited is all there is.
        let is_repo = self.vcs_status.as_ref().is_none_or(|s| s.is_repo);
        let timeline = self.active_timeline();
        // Offline or outside a Git repository, show file changes recorded in this
        // checkpoint's turn. A live Git request must never display a full-thread patch
        // as if it came from one turn.
        let fallback = match self.diff_scope {
            DiffScope::All if patch.is_none() || !is_repo => timeline,
            DiffScope::Turn(n)
                if (patch.is_none() && !self.can_load_scoped_diff())
                    || (!is_repo && files.is_empty()) =>
            {
                let end = timeline
                    .iter()
                    .position(|it| {
                        matches!(it,
                            TimelineItem::Checkpoint { turn_count, .. } if *turn_count == n
                        )
                    })
                    .unwrap_or_default();
                let start = timeline[..end]
                    .iter()
                    .rposition(|it| {
                        matches!(
                            it,
                            TimelineItem::UserMessage { .. } | TimelineItem::Checkpoint { .. }
                        )
                    })
                    .map_or(0, |i| i + 1);
                &timeline[start..end]
            }
            _ => &[],
        };
        let mut missing = Vec::new();
        if files.is_empty() {
            for item in fallback {
                let TimelineItem::FileChange(fc) = item else {
                    continue;
                };
                let (id, file_name, diff_from) = (&fc.id, &fc.file_name, &fc.diff_from);
                let change = self.file_change_of(item);
                if let Some(patch) = change.patch {
                    files.extend(parse_diff(patch));
                } else if !change.is_empty() {
                    files.push(FileDiff::from_texts(
                        file_name,
                        change.old.unwrap_or(""),
                        change.new.unwrap_or(""),
                    ));
                } else if !is_repo
                    && let Some(thread_id) = diff_from
                    && self.item_details.get(id).is_none()
                {
                    missing.push((id.clone(), thread_id.clone()));
                }
            }
        }
        if self.is_diff_visible() {
            self.load_changes_for_diff(missing);
        }
        // Keep Rune's view and its monotonically increasing row revision. Replacing
        // DiffState restarts that revision, reusing old text for the same file/line key.
        let folded: Vec<_> = self
            .diff_state
            .files()
            .iter()
            .enumerate()
            .filter(|(i, _)| same_thread && self.diff_state.collapsed(*i))
            .map(|(_, file)| file.path().to_owned())
            .collect();
        crate::ui::diff_view::trim_diff_word_changes(&mut files);
        let files_changed = self.diff_state.files() != files;
        if files_changed || !files.is_empty() {
            self.diff_state.set_files(files);
        }
        for path in folded {
            if let Some(i) = self.diff_state.file_index(&path) {
                self.diff_state.set_collapsed(i, true);
            }
        }
        self.follow_line_notes();
        if self.diff_find.open && files_changed {
            self.recompute_diff_find_matches(true);
        }
    }

    /// Asks the server for the open thread's changes again. While it answers, a second call only
    /// notes that the answer will be out of date.
    pub fn refresh_active_diff(&mut self) {
        if self.diff_dirty && self.is_diff_visible() {
            self.rebuild_diff_state();
        }
        let live = self.selected_thread.is_some()
            && match &self.diff_scope {
                DiffScope::All => self.connection.is_live() && self.bridge.is_some(),
                // A commit never changes.
                commit @ DiffScope::Commit(_) if self.scoped_diffs.contains_key(commit) => false,
                _ => self.can_load_scoped_diff(),
            };
        self.start_refresh_spin(RefreshTarget::Diff, live);
        let Some(tid) = self.selected_thread.clone() else {
            self.rebuild_diff_state();
            return;
        };
        if self.diff_dirty || self.diff_thread.as_ref() != Some(&tid) || self.active_diff_patch().is_none() {
            self.rebuild_diff_state();
        }
        if !live {
            return;
        }
        if let DiffLoad::Loading { again } = &mut self.diff_load {
            *again = true;
            return;
        }
        let last_turn = self.checkpoint_turns().last().copied().unwrap_or_default();
        let cwd = self.active_workspace_cwd();
        if cwd.is_none() && last_turn == 0 {
            return;
        }
        if self.send_live(ClientCommand::LoadThreadDiff {
            thread_id: tid,
            scope: self.diff_scope.clone(),
            cwd,
            last_turn,
        }) {
            self.diff_load = DiffLoad::Loading { again: false };
        }
    }

    /// Opens the diff at one file, once its changes are loaded.
    pub fn open_diff_of_file(&mut self, path: String) {
        self.diff_files_menu = None;
        if std::mem::take(&mut self.diff_scope) != DiffScope::All {
            self.close_diff_find();
            self.diff_load = DiffLoad::Settled;
            self.rebuild_diff_state();
        }
        self.open_right_panel_diff();
        self.pending_diff_file = Some(path);
    }

    /// Goes to one of the files in the diff on screen. Whether it is there.
    pub fn scroll_diff_to_file(&mut self, path: &str, tx: &mut Tx) -> bool {
        self.diff_files_menu = None;
        let Some(file) = self.diff_file_index(path) else {
            return false;
        };
        self.diff_state.set_collapsed(file, false);
        self.diff_state.scroll_to_file(file, tx);
        true
    }

    /// The changed file at `path`, which an agent may have given in full or from a folder below
    /// the repository's root.
    fn diff_file_index(&self, path: &str) -> Option<usize> {
        if let Some(at) = self.diff_state.file_index(path) {
            return Some(at);
        }
        let clean = path.trim_start_matches("./");
        let in_workspace = self
            .active_workspace_cwd()
            .and_then(|cwd| clean.strip_prefix(cwd.trim_end_matches('/'))?.strip_prefix('/'));
        if let Some(at) = in_workspace.and_then(|path| self.diff_state.file_index(path)) {
            return Some(at);
        }
        let ends_with = |long: &str, short: &str| {
            long.strip_suffix(short).is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
        };
        let mut close = self.diff_state.files().iter().enumerate().filter(|(_, file)| {
            ends_with(file.path(), clean) || ends_with(clean, file.path())
        });
        // Two files of that name could be either one.
        close.next().filter(|_| close.next().is_none()).map(|(at, _)| at)
    }

    /// Opens everything `thread_id` changed, at one file if it is given. A thread in a window of
    /// its own is opened in the main one first, which is where diffs are.
    pub fn open_thread_diff(&mut self, thread_id: Option<&str>, path: Option<String>, tx: &mut Tx) {
        let own_window = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            .map(str::to_owned);
        let elsewhere = own_window.is_some();
        if let Some(tid) = own_window.or_else(|| thread_id.map(str::to_owned))
            && (elsewhere || self.selected_thread.as_ref() != Some(&tid))
            && self.thread_by_id(&tid).is_some_and(|t| !t.is_side_chat())
        {
            self.focus_thread_in_main(&tid, tx);
        }
        match path {
            Some(path) => self.open_diff_of_file(path),
            None => self.open_right_panel_diff(),
        }
        // Scrolling the main window is up to the main window.
        if !elsewhere {
            self.apply_pending_layout_effects(tx);
        }
    }

    /// Puts the message of a thread whose worktree could not be made in a draft that makes
    /// another one. Whether there is a draft to send.
    fn redraft_failed_worktree(&mut self) -> bool {
        let Some(tid) = self.selected_thread.clone() else {
            return false;
        };
        let Some(setup) = self.worktree_setups.get(&tid).filter(|s| s.phase == "failed").cloned()
        else {
            return false;
        };
        if !self.can("orchestration:operate") || self.needs_server_to_send() {
            return false;
        }
        if self.draft_threads.contains(&tid) || self.forked_worktree_pending.contains(&tid) {
            // The server took nothing, so the message is back in the message box already.
            self.worktree_setups.remove(&tid);
            self.request_focus_composer();
            return true;
        }
        let Some(thread) = self.thread_by_id(&tid).cloned() else {
            return false;
        };
        let retained_draft = self.failed_launch_drafts.get(&tid).cloned();
        let message = retained_draft.clone().or_else(|| {
            self.active_timeline().iter().rev().find_map(|item| match item {
                TimelineItem::UserMessage { text, attachments, .. } => Some(MessageDraft {
                    attachments: attachments.clone(),
                    ..MessageDraft::text_only(ComposerKind::Main, text.clone())
                }),
                _ => None,
            })
        });
        let forked_from = thread
            .lineage
            .as_ref()
            .filter(|l| l.relationship_to_parent.as_deref() == Some("fork"))
            .and_then(|l| l.parent_thread_id.clone());
        if let Some(source_thread_id) = forked_from
            && let Some(bridge) = self.bridge.as_ref()
        {
            // A plain thread would start without the conversation this one continues.
            bridge.send(ClientCommand::ForkThread {
                source_thread_id,
                target_thread_id: None,
                title: Some(thread.title),
                select_after: true,
                for_pr: None,
                worktree_on_first_send: true,
                prefill: message.map(|draft| draft.text),
            });
            self.failed_launch_drafts.remove(&tid);
            self.set_notice_banner("Your message goes to a new fork of the same thread. Send it there to try again.");
            return false;
        }
        let Some(project) = self.project_for(&thread.project_id).cloned() else {
            return false;
        };
        let link_pr = thread.active_pull_requests().into_iter().next();
        let Some(draft) = self.create_or_launch_thread(
            project,
            String::new(),
            *thread.model_selection,
            thread.runtime_mode,
            true,
            thread.group.map(|g| *g),
            None,
            None,
            link_pr,
        ) else {
            return false;
        };
        self.failed_launch_drafts.remove(&tid);
        if let Some(base) = setup.base_ref.filter(|base| !base.trim().is_empty()) {
            self.draft_thread_base_ref.insert(draft.clone(), base);
        }
        if let Some(t) = self.thread_by_id_mut(&draft) {
            t.interaction_mode = thread.interaction_mode;
        }
        if let Some(returned) = message {
            self.give_back_message(&draft, returned, String::new());
            self.clear_error_banner();
        }
        self.request_focus_composer();
        true
    }

    /// Leaves a thread whose worktree could not be made for a draft with its message.
    pub fn return_failed_worktree_to_draft(&mut self) {
        if self.redraft_failed_worktree() {
            self.set_notice_banner("Your message is back in the message box.");
        }
    }

    /// Retries a thread's failed worktree setup using the server's `prepared-run.retry` command
    /// when a prepared run exists, falling back to re-submitting a redrafted launch otherwise.
    pub fn retry_failed_worktree(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let Some(setup) = self.worktree_setups.get(&tid).filter(|s| s.phase == "failed").cloned()
        else {
            return;
        };
        if !self.can("orchestration:operate") || self.needs_server_to_send() {
            return;
        }
        let run_id = self
            .thread_by_id(&tid)
            .and_then(|t| t.active_run_id.clone().or_else(|| t.latest_run_id.clone()));
        if self.connection.is_live()
            && !self.draft_threads.contains(&tid)
            && !self.forked_worktree_pending.contains(&tid)
            && let (Some(run_id), Some(bridge)) = (run_id, self.bridge.as_ref())
        {
            bridge.send(ClientCommand::RetryPreparedRun {
                thread_id: tid.clone(),
                run_id: run_id.into_string(),
            });
            bridge.send(ClientCommand::SubscribeWorktreeSetup {
                thread_id: tid.clone(),
            });
            let mut next = setup;
            next.phase = "running".to_owned();
            next.error = None;
            self.worktree_setups.insert(tid, next);
            self.set_notice_banner("Retrying worktree setup…");
            return;
        }
        if self.redraft_failed_worktree() {
            let has_saved_message = self.selected_thread.as_deref().is_some_and(|sel| {
                !self.composer_is_empty() || self.failed_launch_drafts.contains_key(sel)
            });
            if !has_saved_message || !self.submit_composer() {
                self.set_notice_banner("Write a message to start the thread with.");
            }
        }
    }

    /// Lists the active workspace's files unless they are on show already.
    pub fn ensure_workspace_files(&mut self) {
        if self.file_tree.cwd() != self.active_workspace_cwd().as_deref()
            || !self.file_tree.is_listed("")
        {
            self.refresh_workspace_files();
        }
    }

    /// Reads every folder on show again, and the file index the composer's `@` menu searches.
    pub fn refresh_workspace_files(&mut self) {
        let live = self.connection.is_live() && self.bridge.is_some();
        self.start_refresh_spin(RefreshTarget::Files, live);
        let Some(cwd) = self.active_workspace_cwd() else {
            self.finish_refresh_spin(RefreshTarget::Files);
            return;
        };
        self.file_tree.show(&cwd);
        if !self.connection.is_live() {
            #[cfg(any(test, debug_assertions))]
            self.list_demo_folders();
            return;
        }
        for dir in self.file_tree.visible_folders() {
            self.list_workspace_folder(dir);
        }
        self.send_live(ClientCommand::ListProjectEntries {
            cwd: cwd.clone(),
            directory_path: None,
        });
        // If an image file is currently open in the Files viewer, evict its cache entry and
        // reload it so on-disk updates (e.g. re-rendered screenshots) show immediately.
        if let (Some(key), Some(path)) = (
            self.selected_file_image_key.clone(),
            self.selected_file.clone(),
        ) {
            let file_cwd = self.selected_file_cwd.clone().unwrap_or(cwd);
            self.evict_attachment_cache_key(&key);
            self.load_workspace_image_preview(&file_cwd, &path);
        }
    }

    pub fn workspace_file_image_key(env_id: &str, cwd: &str, path: &str) -> String {
        format!("file-img:{env_id}:{cwd}:{path}")
    }

    fn load_workspace_image_preview(&mut self, cwd: &str, path: &str) {
        let cache_key = Self::workspace_file_image_key(&self.environment.environment_id, cwd, path);
        self.selected_file_image_key = Some(cache_key.clone());
        self.selected_file_contents = Rc::from("");
        self.selected_file_read_only = true;
        self.selected_file_truncated = false;
        self.selected_file_highlight_lines = None;
        self.pending_file_scroll_line = None;
        self.file_editing = false;
        self.file_dirty = false;
        if self.attachment_previews.contains_key(&cache_key) {
            self.selected_file_loading = false;
            self.selected_file_error = None;
            return;
        }
        if self.connection.is_live() {
            if self.send_live(ClientCommand::FetchAssetImage {
                cache_key: cache_key.clone(),
                resource: serde_json::json!({
                    "_tag": "draft-workspace-file",
                    "cwd": cwd,
                    "path": path,
                }),
            }) {
                self.selected_file_loading = true;
                self.selected_file_error = None;
                self.requested_asset_previews.insert(cache_key);
            }
        } else {
            self.selected_file_loading = false;
            self.selected_file_error =
                Some("Image preview is not available in offline demo mode.".to_owned());
        }
    }

    fn list_workspace_folder(&mut self, dir: String) {
        if let Some(cwd) = self.file_tree.cwd().map(str::to_owned)
            && self.send_live(ClientCommand::ListProjectEntries {
                cwd,
                directory_path: Some(dir.clone()),
            })
        {
            self.file_tree.set_loading(&dir);
        }
    }

    /// Opens or closes a folder. Opening always lists it again, over what it showed last time.
    pub fn set_workspace_folder_open(&mut self, dir: &str, open: bool) {
        self.file_tree.set_open(dir, open);
        if open {
            self.list_workspace_folder(dir.to_owned());
        }
    }

    /// Fills the tree from the fixture file list, which names files only.
    #[cfg(any(test, debug_assertions))]
    pub(super) fn list_demo_folders(&mut self) {
        let Some(cwd) = self.active_workspace_cwd().filter(|_| !self.file_entries.is_empty())
        else {
            return;
        };
        self.file_tree.show(&cwd);
        let mut entries = self.file_entries.clone();
        for file in &self.file_entries {
            for (at, _) in file.path.match_indices('/') {
                let path = file.path[..at].to_owned();
                if !entries.iter().any(|e| e.path == path) {
                    entries.push(ProjectEntry {
                        path,
                        kind: crate::protocol::ProjectEntryKind::Directory,
                        ignored: None,
                    });
                }
            }
        }
        let dirs = entries.iter().filter(|e| e.kind == "directory").map(|e| e.path.clone());
        for dir in std::iter::once(String::new()).chain(dirs) {
            self.file_tree.listing_loaded(&cwd, &dir, entries.clone());
        }
        if let Some(path) = self.selected_file.clone() {
            self.file_tree.reveal(&path);
        }
    }

    fn open_workspace_file_inner(
        &mut self,
        cwd: Option<String>,
        path: String,
        line_range_1based: Option<(usize, usize)>,
        in_active_workspace: bool,
        reuse_if_loaded: bool,
    ) {
        if in_active_workspace {
            for dir in self.file_tree.reveal(&path) {
                self.list_workspace_folder(dir);
            }
        }
        let highlight = line_range_1based.map(|(start, end)| {
            let s0 = start.saturating_sub(1);
            let e0 = end.saturating_sub(1).max(s0);
            (s0, e0)
        });
        let scroll_line = highlight.map_or(0, |(s0, _)| s0);
        let is_image = crate::protocol::is_previewable_image_path(&path);
        let already_loaded = reuse_if_loaded
            && self.selected_file.as_deref() == Some(path.as_str())
            && (self.bridge.is_none() || self.selected_file_cwd.as_deref() == cwd.as_deref())
            && !self.selected_file_loading
            && self.selected_file_error.is_none()
            && if is_image {
                self.selected_file_image_key
                    .as_deref()
                    .is_some_and(|k| self.attachment_previews.contains_key(k))
            } else {
                !self.selected_file_contents.is_empty()
            };
        if !already_loaded && self.needs_server_to_send() {
            return;
        }
        for dir in self.file_tree.reveal(&path) {
            self.list_workspace_folder(dir);
        }
        self.close_files_find();
        self.set_file_edit_aside();
        self.selected_file_highlight_lines = highlight;
        self.pending_file_scroll_line = Some((path.clone(), scroll_line));
        if already_loaded {
            self.resume_unsaved_file();
            return;
        }

        self.selected_file = Some(path.clone());
        self.selected_file_cwd = cwd.clone();
        self.selected_file_error = None;
        self.selected_file_truncated = false;
        self.selected_file_read_only = !in_active_workspace;
        if is_image {
            if let Some(cwd) = cwd {
                self.load_workspace_image_preview(&cwd, &path);
            } else {
                self.file_editing = false;
                self.file_dirty = false;
                self.selected_file_image_key = None;
                self.selected_file_loading = false;
                self.selected_file_error = Some("No active workspace for image preview.".to_owned());
            }
            return;
        }
        self.selected_file_image_key = None;
        if self.connection.is_live() {
            if let Some(cwd) = cwd
                && self.send_live(ClientCommand::ReadProjectFile {
                    cwd,
                    relative_path: path,
                })
            {
                self.selected_file_contents = Rc::from("");
                self.selected_file_loading = true;
            }
        } else {
            self.selected_file_loading = false;
            #[cfg(any(test, debug_assertions))]
            {
                let body = self
                    .demo_file_contents
                    .get(&path)
                    .or_else(|| {
                        reuse_if_loaded
                            .then(|| {
                                self.demo_file_contents
                                    .iter()
                                    .find(|(k, _)| path.ends_with(k.as_str()))
                                    .map(|(_, v)| v)
                            })
                            .flatten()
                    })
                    .cloned()
                    .unwrap_or_default();
                if reuse_if_loaded
                    && body.is_empty()
                    && !self.demo_file_contents.contains_key(&path)
                {
                    self.selected_file_error =
                        Some("File is not available in offline demo mode.".to_owned());
                }
                self.file_editor = TextEdit::new("");
                self.selected_file_contents = Rc::from(body);
                self.resume_unsaved_file();
            }
        }
    }

    pub fn open_workspace_file(&mut self, path: String) {
        if self.needs_server_to_send() {
            return;
        }
        let cwd = self.active_workspace_cwd();
        self.open_workspace_file_inner(cwd, path, None, true, false);
    }

    pub fn open_workspace_file_at_line(&mut self, path: String, line_1based: usize) {
        let Some(cwd) = self
            .active_workspace_cwd()
            .or_else(|| self.projects.first().map(|p| p.workspace_root.clone()))
        else {
            self.open_workspace_file(path);
            return;
        };
        let line = line_1based.max(1);
        self.open_workspace_file_at(cwd, path, Some((line, line)), true);
    }

    pub fn open_workspace_file_at(
        &mut self,
        cwd: String,
        path: String,
        line_range_1based: Option<(usize, usize)>,
        in_active_workspace: bool,
    ) {
        self.close_files_find();
        self.open_right_panel_files();
        self.open_workspace_file_inner(
            Some(cwd),
            path,
            line_range_1based,
            in_active_workspace,
            true,
        );
    }

    pub fn clear_file_search_results(&mut self) {
        self.file_search_matches.clear();
        self.file_search_done = None;
    }

    /// Empties the Files search and shows the tree again. Whether there was anything to clear.
    pub fn clear_file_search(&mut self) -> bool {
        let had = !self.file_search_query.text.is_empty() || self.showing_file_search();
        let focused = self.file_search_query.focused;
        self.file_search_query = TextEdit::new("");
        self.file_search_query.focused = focused;
        self.clear_file_search_results();
        had
    }

    /// Whether search results stand in for the file tree.
    pub fn showing_file_search(&self) -> bool {
        self.file_search_done.is_some() || !self.file_search_matches.is_empty()
    }

    pub fn run_file_search(&mut self) {
        let query = self.file_search_query.text.trim().to_owned();
        if query.is_empty() {
            self.clear_file_search_results();
            return;
        }
        if self.connection.is_live() {
            if let Some(cwd) = self.active_workspace_cwd() {
                self.send_live(ClientCommand::SearchProjectContents { cwd, query });
            }
        } else {
            #[cfg(any(test, debug_assertions))]
            {
                let q_lower = query.to_ascii_lowercase();
                let mut matches = Vec::new();
                for (path, content) in &self.demo_file_contents {
                    for (idx, line) in content.lines().enumerate() {
                        if line.to_ascii_lowercase().contains(&q_lower) {
                            matches.push(ProjectContentMatch {
                                path: path.clone(),
                                line_number: idx + 1,
                                line_content: line.to_owned(),
                            });
                        }
                    }
                }
                self.file_search_matches = matches;
                self.file_search_done = Some(query);
            }
        }
    }

    pub fn resume_workflow(&mut self, run_id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::ResumeWorkflow(run_id));
        } else if let Some(run) = self.workflows.runs.iter_mut().find(|r| r.run_id == run_id) {
            run.status = "running".to_owned();
            self.notice_banner = Some("Workflow resumed (Demo)".to_owned());
        }
    }

    pub fn cancel_workflow(&mut self, run_id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::CancelWorkflow(run_id));
        } else if let Some(run) = self.workflows.runs.iter_mut().find(|r| r.run_id == run_id) {
            run.status = "cancelled".to_owned();
            self.notice_banner = Some("Workflow cancelled (Demo)".to_owned());
        }
    }

    pub fn toggle_scheduled_task(&mut self, id: String, enabled: bool) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::ToggleScheduledTask { id, enabled });
        } else if let Some(t) = self.scheduled_tasks.iter_mut().find(|t| t.id == id) {
            t.enabled = enabled;
        }
    }

    pub fn delete_scheduled_task(&mut self, id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::DeleteScheduledTask(id));
        } else {
            self.scheduled_tasks.retain(|t| t.id != id);
            self.master_feed.bump();
        }
    }
}

/// Fast zero-allocation count of added/removed lines in a unified diff patch for toolbar badges
/// when `diff_state` parsing is deferred while the Diff panel is hidden.
fn count_patch_line_totals(raw_patch: &str) -> (usize, usize) {
    let mut in_hunk = false;
    let mut ins = 0usize;
    let mut del = 0usize;
    for line in patch_lines(raw_patch).lines() {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if line.starts_with("diff --git ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
        {
            in_hunk = false;
        } else if in_hunk {
            if line.starts_with('+') {
                ins += 1;
            } else if line.starts_with('-') {
                del += 1;
            }
        }
    }
    (ins, del)
}

fn demo_wrapped_history() -> crate::protocol::WrappedHistory {
    use crate::protocol::{
        WrappedHistory, WrappedModel, WrappedPrompt, WrappedSpend, WrappedSpendItem, WrappedTask,
    };
    let day0 = 1_796_083_200_000u64; // 2026-12-01T00:00:00Z
    let day_ms = 86_400_000u64;
    WrappedHistory {
        threads: vec!["t1".into(), "t2".into(), "t3".into(), "t4".into()],
        models: vec![
            WrappedModel {
                name: "claude-opus-5-6".into(),
                family: "claude".into(),
            },
            WrappedModel {
                name: "gpt-6.3-astra".into(),
                family: "codex".into(),
            },
            WrappedModel {
                name: "gemini-4-neon".into(),
                family: "gemini".into(),
            },
        ],
        prompts: vec![
            WrappedPrompt { t: 0, at: day0 + 3_600_000, f: "claude".into(), m: Some(0), phone: None, untyped: None },
            WrappedPrompt { t: 0, at: day0 + 7_200_000, f: "claude".into(), m: Some(0), phone: None, untyped: None },
            WrappedPrompt { t: 1, at: day0 + day_ms + 3_600_000, f: "codex".into(), m: Some(1), phone: Some(1), untyped: None },
            WrappedPrompt { t: 2, at: day0 + 2 * day_ms + 3_600_000, f: "gemini".into(), m: Some(2), phone: None, untyped: None },
            WrappedPrompt { t: 3, at: day0 + 2 * day_ms + 9_000_000, f: "claude".into(), m: Some(0), phone: None, untyped: None },
        ],
        settled: vec![(0, day0 + 10_000_000), (1, day0 + day_ms + 10_000_000)],
        turns: vec![
            (0, day0 + 3_600_000, day0 + 3_600_000 + 240_000),
            (1, day0 + day_ms + 3_600_000, day0 + day_ms + 3_600_000 + 510_000),
            (2, day0 + 2 * day_ms + 3_600_000, day0 + 2 * day_ms + 3_600_000 + 420_000),
        ],
        tasks: vec![WrappedTask {
            t: 0,
            at: day0 + 5_000_000,
            from: Some(0),
            to: Some(1),
        }],
        spend: Some(WrappedSpend {
            since: day0,
            items: vec![
                WrappedSpendItem { t: 0, m: Some(0), d: Some("claude".into()), usd: 14.25 },
                WrappedSpendItem { t: 1, m: Some(1), d: Some("codex".into()), usd: 9.80 },
                WrappedSpendItem { t: 2, m: Some(2), d: Some("gemini".into()), usd: 6.40 },
            ],
            by_day: Some(vec![
                (0, day0, 14.25),
                (1, day0 + day_ms, 9.80),
                (2, day0 + 2 * day_ms, 6.40),
            ]),
        }),
    }
}

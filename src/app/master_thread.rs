#![forbid(unsafe_code)]

//! Window-global Master Thread orchestrator: bottom-left Option C website-style chatbox
//! (`⌘.` / `⌘0`), `@`-attached context threads, hidden workspace context injection, and
//! floating Master HUD window.

use std::cell::Cell;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use rune::{Key, KeyEvent, TextEdit, Tx};
use uuid::Uuid;

use super::customize::Words;
use super::threads::OptimisticThreadSpec;
use super::types::{
    ComposerAttachment, ComposerAttachmentStatus, ComposerMenuAction, ComposerMenuItem,
    ComposerTrigger, ComposerTriggerKind, contains_ignore_ascii_case, step_selection,
};
use super::{ActiveModal, AppState, WorkspaceTab};
use crate::client::{ClientCommand, ComposerKind, MessageDraft, QueueChange};
use crate::custom::fences::{
    CONTEXT_CLOSE, CONTEXT_OPEN, MASTER_CONTEXT_CLOSE, MASTER_CONTEXT_OPEN,
};
use crate::protocol::{
    ChatAttachmentSummary, ModelSelection, ProjectShell, QueuedRunItem, ServerProvider,
    ThreadShell, now_iso8601_utc, pick_initial_thread, single_line_title,
};

pub const MASTER_INPUT_KEY: &str = "master-chatbox-input";
pub const MASTER_POPOUT_INPUT_KEY: &str = "master-popout-input";
pub const MASTER_SCROLL_KEY: &str = "master-scroll";
pub const MASTER_POPOUT_SCROLL_KEY: &str = "popout-scroll/master";
pub const MASTER_ATTACHMENT_TARGET: &str = "__master__";
pub const MASTER_MODEL_TARGET: &str = "__master__";
pub const MASTER_COMMAND_LIST_KEY: &str = "master-command-list";
pub const MASTER_CHATBOX_DEFAULT_W: f32 = 400.0;
pub const MASTER_CHATBOX_DEFAULT_H: f32 = 520.0;
pub const MASTER_CHATBOX_MIN_W: f32 = 320.0;
pub const MASTER_CHATBOX_MAX_W: f32 = 820.0;
pub const MASTER_CHATBOX_MIN_H: f32 = 320.0;
pub const MASTER_CHATBOX_MAX_H: f32 = 860.0;

const MASTER_SCRATCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONTEXT_THREADS_SUMMARY: usize = 24;

/// Returns `true` strictly when `tx` belongs to a secondary thread popout window
/// (`popout:<thread_id>`). The primary app window uses the key `"main"`, so callers must NEVER
/// treat `tx.window_key().is_some()` as "in a popout".
pub fn in_popout_window(tx: &Tx) -> bool {
    tx.window_key().is_some_and(|k| {
        crate::ui::popout::is_master_popout_key(k)
            || crate::ui::popout::thread_id_from_window_key(k).is_some()
    })
}

pub(super) struct PendingMasterLaunch {
    pub request_id: String,
    pub env_key: String,
    pub generation: u64,
    pub project_id: Option<String>,
    pub prompt: String,
    pub attachments: Vec<ChatAttachmentSummary>,
    pub context_threads: Vec<(String, String, String)>,
    pub deadline: Instant,
}

pub struct MasterThreadState {
    pub open: bool,
    pub expanded: bool,
    pub resizing: bool,
    pub input: TextEdit,
    /// File and image attachments staged in the Master composer.
    pub attachments: Vec<ComposerAttachment>,
    pub drop_hover: bool,
    /// Pre-launch model, interaction mode (`"default"` / `"plan"`), and runtime permissions so
    /// controls work identically even before the first Master message is sent.
    pub pending_model_selection: Option<ModelSelection>,
    pub pending_interaction_mode: String,
    pub pending_runtime_mode: Option<String>,
    /// `(environment_id, thread_id, title)` threads attached via `@ Thread` or `+ Current`.
    pub attached_threads: Vec<(String, String, String)>,
    pub mention_open: bool,
    pub mention_selected: usize,
    pub menu_index: usize,
    pub menu_dismissed_text: Option<String>,
    pub picked_command: Option<(String, bool)>,
    pub prompt_history: Vec<String>,
    pub prompt_history_cursor: Option<usize>,
    pub prompt_history_saved_draft: String,
    pub switch_menu_open: bool,
    pub away_from_bottom: bool,
    pub pending_scroll_bottom: bool,
    /// Monotonic binding generation bumped on bind/unbind/launch so stale async completions can
    /// never clobber a newer Master binding.
    pub(super) binding_gen: u64,
    /// Last rendered width & height of the floating Master chatbox.
    pub chatbox_w: Cell<f32>,
    pub chatbox_h: Cell<f32>,
    /// Live maximum width & height fitting inside the main window, used to clamp drag-resize.
    pub max_fit_w: Cell<f32>,
    pub max_fit_h: Cell<f32>,
    pub(super) pending_launch: Option<PendingMasterLaunch>,
}

impl Default for MasterThreadState {
    fn default() -> Self {
        Self {
            open: false,
            expanded: false,
            resizing: false,
            input: crate::composer_md::new_edit(""),
            attachments: Vec::new(),
            drop_hover: false,
            pending_model_selection: None,
            pending_interaction_mode: "default".to_owned(),
            pending_runtime_mode: None,
            attached_threads: Vec::new(),
            mention_open: false,
            mention_selected: 0,
            menu_index: 0,
            menu_dismissed_text: None,
            picked_command: None,
            prompt_history: Vec::new(),
            prompt_history_cursor: None,
            prompt_history_saved_draft: String::new(),
            switch_menu_open: false,
            away_from_bottom: false,
            pending_scroll_bottom: false,
            binding_gen: 0,
            chatbox_w: Cell::new(MASTER_CHATBOX_DEFAULT_W),
            chatbox_h: Cell::new(MASTER_CHATBOX_DEFAULT_H),
            max_fit_w: Cell::new(MASTER_CHATBOX_MAX_W),
            max_fit_h: Cell::new(MASTER_CHATBOX_MAX_H),
            pending_launch: None,
        }
    }
}

/// Extracts a trailing `@query` token at the end of `text` if present and separated by whitespace
/// (or start of text), returning `(byte_start_of_at, query)`.
/// Leading whitespace right after `@` (e.g. `"hi @ "`) closes the trigger instead of hijacking Enter.
pub(crate) fn trailing_at_query(text: &str) -> Option<(usize, &str)> {
    let at = text.rfind('@')?;
    if at > 0 && !text[..at].ends_with(char::is_whitespace) {
        return None;
    }
    let query = &text[at + 1..];
    if query.starts_with(char::is_whitespace) || query.contains('\n') || query.len() > 48 {
        return None;
    }
    Some((at, query))
}

/// Caret-aware `@query` extraction for the Master composer, returning `(at_byte, caret_byte, query)`.
fn master_at_query(edit: &TextEdit) -> Option<(usize, usize, &str)> {
    let text = edit.text.as_str();
    let mut caret = edit.focus.min(text.len());
    while caret > 0 && !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let (at, query) = trailing_at_query(&text[..caret])?;
    Some((at, caret, query))
}

/// Strips newlines and any internal context fence tags from metadata interpolated into
/// `<r3_master_context>` so a thread title or branch name can never break `strip_context`.
fn sanitize_master_meta(raw: &str) -> String {
    let mut out = raw.replace(['\r', '\n'], " ");
    for tag in [
        MASTER_CONTEXT_OPEN,
        MASTER_CONTEXT_CLOSE,
        CONTEXT_OPEN,
        CONTEXT_CLOSE,
    ] {
        if out.contains(tag) {
            out = out.replace(tag, "");
        }
    }
    out.trim().to_owned()
}

impl AppState {
    fn master_env_key(&self) -> String {
        let env = self.environment.environment_id.trim();
        if env.is_empty() { "local".to_owned() } else { env.to_owned() }
    }

    /// Designated Master Thread ID for the connected environment, if that thread exists and is not
    /// a failed/unbound local draft. O(1) via `thread_by_id`.
    pub fn master_thread_id(&self) -> Option<&str> {
        let key = self.master_env_key();
        let id = self.persisted.master_threads.get(&key)?.as_str();
        let thr = self.thread_by_id(id)?;
        if thr.deleted_at.is_some() {
            return None;
        }
        if self.draft_threads.contains(&thr.id) && !self.in_flight_launches.contains_key(&thr.id) {
            return None;
        }
        Some(thr.id.as_str())
    }

    pub fn master_thread(&self) -> Option<&ThreadShell> {
        let id = self.master_thread_id()?;
        self.thread_by_id(id)
    }

    pub fn is_master_thread(&self, thread_id: &str) -> bool {
        self.master_thread_id() == Some(thread_id)
    }

    pub fn is_master_model_picker_target(&self, tid: &str) -> bool {
        tid == MASTER_MODEL_TARGET || self.is_master_thread(tid)
    }

    pub fn master_model_picker_key(&self) -> &str {
        self.master_thread_id().unwrap_or(MASTER_MODEL_TARGET)
    }

    pub fn is_master_model_picker_open(&self) -> bool {
        self.side_chat_model_picker_thread
            .as_deref()
            .is_some_and(|tid| self.is_master_model_picker_target(tid))
    }

    pub(super) fn close_master_model_picker_if_open(&mut self) {
        if self.is_master_model_picker_open() {
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            self.model_picker_permissions_open = false;
        }
    }

    fn master_default_project(&self) -> Option<&ProjectShell> {
        self.projects
            .iter()
            .find(|p| p.archived_at.is_none() && self.is_project_scratch(p))
            .or_else(|| self.draft_project(None))
    }

    pub fn master_model_selection(&self) -> ModelSelection {
        if let Some(thr) = self.master_thread() {
            return (*thr.model_selection).clone();
        }
        if let Some(sel) = self.master.pending_model_selection.as_ref() {
            return sel.clone();
        }
        if let Some(proj) = self.master_default_project() {
            return self.preferred_new_thread_model(proj);
        }
        let base = self
            .persisted
            .last_model_selection
            .clone()
            .filter(|m| !m.model.trim().is_empty())
            .or_else(|| {
                self.active_thread()
                    .map(|t| (*t.model_selection).clone())
                    .filter(|m| !m.model.trim().is_empty())
            })
            .or_else(|| self.available_models().into_iter().next().map(|(_, sel)| sel))
            .unwrap_or_else(|| ModelSelection::new("claude-code", "claude-sonnet-4-6"));
        self.resolve_sticky_model_selection(base, None)
    }

    pub fn master_interaction_mode(&self) -> &str {
        self.master_thread()
            .map(|t| t.interaction_mode.as_str())
            .unwrap_or(self.master.pending_interaction_mode.as_str())
    }

    pub fn master_runtime_mode(&self) -> &str {
        self.master_thread()
            .map(|t| t.runtime_mode.as_str())
            .or(self.master.pending_runtime_mode.as_deref())
            .unwrap_or(self.new_thread_runtime_mode.as_str())
    }

    /// Lightweight synthetic thread shell used by `model_button` and `side_chat_model_picker_popover`
    /// when Master has not yet launched its first thread so all model, effort, speed, Plan/Build,
    /// and permissions controls work before the first message.
    pub fn master_synthetic_shell(&self) -> ThreadShell {
        ThreadShell {
            id: MASTER_MODEL_TARGET.to_owned(),
            title: "Master".to_owned(),
            model_selection: Box::new(self.master_model_selection()),
            runtime_mode: self.master_runtime_mode().to_owned(),
            interaction_mode: self.master_interaction_mode().to_owned(),
            ..ThreadShell::default()
        }
    }

    pub(super) fn master_composer_provider(&self) -> Option<&ServerProvider> {
        let sel = self.master_model_selection();
        let label = sel.provider_label();
        self.providers
            .iter()
            .find(|p| p.instance_id == label)
            .or_else(|| self.providers.iter().find(|p| p.driver == label))
            .or_else(|| self.active_composer_provider())
            .or_else(|| self.providers.iter().find(|p| p.is_usable()))
    }

    pub(super) fn master_composer_cwd(&self) -> Option<&str> {
        if let Some(thr) = self.master_thread() {
            if let Some(wt) = thr.worktree_path.as_deref().filter(|s| !s.trim().is_empty()) {
                return Some(wt);
            }
            if let Some(root) = self
                .project_for(&thr.project_id)
                .map(|p| p.workspace_root.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                return Some(root);
            }
        }
        self.active_composer_cwd()
            .or_else(|| {
                self.master_default_project()
                    .map(|p| p.workspace_root.as_str())
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                self.scratch_workspace_root
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
            })
    }

    /// Whether `thread_id` is the bound Master Thread on environment `env_id` (used to keep other
    /// connected servers' Master threads out of cross-server listings and badge counts).
    pub fn is_master_on(&self, env_id: &str, thread_id: &str) -> bool {
        let key = env_id.trim();
        let key = if key.is_empty() { "local" } else { key };
        self.persisted
            .master_threads
            .get(key)
            .is_some_and(|id| id == thread_id)
    }

    /// Whether the detached Floating Master HUD window is currently open.
    pub fn is_master_popout_open(&self) -> bool {
        self.master_popout
            .as_ref()
            .is_some_and(|h| !h.is_closed())
    }

    /// Closes the detached Floating Master HUD window if open.
    pub(super) fn close_master_popout(&mut self) {
        if let Some(handle) = self.master_popout.take()
            && !handle.is_closed()
        {
            handle.close();
        }
        self.master_popout_focused = false;
    }

    /// Whether the floating Master chatbox is currently open in the main window.
    /// Enforces the single active Master surface invariant: never mounts alongside Master open in
    /// the main workspace or in a detached floating HUD window.
    pub fn is_master_chatbox_visible(&self) -> bool {
        if self.needs_connection() || !self.master.open || self.is_master_popout_open() {
            return false;
        }
        if let Some(mid) = self.master_thread_id()
            && self.selected_thread.as_deref() == Some(mid)
        {
            return false;
        }
        true
    }

    pub fn is_master_expanded(&self) -> bool {
        self.is_master_chatbox_visible() && self.master.expanded
    }

    pub fn is_master_surface_visible(&self) -> bool {
        self.is_master_chatbox_visible()
    }

    pub fn master_chatbox_preferred_size(&self) -> (f32, f32) {
        let (w, h) = self
            .persisted
            .master_chatbox_size
            .unwrap_or((MASTER_CHATBOX_DEFAULT_W, MASTER_CHATBOX_DEFAULT_H));
        (
            w.clamp(MASTER_CHATBOX_MIN_W, MASTER_CHATBOX_MAX_W),
            h.clamp(MASTER_CHATBOX_MIN_H, MASTER_CHATBOX_MAX_H),
        )
    }

    pub fn resize_master_chatbox(&mut self, w: f32, h: f32) {
        self.master.expanded = false;
        let max_w = self.master.max_fit_w.get().clamp(MASTER_CHATBOX_MIN_W, MASTER_CHATBOX_MAX_W);
        let max_h = self.master.max_fit_h.get().clamp(MASTER_CHATBOX_MIN_H, MASTER_CHATBOX_MAX_H);
        let next_w = w.round().clamp(MASTER_CHATBOX_MIN_W, max_w);
        let next_h = h.round().clamp(MASTER_CHATBOX_MIN_H, max_h);
        self.persisted.master_chatbox_size = Some((next_w, next_h));
    }

    pub fn reset_master_chatbox_size(&mut self) {
        self.master.expanded = false;
        self.persisted.master_chatbox_size = None;
        self.save_persisted();
    }

    pub fn toggle_master_expanded(&mut self) {
        self.master.expanded = !self.master.expanded;
        self.master.switch_menu_open = false;
        self.master.mention_open = false;
    }

    pub fn is_master_launching(&self) -> bool {
        self.master.pending_launch.is_some()
    }

    pub fn is_master_busy(&self) -> bool {
        self.master.pending_launch.is_some()
            || self.master_thread().is_some_and(ThreadShell::is_busy)
    }

    pub fn has_unseen_master(&self) -> bool {
        let Some(thr) = self.master_thread() else {
            return false;
        };
        if self.is_master_surface_visible()
            || self.master_popout_focused
            || self.selected_thread.as_deref() == Some(thr.id.as_str())
            || self.focused_popout_windows.contains(&thr.id)
        {
            return false;
        }
        self.is_thread_unread(thr)
    }

    /// Closes any open popout window handle for `thread_id` and clears its focus tracking.
    pub(super) fn close_popout_handle(&mut self, thread_id: &str) {
        if let Some(handle) = self.popout_threads.remove(thread_id)
            && !handle.is_closed()
        {
            handle.close();
        }
        self.focused_popout_windows.remove(thread_id);
    }

    /// Closes any right-panel Side Chat surface bound to `thread_id` so Master never shares keys
    /// or model-picker controls with a Side Chat tab.
    #[cfg(test)]
    fn close_side_chat_surfaces_for(&mut self, thread_id: &str) {
        for panel in self.right_panel_by_thread.values_mut() {
            let before = panel.surfaces.len();
            panel.surfaces.retain(|sf| {
                !matches!(
                    &sf.kind,
                    super::RightPanelSurfaceKind::SideChat { thread_id: tid, .. } if tid == thread_id
                )
            });
            if panel.surfaces.len() != before {
                if panel.active_surface_id.as_deref().is_some_and(|aid| {
                    !panel.surfaces.iter().any(|sf| sf.id == aid)
                }) {
                    panel.active_surface_id = panel.surfaces.first().map(|sf| sf.id.clone());
                }
                if panel.surfaces.is_empty() {
                    panel.is_open = false;
                }
            }
        }
    }

    /// Keeps the Master Thread's timeline hydrated & live-subscribed whenever its chatbox opens.
    pub(super) fn ensure_master_subscribed(&mut self) {
        let Some(tid) = self.master_thread_id().map(str::to_owned) else {
            return;
        };
        self.subscribe_side_thread(&tid, false);
        self.mark_thread_visited(&tid);
    }

    pub fn toggle_master_chatbox(&mut self) {
        self.clear_active_tooltip();
        if self.needs_connection() {
            self.open_modal(ActiveModal::Connect);
            return;
        }
        // If Master is currently floating in a detached HUD, bring it cleanly back to the chatbox
        // (preserving expanded state) so two Master surfaces are never active at the same time.
        if self.is_master_popout_open() {
            self.close_master_popout();
            self.master.open = true;
            self.master.mention_open = false;
            self.master.switch_menu_open = false;
            self.ensure_master_subscribed();
            self.master.input.focused = true;
            self.pending_focus_key = Some(MASTER_INPUT_KEY.to_owned());
            self.master.pending_scroll_bottom = true;
            return;
        }

        let opening = !self.master.open;
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
        if opening {
            // If Master is open as the main canvas thread, step main selection to another thread
            // before opening the chatbox; if it's the only thread, focus the main composer instead.
            if let Some(mid) = self.master_thread_id().map(str::to_owned)
                && self.selected_thread.as_deref() == Some(mid.as_str())
            {
                let others: Vec<_> = self
                    .threads
                    .iter()
                    .filter(|t| t.id != mid)
                    .cloned()
                    .collect();
                if let Some(next_id) = pick_initial_thread(&others).map(|t| t.id.clone()) {
                    self.select_thread(next_id);
                } else {
                    self.master.open = false;
                    self.request_focus_composer();
                    return;
                }
            }
            self.master.open = true;
            self.ensure_master_subscribed();
            self.master.input.focused = true;
            self.pending_focus_key = Some(MASTER_INPUT_KEY.to_owned());
            self.master.pending_scroll_bottom = true;
        } else {
            // Preserve `self.master.expanded` so retoggling re-opens at the expanded size.
            if self.dictating_master() {
                self.stop_dictation();
            }
            self.master.open = false;
            self.master.input.focused = false;
            self.close_master_model_picker_if_open();
            if self.is_chat_composer_on_screen() {
                self.request_focus_composer();
            }
        }
    }

    pub fn open_master_chatbox(&mut self) {
        if !self.is_master_chatbox_visible() {
            self.master.open = false;
            self.toggle_master_chatbox();
        } else {
            self.ensure_master_subscribed();
            self.master.input.focused = true;
            self.pending_focus_key = Some(MASTER_INPUT_KEY.to_owned());
        }
    }

    pub fn close_master_chatbox(&mut self) {
        if self.master.open {
            self.toggle_master_chatbox();
        }
    }

    /// Opens (or focuses) the detached Floating Master HUD window (`popout:master`).
    /// Works immediately even before the first Master message has been sent.
    pub fn pop_out_master_thread(&mut self, tx: &mut Tx) {
        if self.needs_connection() {
            self.open_modal(ActiveModal::Connect);
            return;
        }
        self.clear_active_tooltip();
        self.master.open = false;
        self.master.input.focused = false;
        self.master.switch_menu_open = false;
        self.master.mention_open = false;
        self.close_master_model_picker_if_open();

        if let Some(handle) = self.master_popout.as_ref() {
            if !handle.is_closed() {
                handle.raise();
                tx.focus_window(crate::ui::popout::MASTER_POPOUT_KEY);
                return;
            }
            self.master_popout = None;
        }

        let spec = rune::SharedWindowSpec::new(
            crate::ui::popout::MASTER_POPOUT_KEY,
            "Master — r3",
            (760.0, 680.0),
            crate::ui::popout::popout_thread_view,
        )
        .min_size((480.0, 420.0))
        .ambient_fps(60.0)
        .unfocused_fps(15.0)
        .chrome(super::POPOUT_WINDOW_CHROME)
        .on_key(crate::ui::popout::handle_popout_key)
        .on_focus(|s, focused, tx| s.handle_popout_focus(focused, tx))
        .on_close(|s, tx| s.handle_popout_closed(tx));

        let handle = tx.open_shared_window(spec);
        self.master_popout = Some(handle);
        if let Some(tid) = self.master_thread_id().map(str::to_owned) {
            self.subscribe_side_thread(&tid, false);
            self.mark_thread_opened(&tid);
        }
        self.sync_dock_badge();
    }

    /// Docks the floating Master HUD back into the main window's bottom-left chatbox (preserving
    /// its expanded size) and closes the floating window cleanly without draining main-window
    /// layout effects into the popout.
    pub fn dock_master_from_popout(&mut self, tx: &mut Tx) {
        self.master_popout = None;
        self.master_popout_focused = false;
        self.master.open = false;
        self.open_master_chatbox();
        self.master.pending_scroll_bottom = true;
        tx.focus_window("main");
        if in_popout_window(tx) {
            tx.close_window();
        }
        self.window_focused = true;
        self.sync_dock_badge();
    }

    /// Opens the bound Master Thread directly in the main workspace canvas.
    /// NEVER closes the primary `"main"` window — only closes a secondary popout window.
    pub fn open_master_in_main(&mut self, tx: &mut Tx) {
        let Some(tid) = self.master_thread_id().map(str::to_owned) else {
            return;
        };
        let from_popout = in_popout_window(tx);
        self.clear_active_tooltip();
        self.master.open = false;
        self.master.input.focused = false;
        self.master.switch_menu_open = false;
        self.master.mention_open = false;
        if !from_popout {
            self.close_master_popout();
            self.close_popout_handle(&tid);
        }
        self.select_thread(tid);
        if from_popout {
            tx.focus_window("main");
            tx.close_window();
            self.window_focused = true;
        } else {
            self.apply_pending_layout_effects(tx);
        }
    }

    /// Restores an unsent Master prompt, file attachments, and attached threads above any newer
    /// text already in the Master composer so nothing typed while waiting is ever overwritten.
    pub(super) fn restore_master_prompt_and_attachments(
        &mut self,
        prompt: String,
        attachments: Vec<ChatAttachmentSummary>,
        context_threads: Vec<(String, String, String)>,
    ) {
        let below = crate::composer_md::to_markdown(&self.master.input);
        let focused = self.master.input.focused;
        let merged = if prompt.trim().is_empty() {
            below
        } else if below.trim().is_empty() {
            prompt
        } else {
            format!("{prompt}\n\n{below}")
        };
        self.master.input = crate::composer_md::new_edit(&merged);
        self.master.input.focused = focused;
        if !attachments.is_empty() {
            let restored = self.uploaded_attachments(&attachments);
            self.master.attachments.splice(..0, restored);
        }
        for ctx in context_threads {
            if !self.master.attached_threads.iter().any(|(_, id, _)| *id == ctx.1) {
                self.master.attached_threads.push(ctx);
            }
        }
    }

    #[cfg(test)]
    pub fn set_master_thread(&mut self, thread_id: String) {
        if self.thread_by_id(&thread_id).is_none() || self.draft_threads.contains(&thread_id) {
            return;
        }
        if let Some(pending) = self.master.pending_launch.take() {
            self.restore_master_prompt_and_attachments(
                pending.prompt,
                pending.attachments,
                pending.context_threads,
            );
        }
        let key = self.master_env_key();
        if let Some(old_id) = self.persisted.master_threads.get(&key).cloned()
            && old_id != thread_id
        {
            self.close_popout_handle(&old_id);
        }
        self.close_side_chat_surfaces_for(&thread_id);
        self.master.binding_gen = self.master.binding_gen.wrapping_add(1);
        self.persisted.master_threads.insert(key, thread_id.clone());
        self.save_persisted();
        self.master.switch_menu_open = false;
        self.master.away_from_bottom = false;
        self.master.pending_scroll_bottom = true;
        self.master.attached_threads.retain(|(_, tid, _)| tid != &thread_id);
        self.dock_badge_cache_key = None;
        self.sync_dock_badge();
        if self.selected_thread.as_deref() != Some(thread_id.as_str()) {
            self.ensure_master_subscribed();
        }
    }

    fn unbind_master_thread_inner(&mut self) {
        let key = self.master_env_key();
        if let Some(old_id) = self.persisted.master_threads.remove(&key) {
            self.close_popout_handle(&old_id);
            let kept_in_main = self.selected_thread.as_deref() == Some(old_id.as_str());
            let kept_in_rp = self.right_panel_by_thread.values().any(|st| {
                st.surfaces.iter().any(|sf| {
                    matches!(
                        &sf.kind,
                        super::RightPanelSurfaceKind::SideChat { thread_id, .. }
                            | super::RightPanelSurfaceKind::Subagent { thread_id, .. }
                            if thread_id == &old_id
                    )
                })
            });
            if !kept_in_main && !kept_in_rp {
                self.send_live(ClientCommand::UnsubscribeSideThread(old_id));
            }
        }
        self.master.binding_gen = self.master.binding_gen.wrapping_add(1);
        self.save_persisted();
        self.master.switch_menu_open = false;
        self.master.away_from_bottom = false;
        self.close_master_model_picker_if_open();
        self.dock_badge_cache_key = None;
        self.sync_dock_badge();
    }

    pub fn start_fresh_master_thread(&mut self) {
        if let Some(pending) = self.master.pending_launch.take() {
            self.restore_master_prompt_and_attachments(
                pending.prompt,
                pending.attachments,
                pending.context_threads,
            );
        }
        self.unbind_master_thread_inner();
        self.set_notice_banner("Next Master message will start a fresh Master Thread.");
    }

    /// `/clear` in Master: unbinds the current Master thread cleanly, cancels any pending launch
    /// without restoring old text, clears the Master composer input, attachments, attached thread
    /// chips, and open popovers, immediately bringing back the recommended starter actions.
    pub fn clear_master_thread(&mut self) {
        if self.dictating_master() {
            self.stop_dictation();
        }
        self.master.pending_launch = None;
        self.unbind_master_thread_inner();

        let prev_attachments = std::mem::take(&mut self.master.attachments);
        for removed in prev_attachments {
            self.evict_attachment_cache_key(&removed.local_id);
            if let ComposerAttachmentStatus::Ready(server_id) = removed.status {
                self.evict_attachment_cache_key(&server_id);
                self.send_live(ClientCommand::DeletePendingAttachment(server_id));
            }
        }
        self.master.drop_hover = false;
        self.master.attached_threads.clear();
        self.master.input = crate::composer_md::new_edit("");
        self.master.input.focused = true;
        self.master.mention_open = false;
        self.master.mention_selected = 0;
        self.master.switch_menu_open = false;
        self.master.menu_index = 0;
        self.master.menu_dismissed_text = None;
        self.master.picked_command = None;
        self.master.prompt_history_cursor = None;
        self.master.prompt_history_saved_draft.clear();
        self.clear_error_banner();
    }

    pub fn start_fresh_master_thread_tx(&mut self, _tx: &mut Tx) {
        // Because the floating HUD lives on the stable `popout:master` window key, resetting
        // seamlessly shows the fresh starter view right in place (no forced window close).
        self.start_fresh_master_thread();
    }

    pub fn toggle_master_switch_menu(&mut self) {
        self.master.switch_menu_open = !self.master.switch_menu_open;
        if self.master.switch_menu_open {
            self.master.mention_open = false;
            self.close_master_model_picker_if_open();
        }
    }

    pub fn toggle_master_model_picker(&mut self) {
        if !self.can("orchestration:operate") {
            return;
        }
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
        let key = self.master_model_picker_key().to_owned();
        self.toggle_side_chat_model_picker(&key);
    }

    pub fn set_master_interaction_mode(&mut self, mode: &str) {
        if !self.can("orchestration:operate") {
            return;
        }
        let key = self.master_model_picker_key().to_owned();
        self.set_thread_interaction_mode(&key, mode);
    }

    pub fn toggle_master_interaction_mode(&mut self) {
        if !self.can("orchestration:operate") {
            return;
        }
        let key = self.master_model_picker_key().to_owned();
        self.toggle_thread_interaction_mode(&key);
    }

    pub fn interrupt_master_thread(&mut self) {
        if !self.can("orchestration:operate") {
            return;
        }
        if let Some(pending) = self.master.pending_launch.take() {
            self.restore_master_prompt_and_attachments(
                pending.prompt,
                pending.attachments,
                pending.context_threads,
            );
            self.set_notice_banner("Cancelled starting Master Thread.");
            return;
        }
        if let Some(tid) = self.master_thread_id().map(str::to_owned) {
            self.stop_thread_by_id(&tid);
        }
    }

    pub fn master_input_key_for(&self, tx: &Tx) -> &'static str {
        if in_popout_window(tx) {
            MASTER_POPOUT_INPUT_KEY
        } else {
            MASTER_INPUT_KEY
        }
    }

    pub fn prefill_master_prompt(&mut self, prompt: &str, open_mentions: bool, tx: &mut Tx) {
        self.master.input = crate::composer_md::new_edit(prompt);
        self.master.input.focused = true;
        self.master.mention_open = open_mentions;
        self.master.mention_selected = 0;
        let key = self.master_input_key_for(tx);
        if !in_popout_window(tx) {
            self.pending_focus_key = Some(key.to_owned());
        }
        tx.focus(key, false);
    }

    /// Current workspace view summary injected into Master's hidden context snapshot.
    pub fn master_viewing_label(&self) -> String {
        match self.active_tab {
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                if let Some(thr) = self.active_thread() {
                    let title = single_line_title(&thr.title);
                    if let Some(proj) = self
                        .project_for(&thr.project_id)
                        .filter(|p| !self.is_project_scratch(p))
                    {
                        format!("{} / {title}", proj.title)
                    } else {
                        title
                    }
                } else {
                    "Threads".to_owned()
                }
            }
            WorkspaceTab::PullRequests => {
                if let Some(pr) = self.active_pr_view.as_ref() {
                    format!("PR #{} ({})", pr.number, pr.repository)
                } else {
                    "Pull requests & issues".to_owned()
                }
            }
            WorkspaceTab::Automations => "Automations".to_owned(),
            WorkspaceTab::Usage => "Usage & costs".to_owned(),
            WorkspaceTab::Panel => self.panel_page_title(),
        }
    }

    // ---- `@` Thread Mention & Context Attachment ----

    fn thread_context_tuple(&self, thread: &ThreadShell) -> (String, String, String) {
        let env = self.master_env_key();
        let title = single_line_title(&thread.title);
        let title = if title.is_empty() { "Thread".to_owned() } else { title };
        (env, thread.id.clone(), title)
    }

    pub fn attach_thread_to_master(&mut self, thread_id: &str) {
        if self.is_master_thread(thread_id) || self.draft_threads.contains(thread_id) {
            return;
        }
        let Some(thr) = self.thread_by_id(thread_id).cloned() else {
            return;
        };
        if !self.master.attached_threads.iter().any(|(_, id, _)| id == &thr.id) {
            self.master.attached_threads.push(self.thread_context_tuple(&thr));
        }
    }

    pub fn attach_current_thread_to_master(&mut self, tx: &mut Tx) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if self.is_master_thread(&tid) {
            self.set_notice_banner("The open thread is already Master.");
            return;
        }
        self.attach_thread_to_master(&tid);
        self.master.mention_open = false;
        let key = self.master_input_key_for(tx);
        self.master.input.focused = true;
        tx.focus(key, false);
    }

    pub fn remove_master_attachment(&mut self, thread_id: &str) {
        self.master.attached_threads.retain(|(_, id, _)| id != thread_id);
    }

    pub fn toggle_master_mention_picker(&mut self, tx: &mut Tx) {
        self.master.mention_open = !self.master.mention_open;
        self.master.mention_selected = 0;
        if self.master.mention_open {
            self.master.switch_menu_open = false;
        }
        let key = self.master_input_key_for(tx);
        self.master.input.focused = true;
        tx.focus(key, false);
    }

    pub fn master_mention_candidates(&self) -> Vec<&ThreadShell> {
        let master_id = self.master_thread_id();
        let query = master_at_query(&self.master.input)
            .map(|(_, _, q)| q.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let mut out: Vec<&ThreadShell> = self
            .threads
            .iter()
            .filter(|thr| {
                thr.deleted_at.is_none()
                    && thr.is_listed()
                    && !thr.is_archived()
                    && !self.draft_threads.contains(&thr.id)
                    && master_id != Some(thr.id.as_str())
                    && !self.master.attached_threads.iter().any(|(_, id, _)| id == &thr.id)
            })
            .filter(|thr| {
                if query.is_empty() {
                    return true;
                }
                let proj = self.project_for(&thr.project_id).map(|p| p.title.as_str()).unwrap_or("");
                let branch = thr.branch.as_deref().unwrap_or("");
                contains_ignore_ascii_case(&thr.title, &query)
                    || contains_ignore_ascii_case(proj, &query)
                    || contains_ignore_ascii_case(branch, &query)
            })
            .collect();
        out.sort_by(|a, b| {
            let rank = |t: &ThreadShell| -> u8 {
                if t.needs_attention() {
                    0
                } else if t.is_busy() {
                    1
                } else if !t.is_settled() {
                    2
                } else {
                    3
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| b.display_activity_timestamp().cmp(a.display_activity_timestamp()))
        });
        out.truncate(8);
        out
    }

    pub fn pick_master_mention(&mut self, thread_id: &str, tx: &mut Tx) {
        if let Some((at, caret, _)) = master_at_query(&self.master.input) {
            self.master.input.set_selection(at, caret);
            self.master.input.insert("");
        }
        self.attach_thread_to_master(thread_id);
        self.master.mention_open = false;
        self.master.mention_selected = 0;
        self.master.input.focused = true;
        let key = self.master_input_key_for(tx);
        tx.focus(key, false);
    }

    pub fn master_input_changed(&mut self, tx: &mut Tx) {
        self.master.prompt_history_cursor = None;
        self.master.menu_index = 0;
        if master_at_query(&self.master.input).is_some() {
            self.master.mention_open = true;
            self.master.mention_selected = 0;
        } else if self.master.mention_open {
            self.master.mention_open = false;
        }
        if self.detect_master_trigger().is_some() {
            tx.scroll_to_y(MASTER_COMMAND_LIST_KEY, 0.0);
            self.ensure_active_workspace_snapshot(false);
        }
    }

    // ---- Slash Commands (`/`), Skills (`$`/`:`), and PRs (`#`) ----

    /// Detects an active Master composer trigger token (`/`, `$`, `:`, `#`) at the current caret
    /// position. (`@` is handled by Master's thread mention picker via `master_at_query`.)
    pub fn detect_master_trigger(&self) -> Option<ComposerTrigger> {
        let text = self.master.input.text.as_str();
        if text.is_empty() {
            return None;
        }
        if self.master.menu_dismissed_text.as_deref() == Some(text) {
            return None;
        }
        let mut caret = self.master.input.focus.min(text.len());
        while caret > 0 && !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let before = &text[..caret];
        let token_start = before
            .rfind(|c: char| c.is_whitespace())
            .map(|idx| idx + before[idx..].chars().next().map_or(1, char::len_utf8))
            .unwrap_or(0);
        let token = &before[token_start..];
        let mut chars = token.chars();
        let trigger_ch = chars.next()?;
        let query = chars.as_str();
        let kind = match trigger_ch {
            '/' => {
                if !before[..token_start].trim().is_empty() || query.contains('/') {
                    return None;
                }
                ComposerTriggerKind::SlashCommand
            }
            '$' | ':' => {
                if trigger_ch == '$'
                    && query.chars().next().is_some_and(|c| c.is_ascii_digit())
                {
                    return None;
                }
                ComposerTriggerKind::Skill
            }
            '#' => ComposerTriggerKind::PullRequest,
            _ => return None,
        };
        Some(ComposerTrigger {
            kind,
            query: query.to_owned(),
            range_start: token_start,
            range_end: caret,
        })
    }

    pub fn dismiss_master_menu(&mut self) {
        self.master.menu_dismissed_text = Some(self.master.input.text.clone());
    }

    pub fn master_menu_items(&self) -> Option<(ComposerTrigger, Vec<ComposerMenuItem>)> {
        if self.master.mention_open {
            return None;
        }
        let trigger = self.detect_master_trigger()?;
        let q = trigger.query.trim().to_ascii_lowercase();
        let active_provider = self.master_composer_provider();
        let active_cwd = self.master_composer_cwd().unwrap_or("");

        let mut items: Vec<ComposerMenuItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        match trigger.kind {
            ComposerTriggerKind::SlashCommand => {
                // `/clear` ALWAYS triggers Master's full reset and can never be shadowed by a
                // provider `/clear` command.
                seen.insert("clear".to_owned());
                let core_builtins: &[(&str, &str, bool)] = &[
                    ("clear", "Clear Master and start fresh", false),
                    ("model", "Switch response model for Master", false),
                    ("ui", "Change how r3 itself looks and works", true),
                ];
                for &(name, desc, inserts_prefix) in core_builtins {
                    if q.is_empty()
                        || name.contains(&q)
                        || desc.to_ascii_lowercase().contains(&q)
                    {
                        let action = if inserts_prefix {
                            ComposerMenuAction::InsertText(format!("/{name} "))
                        } else {
                            ComposerMenuAction::Builtin(name.to_owned())
                        };
                        items.push(ComposerMenuItem {
                            id: format!("builtin/{name}"),
                            label: format!("/{name}"),
                            description: desc.to_owned(),
                            badge: None,
                            action,
                        });
                    }
                }

                if let Some(prov) = active_provider {
                    let prov_label = prov.label().to_owned();
                    for cmd in prov.slash_commands_for_cwd(active_cwd) {
                        let clean = cmd.name.trim().trim_start_matches('/');
                        if clean.is_empty() || !seen.insert(clean.to_ascii_lowercase()) {
                            continue;
                        }
                        let desc = cmd
                            .description
                            .clone()
                            .filter(|d| !d.trim().is_empty())
                            .or_else(|| {
                                cmd.input
                                    .as_ref()
                                    .filter(|i| !i.hint.trim().is_empty())
                                    .map(|i| format!("Args: {}", i.hint))
                            })
                            .unwrap_or_else(|| format!("Run /{clean}"));
                        if q.is_empty()
                            || clean.to_ascii_lowercase().contains(&q)
                            || desc.to_ascii_lowercase().contains(&q)
                        {
                            items.push(ComposerMenuItem {
                                id: format!("prov-cmd/{clean}"),
                                label: format!("/{clean}"),
                                description: desc,
                                badge: Some(prov_label.clone()),
                                action: ComposerMenuAction::InsertText(format!("/{clean} ")),
                            });
                        }
                    }

                    super::composer_state::push_matching_skill_items(
                        prov.skills_for_cwd(active_cwd),
                        &q,
                        true,
                        &mut seen,
                        &mut items,
                    );
                }

                let app_shortcuts: &[(&str, &str)] = &[
                    ("plan", "Switch Master to Plan mode"),
                    ("build", "Switch Master to Build mode"),
                    ("stop", "Stop the active Master turn"),
                    ("usage", "Open Usage & Cost summary"),
                    ("prs", "Open pull requests and issues"),
                    ("diff", "Open workspace Diff in the right panel"),
                    ("files", "Open workspace Files in the right panel"),
                    ("terminal", "Toggle the integrated Terminal drawer"),
                ];
                for &(name, desc) in app_shortcuts {
                    if !seen.insert(name.to_owned()) {
                        continue;
                    }
                    if q.is_empty()
                        || name.contains(&q)
                        || desc.to_ascii_lowercase().contains(&q)
                    {
                        items.push(ComposerMenuItem {
                            id: format!("builtin/{name}"),
                            label: format!("/{name}"),
                            description: desc.to_owned(),
                            badge: Some("App".to_owned()),
                            action: ComposerMenuAction::Builtin(name.to_owned()),
                        });
                    }
                }
            }
            ComposerTriggerKind::Skill => {
                if let Some(prov) = active_provider {
                    super::composer_state::push_matching_skill_items(
                        prov.skills_for_cwd(active_cwd),
                        &q,
                        false,
                        &mut seen,
                        &mut items,
                    );
                } else {
                    for prov in &self.providers {
                        super::composer_state::push_matching_skill_items(
                            prov.skills_for_cwd(active_cwd),
                            &q,
                            false,
                            &mut seen,
                            &mut items,
                        );
                    }
                }
            }
            ComposerTriggerKind::PullRequest => {
                if let Some(thr) = self.active_thread() {
                    for pr in thr.active_pull_requests() {
                        let key = format!("{}#{}", pr.repository, pr.number);
                        if !seen.insert(key) {
                            continue;
                        }
                        let title = pr
                            .title
                            .clone()
                            .unwrap_or_else(|| format!("Pull Request #{}", pr.number));
                        let num_str = pr.number.to_string();
                        if q.is_empty()
                            || num_str.contains(&q)
                            || title.to_ascii_lowercase().contains(&q)
                        {
                            items.push(ComposerMenuItem {
                                id: format!("pr/{}", pr.number),
                                label: format!("#{}", pr.number),
                                description: title,
                                badge: pr.state.clone(),
                                action: ComposerMenuAction::InsertPr(Box::new(pr)),
                            });
                        }
                    }
                }
                for entry in &self.pull_requests {
                    let key = format!("{}#{}", entry.repository, entry.number);
                    if !seen.insert(key) {
                        continue;
                    }
                    let num_str = entry.number.to_string();
                    if q.is_empty()
                        || num_str.contains(&q)
                        || entry.title.to_ascii_lowercase().contains(&q)
                    {
                        let resolved = crate::ui::prs_issues_view::make_resolved_pr_link(entry);
                        items.push(ComposerMenuItem {
                            id: format!("pr/{}", entry.number),
                            label: format!("#{}", entry.number),
                            description: entry.title.clone(),
                            badge: Some(entry.state.clone()),
                            action: ComposerMenuAction::InsertPr(Box::new(resolved)),
                        });
                    }
                }
            }
            ComposerTriggerKind::Path => {}
        }

        if !q.is_empty() {
            let match_rank = |item: &ComposerMenuItem| -> u8 {
                let lbl = item.label.to_ascii_lowercase();
                let bare = lbl.trim_start_matches(['/', '$', ':', '#', '@']);
                if bare == q {
                    0
                } else if bare.starts_with(&q) {
                    1
                } else if bare.contains(&q) {
                    2
                } else {
                    3
                }
            };
            items.sort_by_key(|it| match_rank(it));
        }

        if items.len() > 48 {
            items.truncate(48);
        }
        Some((trigger, items))
    }

    fn master_provider_offers_command(&self, name: &str) -> bool {
        let Some(provider) = self.master_composer_provider() else {
            return false;
        };
        let cwd = self.master_composer_cwd().unwrap_or("");
        provider
            .slash_commands_for_cwd(cwd)
            .iter()
            .any(|c| c.name.trim().trim_start_matches('/').eq_ignore_ascii_case(name))
    }

    fn is_master_app_command(&self, name: &str) -> bool {
        if name == "clear" {
            return true;
        }
        match &self.master.picked_command {
            Some((picked, from_app)) if picked == name => *from_app,
            _ => !self.master_provider_offers_command(name),
        }
    }

    fn execute_master_builtin(&mut self, name: &str, tx: &mut Tx) -> bool {
        let in_popout = in_popout_window(tx);
        match name {
            "clear" => {
                self.clear_master_thread();
                let key = self.master_input_key_for(tx);
                tx.focus(key, false);
                return true;
            }
            "model" => {
                self.toggle_master_model_picker();
                if in_popout {
                    tx.focus("sc-model-picker-search", false);
                } else {
                    self.apply_pending_layout_effects(tx);
                }
                return true;
            }
            "ui" => {
                self.master.input = crate::composer_md::new_edit("/ui ");
            }
            "plan" => self.set_master_interaction_mode("plan"),
            "build" => self.set_master_interaction_mode("default"),
            "stop" => self.interrupt_master_thread(),
            "usage" => self.switch_tab(WorkspaceTab::Usage),
            "prs" => self.switch_tab(WorkspaceTab::PullRequests),
            "diff" => self.open_right_panel_diff(),
            "files" => self.open_right_panel_files(),
            "terminal" => self.toggle_terminal(),
            _ => return false,
        }
        self.master.input.focused = true;
        self.master.menu_index = 0;
        self.master.menu_dismissed_text = None;
        let key = self.master_input_key_for(tx);
        tx.focus(key, false);
        if !in_popout {
            self.apply_pending_layout_effects(tx);
        }
        true
    }

    fn replace_master_trigger(&mut self, trigger: &ComposerTrigger, replacement: &str) {
        self.master
            .input
            .set_selection(trigger.range_start, trigger.range_end);
        self.master.input.insert(replacement);
        self.master.input.focused = true;
        self.master.menu_index = 0;
        self.master.menu_dismissed_text = None;
    }

    pub fn master_menu_accept(&mut self, idx: usize, tx: &mut Tx) -> bool {
        let Some((trigger, items)) = self.master_menu_items() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let item = &items[idx.min(items.len() - 1)];
        match &item.action {
            ComposerMenuAction::Builtin(name) => {
                let name = name.clone();
                if name != "clear" {
                    self.replace_master_trigger(&trigger, "");
                }
                self.execute_master_builtin(&name, tx)
            }
            ComposerMenuAction::InsertText(replacement) => {
                if trigger.kind == ComposerTriggerKind::SlashCommand {
                    let name = replacement.trim().trim_start_matches('/').to_ascii_lowercase();
                    self.master.picked_command =
                        Some((name, item.id.starts_with("builtin/")));
                }
                self.replace_master_trigger(&trigger, replacement);
                let key = self.master_input_key_for(tx);
                tx.focus(key, false);
                true
            }
            ComposerMenuAction::InsertPr(pr) => {
                let replacement = if !pr.url.is_empty() {
                    format!("{} ", pr.url)
                } else {
                    format!("#{} ", pr.number)
                };
                self.replace_master_trigger(&trigger, &replacement);
                let key = self.master_input_key_for(tx);
                tx.focus(key, false);
                true
            }
        }
    }

    // ---- Prompt History & Queue / Steer ----

    fn record_master_prompt_history(&mut self, prompt: &str) {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.master.prompt_history.last().map(String::as_str) != Some(trimmed) {
            self.master.prompt_history.push(trimmed.to_owned());
            if self.master.prompt_history.len() > 50 {
                let excess = self.master.prompt_history.len() - 50;
                self.master.prompt_history.drain(0..excess);
            }
        }
    }

    fn set_master_input_from_history(&mut self, text: &str) {
        self.master.input = crate::composer_md::new_edit(text);
        self.master.input.focused = true;
        self.master.mention_open = false;
        self.master.menu_dismissed_text = None;
    }

    pub fn master_prompt_history_entries(&self) -> Vec<String> {
        if let Some(tid) = self.master_thread_id() {
            self.merge_thread_prompt_history(tid, &self.master.prompt_history)
        } else {
            self.master.prompt_history.clone()
        }
    }

    pub fn master_prompt_history_step(&mut self, direction: isize) -> bool {
        let entries = self.master_prompt_history_entries();
        if entries.is_empty() {
            return false;
        }
        if direction < 0 {
            match self.master.prompt_history_cursor {
                None => {
                    if self.master.input.anchor != self.master.input.focus {
                        return false;
                    }
                    if !self.master.input.text.is_empty() && self.master.input.anchor != 0 {
                        return false;
                    }
                    self.master.prompt_history_saved_draft =
                        crate::composer_md::to_markdown(&self.master.input);
                    let idx = entries.len() - 1;
                    self.master.prompt_history_cursor = Some(idx);
                    let entry = entries[idx].clone();
                    self.set_master_input_from_history(&entry);
                    true
                }
                Some(idx) => {
                    let idx = idx.min(entries.len() - 1);
                    let next = idx.saturating_sub(1);
                    if next == idx {
                        return true;
                    }
                    self.master.prompt_history_cursor = Some(next);
                    let entry = entries[next].clone();
                    self.set_master_input_from_history(&entry);
                    true
                }
            }
        } else {
            let Some(idx) = self.master.prompt_history_cursor else {
                return false;
            };
            if idx + 1 < entries.len() {
                let next = idx + 1;
                self.master.prompt_history_cursor = Some(next);
                let entry = entries[next].clone();
                self.set_master_input_from_history(&entry);
            } else {
                self.master.prompt_history_cursor = None;
                let saved = std::mem::take(&mut self.master.prompt_history_saved_draft);
                self.set_master_input_from_history(&saved);
            }
            true
        }
    }

    pub fn master_queued_runs(&self) -> &[QueuedRunItem] {
        self.master_thread_id()
            .and_then(|tid| self.queued_runs.get(tid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Sends or steers the first queued message on the Master thread (`⇧⌘↩` / `⌃↩`).
    pub fn steer_first_master_queued_run(&mut self) -> bool {
        if !self.can("orchestration:operate") {
            return false;
        }
        let Some(master_id) = self.master_thread_id().map(str::to_owned) else {
            return false;
        };
        let Some(run) = self
            .queued_runs
            .get_mut(&master_id)
            .and_then(|q| (!q.is_empty()).then(|| q.remove(0)))
        else {
            return false;
        };
        if self.queued_runs.get(&master_id).is_some_and(Vec::is_empty) {
            self.queued_runs.remove(&master_id);
        }
        let target_run_id = self
            .active_run_ids
            .get(&master_id)
            .cloned()
            .or_else(|| {
                self.thread_by_id(&master_id)
                    .and_then(|t| t.active_run_id.as_deref().map(str::to_owned))
            });
        let change = match target_run_id {
            Some(target_run_id) => QueueChange::Steer { run, target_run_id },
            None => QueueChange::Start(run),
        };
        self.send_live(ClientCommand::ChangeQueue {
            thread_id: master_id,
            change: Box::new(change),
        });
        true
    }

    /// Explicitly queues the current Master draft behind the active Master turn (`⌘↩` when busy).
    pub fn queue_master_message(&mut self, tx: &mut Tx) -> bool {
        let raw_text = crate::composer_md::to_markdown(&self.master.input).trim().to_owned();
        if raw_text.eq_ignore_ascii_case("/clear") {
            self.clear_master_thread();
            let key = self.master_input_key_for(tx);
            tx.focus(key, false);
            return false;
        }
        if !self.can("orchestration:operate") || self.master.pending_launch.is_some() {
            return false;
        }
        if self.has_uploading_master_attachments() {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return false;
        }
        if let Some(err) = self.first_failed_master_attachment_error().map(str::to_owned) {
            self.set_error_banner(format!(
                "Attachment upload failed ({err}). Retry or remove it before sending."
            ));
            return false;
        }
        let Some(master_id) = self.master_thread_id().map(str::to_owned) else {
            return self.submit_master_message(tx);
        };
        let ready_attachments: Vec<ChatAttachmentSummary> = self
            .master
            .attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        if raw_text.is_empty() && ready_attachments.is_empty() {
            return false;
        }
        if self.needs_server_to_send() {
            return false;
        }
        if self.dictating_master() {
            self.stop_dictation();
        }
        self.record_master_prompt_history(&raw_text);
        self.master.prompt_history_cursor = None;
        self.master.prompt_history_saved_draft.clear();
        self.master.picked_command = None;
        self.master.menu_dismissed_text = None;
        self.master.mention_open = false;
        self.master.mention_selected = 0;
        self.master.switch_menu_open = false;
        self.master.attachments.clear();
        let attached = std::mem::take(&mut self.master.attached_threads);
        self.master.input = crate::composer_md::new_edit("");
        self.master.input.focused = true;

        let model_selection = Some(Box::new(self.master_model_selection()));
        let message_id = Uuid::new_v4().to_string();
        let (shown, ui_enriched) =
            self.message_for_agent(&master_id, &message_id, Words::User(raw_text), false);
        let context_block = self.build_master_context_block(&attached);
        let sent = if ui_enriched.trim().is_empty() {
            context_block
        } else {
            format!("{ui_enriched}\n\n{context_block}")
        };
        let draft = MessageDraft {
            composer: ComposerKind::Master,
            text: sent,
            attachments: ready_attachments.clone(),
            context_threads: attached,
            fresh_context: false,
        };
        if self.bridge.is_some() {
            self.send_live(ClientCommand::SendMessage {
                thread_id: master_id.clone(),
                message_id: message_id.clone(),
                draft: Box::new(draft),
                model_selection,
                title_seed: None,
                dispatch_mode: Some("queue".to_owned()),
                target_run_id: None,
            });
        }
        self.queued_runs
            .entry(master_id)
            .or_default()
            .push(QueuedRunItem {
                run_id: format!("pending-{message_id}"),
                message_id,
                text: shown,
                attachments: ready_attachments,
                created_at: now_iso8601_utc(),
            });
        let scroll_target = if in_popout_window(tx) {
            MASTER_POPOUT_SCROLL_KEY
        } else {
            MASTER_SCROLL_KEY
        };
        tx.scroll_to_bottom(scroll_target);
        true
    }

    pub fn master_input_key_preview(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let in_popout = in_popout_window(tx);
        if self.master.mention_open {
            let candidates = self.master_mention_candidates();
            match ev.key {
                Key::Escape => {
                    self.master.mention_open = false;
                    return true;
                }
                Key::Up | Key::Down if !candidates.is_empty() => {
                    let delta = if ev.key == Key::Down { 1 } else { -1 };
                    self.master.mention_selected =
                        step_selection(self.master.mention_selected, candidates.len(), delta);
                    return true;
                }
                Key::Enter | Key::Tab if !ev.mods.shift && !ev.mods.cmd && !candidates.is_empty() => {
                    let idx = self.master.mention_selected.min(candidates.len() - 1);
                    let id = candidates[idx].id.clone();
                    self.pick_master_mention(&id, tx);
                    return true;
                }
                _ => {}
            }
        }
        if !self.is_master_model_picker_open()
            && let Some((_, items)) = self.master_menu_items()
        {
            match ev.key {
                Key::Up | Key::Down if !items.is_empty() => {
                    let delta = if ev.key == Key::Up { -1 } else { 1 };
                    self.master.menu_index =
                        step_selection(self.master.menu_index, items.len(), delta);
                    tx.scroll_into_view(format!(
                        "master-cmd/{}",
                        items[self.master.menu_index].id
                    ));
                    return true;
                }
                Key::Tab if !items.is_empty() => {
                    self.master_menu_accept(self.master.menu_index.min(items.len() - 1), tx);
                    return true;
                }
                Key::Escape => {
                    self.dismiss_master_menu();
                    return true;
                }
                _ => {}
            }
        }
        if (ev.is_command('.') || ev.is_command('0'))
            && !ev.mods.shift
            && !ev.mods.alt
            && !ev.mods.ctrl
            && !in_popout
        {
            if !tx.key_repeat() {
                self.toggle_master_chatbox();
                self.apply_pending_layout_effects(tx);
            }
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
            self.toggle_master_model_picker();
            if !in_popout {
                self.apply_pending_layout_effects(tx);
            } else if self.is_master_model_picker_open() {
                tx.focus("sc-model-picker-search", false);
            }
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
            self.toggle_master_interaction_mode();
            return true;
        }
        if ev.mods.shift && !ev.mods.alt && ev.is_command('d') {
            if cfg!(target_os = "macos") && self.can("orchestration:operate") && !tx.key_repeat() {
                self.toggle_master_speech_dictation();
            }
            return true;
        }
        // `⇧⌘↩` and `⌃↩` steer or start the first queued Master message.
        if ev.key == Key::Enter
            && !ev.mods.alt
            && ((ev.mods.cmd && ev.mods.shift)
                || (ev.mods.ctrl
                    && !ev.mods.cmd
                    && !ev.mods.shift
                    && (cfg!(target_os = "macos")
                        || (self.master.input.text.trim().is_empty()
                            && self.master.attachments.is_empty()))))
        {
            if !tx.key_repeat() && self.steer_first_master_queued_run() {
                let scroll_target = if in_popout {
                    MASTER_POPOUT_SCROLL_KEY
                } else {
                    MASTER_SCROLL_KEY
                };
                tx.scroll_to_bottom(scroll_target);
            }
            return true;
        }
        // `⌘↩` queues behind the active Master run when busy, or sends immediately when idle.
        if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
            let queue_instead = self.is_master_busy() && self.master_thread_id().is_some();
            if queue_instead {
                self.queue_master_message(tx);
            } else {
                self.submit_master_message(tx);
            }
            if !in_popout {
                self.apply_pending_layout_effects(tx);
            }
            return true;
        }
        if !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
            if ev.key == Key::Up && self.master_prompt_history_step(-1) {
                return true;
            }
            if ev.key == Key::Down && self.master_prompt_history_step(1) {
                return true;
            }
        }
        if ev.key == Key::Escape {
            if self.master.switch_menu_open {
                self.master.switch_menu_open = false;
                return true;
            }
            if self.is_master_model_picker_open() {
                self.close_model_picker(tx);
                return true;
            }
            if self.speech_listening && self.dictating_master() {
                self.stop_dictation();
                return true;
            }
            if !in_popout && self.master.open {
                self.close_master_chatbox();
                self.apply_pending_layout_effects(tx);
                return true;
            }
        }
        false
    }

    // ---- Hidden Workspace Context Injection & Dispatch ----

    /// Builds the hidden `<r3_master_context>` snapshot appended to Master messages.
    pub(crate) fn build_master_context_block(
        &self,
        attached: &[(String, String, String)],
    ) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str(MASTER_CONTEXT_OPEN);
        out.push_str(
            "\nYou are the user's Master Thread orchestrator inside r3 (a desktop client for T3 Code).\n\
             The user sees only their own message above; this block is injected automatically by r3.\n\
             Use T3 Code's orchestration tools (t3_thread_list, t3_thread_read, t3_thread_launch, \
             t3_thread_send, t3_thread_organize) when asked to open, find, rank, organize, or pass \
             context between threads.\n",
        );
        let env_id = sanitize_master_meta(&self.environment.environment_id);
        if !env_id.is_empty() {
            out.push_str(&format!(
                "Always link threads using `[Title](t3-thread://v2/{env_id}/{{thread_id}})` so clicking them in r3 opens them directly.\n"
            ));
        } else {
            out.push_str(
                "Always link threads using `[Title](t3-thread://v1/{thread_id})` so clicking them in r3 opens them directly.\n",
            );
        }
        out.push_str(&format!(
            "\nCurrent view: {}\n",
            sanitize_master_meta(&self.master_viewing_label())
        ));
        if let Some(thr) = self.active_thread() {
            let proj = sanitize_master_meta(
                self.project_for(&thr.project_id)
                    .map(|p| p.title.as_str())
                    .unwrap_or("No project"),
            );
            let branch = sanitize_master_meta(thr.branch.as_deref().unwrap_or(""));
            let title = sanitize_master_meta(&single_line_title(&thr.title));
            out.push_str(&format!(
                "Open thread: id={} title=\"{}\" project=\"{}\" status={} branch=\"{}\"\n",
                thr.id,
                title,
                proj,
                thr.effective_runtime_status(),
                branch,
            ));
        }
        if !attached.is_empty() {
            out.push_str("User explicitly referenced:\n");
            for (_, tid, title) in attached {
                out.push_str(&format!("- id={tid} title=\"{}\"\n", sanitize_master_meta(title)));
            }
        }
        let projects: Vec<String> = self
            .projects
            .iter()
            .filter(|p| p.archived_at.is_none() && !self.is_project_scratch(p))
            .take(16)
            .map(|p| format!("{} (id={})", sanitize_master_meta(&p.title), p.id))
            .collect();
        if !projects.is_empty() {
            out.push_str(&format!("Projects: {}\n", projects.join(", ")));
        }

        let master_id = self.master_thread_id();
        let mut threads: Vec<&ThreadShell> = self
            .threads
            .iter()
            .filter(|t| {
                t.deleted_at.is_none()
                    && t.is_listed()
                    && !t.is_archived()
                    && !self.draft_threads.contains(&t.id)
                    && master_id != Some(t.id.as_str())
            })
            .collect();
        threads.sort_by(|a, b| {
            let rank = |t: &ThreadShell| -> u8 {
                if t.needs_attention() {
                    0
                } else if t.is_busy() {
                    1
                } else if t.is_pinned() {
                    2
                } else if !t.is_settled() && !t.is_snoozed() {
                    3
                } else {
                    4
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| b.display_activity_timestamp().cmp(a.display_activity_timestamp()))
        });
        if !threads.is_empty() {
            out.push_str("\nThreads on this server:\n");
            for thr in threads.into_iter().take(MAX_CONTEXT_THREADS_SUMMARY) {
                let proj = sanitize_master_meta(
                    self.project_for(&thr.project_id)
                        .map(|p| p.title.as_str())
                        .unwrap_or("No project"),
                );
                let title = sanitize_master_meta(&single_line_title(&thr.title));
                let state = if thr.needs_attention() {
                    "waiting"
                } else if thr.is_busy() {
                    "running"
                } else if thr.is_settled() {
                    "settled"
                } else if thr.is_snoozed() {
                    "snoozed"
                } else {
                    "active"
                };
                let branch = thr
                    .branch
                    .as_deref()
                    .map(sanitize_master_meta)
                    .filter(|b| !b.is_empty());
                out.push_str(&format!(
                    "- id={} [{}] project=\"{}\" title=\"{}\"",
                    thr.id, state, proj, title,
                ));
                if let Some(br) = branch {
                    out.push_str(&format!(" branch=\"{br}\""));
                }
                if let Some(pr) = thr.active_pull_requests().first() {
                    out.push_str(&format!(" pr=#{}", pr.number));
                }
                out.push('\n');
            }
        }
        let other_count: usize = self
            .other_servers
            .list()
            .iter()
            .map(|srv| {
                srv.threads
                    .iter()
                    .filter(|t| t.is_listed() && !self.is_master_on(&srv.id, &t.id))
                    .count()
            })
            .sum();
        if other_count > 0 {
            out.push_str(&format!(
                "Other linked servers have {other_count} additional listed threads.\n"
            ));
        }
        out.push_str(MASTER_CONTEXT_CLOSE);
        out
    }

    pub fn can_send_master(&self) -> bool {
        self.can("orchestration:operate")
            && self.master.pending_launch.is_none()
            && !self.has_uploading_master_attachments()
            && !self.has_failed_master_attachments()
            && (!self.master.input.text.trim().is_empty() || self.has_ready_master_attachments())
    }

    /// Dispatches a one-click prompt (e.g. starter chip) independently of the user's manual
    /// Master composer text and attachments so unsent drafts are never clobbered.
    pub fn submit_master_prompt(&mut self, prompt: &str, tx: &mut Tx) -> bool {
        if !self.can("orchestration:operate") || self.master.pending_launch.is_some() {
            return false;
        }
        let raw_text = prompt.trim().to_owned();
        if raw_text.is_empty() || self.needs_server_to_send() {
            return false;
        }
        self.dispatch_master_text(raw_text, Vec::new(), Vec::new(), false, tx)
    }

    pub fn submit_master_message(&mut self, tx: &mut Tx) -> bool {
        let raw_text = crate::composer_md::to_markdown(&self.master.input).trim().to_owned();
        // `/clear` ALWAYS resets Master completely — even if attachments are staged, a launch is
        // pending, or the active provider advertises its own `/clear` slash command.
        if raw_text.eq_ignore_ascii_case("/clear") {
            self.clear_master_thread();
            let key = self.master_input_key_for(tx);
            tx.focus(key, false);
            return false;
        }
        if !self.can("orchestration:operate") || self.master.pending_launch.is_some() {
            return false;
        }
        if self.has_uploading_master_attachments() {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return false;
        }
        if let Some(err) = self.first_failed_master_attachment_error().map(str::to_owned) {
            self.set_error_banner(format!(
                "Attachment upload failed ({err}). Retry or remove it before sending."
            ));
            return false;
        }
        if let Some(cmd) = raw_text.strip_prefix('/').map(str::to_ascii_lowercase)
            && !cmd.contains(char::is_whitespace)
            && self.is_master_app_command(&cmd)
        {
            let typed =
                std::mem::replace(&mut self.master.input, crate::composer_md::new_edit(""));
            if self.execute_master_builtin(&cmd, tx) {
                self.master.picked_command = None;
                return false;
            }
            self.master.input = typed;
        }
        let ready_attachments: Vec<ChatAttachmentSummary> = self
            .master
            .attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        if (raw_text.is_empty() && ready_attachments.is_empty()) || self.needs_server_to_send() {
            return false;
        }
        if self.dictating_master() {
            self.stop_dictation();
        }
        self.record_master_prompt_history(&raw_text);
        self.master.prompt_history_cursor = None;
        self.master.prompt_history_saved_draft.clear();
        self.master.picked_command = None;
        self.master.menu_dismissed_text = None;
        self.master.attachments.clear();
        let attached = std::mem::take(&mut self.master.attached_threads);
        self.master.input = crate::composer_md::new_edit("");
        self.master.input.focused = true;
        self.dispatch_master_text(raw_text, ready_attachments, attached, true, tx)
    }

    fn dispatch_master_text(
        &mut self,
        raw_text: String,
        attachments: Vec<ChatAttachmentSummary>,
        attached: Vec<(String, String, String)>,
        restore_on_no_project: bool,
        tx: &mut Tx,
    ) -> bool {
        self.master.mention_open = false;
        self.master.mention_selected = 0;
        self.master.switch_menu_open = false;
        self.master.away_from_bottom = false;
        self.master.pending_scroll_bottom = true;
        self.close_master_model_picker_if_open();

        let in_popout = in_popout_window(tx);
        let scroll_target = if in_popout {
            MASTER_POPOUT_SCROLL_KEY
        } else {
            MASTER_SCROLL_KEY
        };
        if let Some(master_id) = self.master_thread_id().map(str::to_owned) {
            self.send_to_existing_master(&master_id, raw_text, attachments, attached);
            tx.scroll_to_bottom(scroll_target);
            return true;
        }

        // Launch a dedicated Master Thread: prefer the server's scratch project if available.
        if let Some(scratch) = self
            .projects
            .iter()
            .find(|p| p.archived_at.is_none() && self.is_project_scratch(p))
            .cloned()
        {
            self.launch_master_thread_in_project(scratch, raw_text, attachments, attached);
            tx.scroll_to_bottom(scroll_target);
            return true;
        }

        if self.scratch_workspace_root.is_some()
            && self.connection.is_live()
            && self.bridge.is_some()
        {
            let request_id = Uuid::new_v4().to_string();
            let env_key = self.master_env_key();
            let generation = self.master.binding_gen;
            self.master.pending_launch = Some(PendingMasterLaunch {
                request_id: request_id.clone(),
                env_key,
                generation,
                project_id: None,
                prompt: raw_text,
                attachments,
                context_threads: attached,
                deadline: Instant::now() + MASTER_SCRATCH_TIMEOUT,
            });
            self.send_live(ClientCommand::EnsureScratchProject { request_id });
            self.schedule_banner_wake(MASTER_SCRATCH_TIMEOUT);
            return true;
        }

        if let Some(project) = self.draft_project(None).cloned() {
            self.launch_master_thread_in_project(project, raw_text, attachments, attached);
            tx.scroll_to_bottom(scroll_target);
            return true;
        }

        if restore_on_no_project {
            self.restore_master_prompt_and_attachments(raw_text, attachments, attached);
        }
        self.set_notice_banner("Add a project first before starting Master.");
        false
    }

    fn send_to_existing_master(
        &mut self,
        thread_id: &str,
        raw_text: String,
        attachments: Vec<ChatAttachmentSummary>,
        attached: Vec<(String, String, String)>,
    ) {
        let shell = self.thread_by_id(thread_id).cloned();
        let model_selection = shell
            .as_ref()
            .or_else(|| self.active_thread())
            .map(|t| t.model_selection.clone());
        let is_busy = shell.as_ref().is_some_and(ThreadShell::is_busy);
        let message_id = Uuid::new_v4().to_string();
        let (shown, ui_enriched) =
            self.message_for_agent(thread_id, &message_id, Words::User(raw_text), false);
        let context_block = self.build_master_context_block(&attached);
        let sent = if ui_enriched.trim().is_empty() {
            context_block
        } else {
            format!("{ui_enriched}\n\n{context_block}")
        };

        if self.connection.is_live() {
            if !is_busy {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.set_optimistic_runtime_status("starting");
                    thr.updated_at = now_iso8601_utc();
                }
                self.optimistic_running_threads.insert(thread_id.to_owned(), Instant::now());
            }
            let draft = MessageDraft {
                composer: ComposerKind::Master,
                text: sent,
                attachments: attachments.clone(),
                context_threads: attached,
                fresh_context: false,
            };
            if self.bridge.is_some() {
                self.send_live(ClientCommand::SendMessage {
                    thread_id: thread_id.to_owned(),
                    message_id: message_id.clone(),
                    draft: Box::new(draft),
                    model_selection,
                    title_seed: None,
                    dispatch_mode: None,
                    target_run_id: None,
                });
            }
            if is_busy {
                return;
            }
        }
        self.timelines
            .entry(thread_id.to_owned())
            .or_default()
            .push(Self::local_user_message(message_id, shown, attachments));
    }

    fn launch_master_thread_in_project(
        &mut self,
        project: ProjectShell,
        raw_text: String,
        attachments: Vec<ChatAttachmentSummary>,
        attached: Vec<(String, String, String)>,
    ) {
        let model_selection = self
            .master
            .pending_model_selection
            .take()
            .unwrap_or_else(|| self.preferred_new_thread_model(&project));
        let runtime_mode = self
            .master
            .pending_runtime_mode
            .take()
            .unwrap_or_else(|| self.new_thread_runtime_mode.clone());
        let interaction_mode = std::mem::replace(
            &mut self.master.pending_interaction_mode,
            "default".to_owned(),
        );

        let tid = Uuid::new_v4().to_string();
        let msg_id = Uuid::new_v4().to_string();
        let (shown, ui_enriched) =
            self.message_for_agent(&tid, &msg_id, Words::User(raw_text), true);
        let context_block = self.build_master_context_block(&attached);
        let sent = if ui_enriched.trim().is_empty() {
            context_block
        } else {
            format!("{ui_enriched}\n\n{context_block}")
        };

        let key = self.master_env_key();
        self.master.binding_gen = self.master.binding_gen.wrapping_add(1);
        self.persisted.master_threads.insert(key, tid.clone());
        self.save_persisted();
        self.master.pending_scroll_bottom = true;
        self.dock_badge_cache_key = None;
        self.sync_dock_badge();

        let draft = MessageDraft {
            composer: ComposerKind::Master,
            text: sent,
            attachments,
            context_threads: attached,
            fresh_context: false,
        };
        self.spawn_optimistic_thread(OptimisticThreadSpec {
            id: tid,
            project_id: project.id,
            title: "Master".to_owned(),
            generate_title: false,
            model_selection,
            runtime_mode,
            interaction_mode,
            use_worktree: false,
            worktree_base_ref: None,
            branch: None,
            worktree_path: None,
            group: None,
            lineage: None,
            link_pr: None,
            msg_id,
            shown_prompt: shown,
            draft,
            background: true,
        });
    }

    /// Cleans up an optimistic Master Thread whose initial `LaunchThread` failed so retries launch
    /// cleanly instead of sending messages to a nonexistent server thread ID.
    pub(super) fn cleanup_failed_master_launch(&mut self, thread_id: &str) {
        self.threads.retain(|t| t.id != thread_id);
        self.draft_threads.remove(thread_id);
        self.timelines.remove(thread_id);
        self.draft_thread_worktree.remove(thread_id);
        self.draft_thread_base_ref.remove(thread_id);
        self.draft_thread_pr_links.remove(thread_id);
        self.close_popout_handle(thread_id);
        let key = self.master_env_key();
        if self.persisted.master_threads.get(&key).map(String::as_str) == Some(thread_id) {
            self.persisted.master_threads.remove(&key);
            self.save_persisted();
        }
        self.dock_badge_cache_key = None;
        self.sync_dock_badge();
    }

    pub(super) fn handle_master_scratch_resolved(
        &mut self,
        request_id: &str,
        result: Result<&str, &str>,
    ) -> bool {
        let env_key = self.master_env_key();
        let binding_gen = self.master.binding_gen;
        let Some(pending) = &mut self.master.pending_launch else {
            return false;
        };
        if pending.request_id != request_id {
            return false;
        }
        if pending.env_key != env_key || pending.generation != binding_gen {
            self.master.pending_launch = None;
            return true;
        }
        match result {
            Ok(id) => pending.project_id = Some(id.to_owned()),
            Err(why) => {
                if let Some(p) = self.master.pending_launch.take() {
                    self.restore_master_prompt_and_attachments(
                        p.prompt,
                        p.attachments,
                        p.context_threads,
                    );
                }
                self.set_error_banner(why.to_owned());
            }
        }
        true
    }

    pub fn poll_master_thread(&mut self) -> bool {
        let Some(pending) = &self.master.pending_launch else {
            return false;
        };
        let env_key = self.master_env_key();
        if pending.env_key != env_key || pending.generation != self.master.binding_gen {
            let p = self.master.pending_launch.take().unwrap();
            if p.env_key == env_key {
                self.restore_master_prompt_and_attachments(
                    p.prompt,
                    p.attachments,
                    p.context_threads,
                );
            }
            return true;
        }
        if Instant::now() >= pending.deadline {
            let p = self.master.pending_launch.take().unwrap();
            self.restore_master_prompt_and_attachments(
                p.prompt,
                p.attachments,
                p.context_threads,
            );
            self.set_error_banner(
                "Could not prepare scratch folder for Master Thread. Please try again.",
            );
            return true;
        }
        if !self.connection.is_live() || self.bridge.is_none() {
            return false;
        }
        let Some(project) = pending
            .project_id
            .as_deref()
            .and_then(|id| self.project_for(id))
            .cloned()
        else {
            return false;
        };
        let p = self.master.pending_launch.take().unwrap();
        self.launch_master_thread_in_project(project, p.prompt, p.attachments, p.context_threads);
        true
    }

    pub(super) fn forget_master_thread_if_removed(&mut self, thread_id: &str) {
        self.master.attached_threads.retain(|(_, id, _)| id != thread_id);
        self.close_popout_handle(thread_id);
        let key = self.master_env_key();
        if self.persisted.master_threads.get(&key).map(String::as_str) == Some(thread_id) {
            self.persisted.master_threads.remove(&key);
            self.save_persisted();
            self.dock_badge_cache_key = None;
            self.sync_dock_badge();
        }
    }

    pub(super) fn reset_master_transient(&mut self) {
        if let Some(pending) = self.master.pending_launch.take() {
            self.restore_master_prompt_and_attachments(
                pending.prompt,
                pending.attachments,
                pending.context_threads,
            );
        }
        self.master.resizing = false;
        self.master.drop_hover = false;
        self.master.mention_open = false;
        self.master.switch_menu_open = false;
    }
}

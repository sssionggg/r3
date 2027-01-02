#![forbid(unsafe_code)]

//! Structured in-app notification queue with toolbar activity bell, inline micro-confirmations,
//! peek cards, retrievable history tray, hover-to-pause timers, and Hub `working`-pill handoff.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rune::Tx;

use super::{AppState, WorkspaceTab};

/// Maximum number of concurrent non-error toasts retained in the active peeking queue.
pub const MAX_VISIBLE_TOASTS: usize = 3;

/// Maximum number of recent notifications retained in the toolbar bell history tray.
pub const MAX_NOTIFICATION_HISTORY: usize = 12;

/// Minimum toolbar width required to morph single micro-confirmations inline into the toolbar.
pub const INLINE_MICRO_MIN_W: f32 = 680.0;

const TTL_MICRO: Duration = Duration::from_millis(2600);
const TTL_INFO: Duration = Duration::from_secs(4);
const TTL_LIVE: Duration = Duration::from_secs(5);
const TTL_UNDO: Duration = Duration::from_secs(5);
const HOVER_RESUME_GRACE: Duration = Duration::from_millis(1400);
const WORKING_PILL_PULSE: Duration = Duration::from_millis(1500);

/// Visual weight and lifecycle semantics of a notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToastTone {
    /// Quiet micro-confirmation (`Copied…`, `Marked read`, `Draft stashed`): morphs inline in the
    /// toolbar when solo so it never overlays workspace content.
    Micro,
    /// Standard structured notice (`Thread moved`, `Scheduled task saved`, undoable changes).
    Info,
    /// Active background work or in-flight operation (spinner glyph).
    Live,
    /// Explicit positive confirmation with green dot.
    Success,
}

/// Interactive CTA carried directly by a toast item (live or retrieved from bell history).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ToastAction {
    /// Jump straight to a thread (opens Hub slide-over sheet when on Hub, or Chat otherwise).
    OpenThread { env_id: String, thread_id: String },
    /// Revert a sidebar grouping / park action (`⌘Z`).
    UndoSidebar(u64),
    /// Open the right-panel browser for a page an agent just revealed.
    OpenBrowser,
}

/// One active structured notification in the peeking queue.
#[derive(Clone, Debug)]
pub struct ToastItem {
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub subtitle: Option<String>,
    pub raw_message: String,
    pub action: Option<ToastAction>,
    pub remaining: Duration,
    pub expires_at: Option<Instant>,
    pub pulses_working_on_expire: bool,
}

/// One recent notification preserved in the toolbar bell history tray after peeking or fading.
#[derive(Clone, Debug)]
pub struct NotificationHistoryItem {
    pub id: u64,
    pub tone: ToastTone,
    pub title: String,
    pub subtitle: Option<String>,
    pub raw_message: String,
    pub action: Option<ToastAction>,
    pub recorded_at_epoch_ms: i64,
    pub unread: bool,
}

/// Queue and tray state owned by [`AppState`].
#[derive(Default)]
pub struct ToastStackState {
    /// Active peeking toasts: oldest at front, newest/primary toast at back.
    pub items: VecDeque<ToastItem>,
    /// Recent notification history shown in the toolbar bell tray: newest at front.
    pub history: VecDeque<NotificationHistoryItem>,
    pub next_id: u64,
    pub hovered: bool,
    /// Whether the toolbar activity bell history tray popover is open.
    pub tray_open: bool,
    /// Brief ambient highlight on Hub's `N working` pill after a background launch toast fades.
    pub working_pill_pulse_until: Option<Instant>,
}

impl ToastStackState {
    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }
}

/// Classifies a plain notice string into `(tone, title, subtitle)` so existing callers
/// automatically gain crisp two-line hierarchy and inline micro-confirmation treatment.
pub(crate) fn classify_notice_message(raw: &str) -> (ToastTone, String, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (ToastTone::Info, String::new(), None);
    }

    // Undo helper suffix: `"<label>. Press ⌘Z to undo."`
    if let Some(head) = trimmed
        .strip_suffix(". Press ⌘Z to undo.")
        .or_else(|| trimmed.strip_suffix(". Press ⌘Z to undo"))
    {
        return (
            ToastTone::Info,
            head.trim().to_owned(),
            Some("Press ⌘Z to undo".to_owned()),
        );
    }

    // Background launch with environment suffix: `"Started “…” in background · <env>"`
    if let Some((head, env)) = trimmed.split_once(" in background · ") {
        let env = env.trim();
        let sub = if env.is_empty() {
            "Running in background".to_owned()
        } else {
            format!("Running in background · {env}")
        };
        return (ToastTone::Live, head.trim().to_owned(), Some(sub));
    }
    if let Some(head) = trimmed.strip_suffix(" in background") {
        return (
            ToastTone::Live,
            head.trim().to_owned(),
            Some("Running in background".to_owned()),
        );
    }
    if let Some(env) = trimmed.strip_prefix("Started parallel batch on ") {
        let env = env.trim();
        return (
            ToastTone::Live,
            "Started parallel batch".to_owned(),
            Some(format!("Running in background · {env}")),
        );
    }

    // Single middle-dot metadata split: `"Thread moved · Demo Workstation"`
    if let Some((head, tail)) = trimmed.split_once(" · ") {
        let head = head.trim();
        let tail = tail.trim();
        if !head.is_empty() && !tail.is_empty() && !tail.contains(" · ") {
            let tone = match tone_for_single_line(head) {
                ToastTone::Micro => ToastTone::Info,
                other => other,
            };
            return (tone, head.to_owned(), Some(tail.to_owned()));
        }
    }

    (tone_for_single_line(trimmed), trimmed.to_owned(), None)
}

fn tone_for_single_line(text: &str) -> ToastTone {
    let lower = text.to_ascii_lowercase();
    if text.ends_with('…')
        || text.ends_with("...")
        || lower.starts_with("started ")
        || lower.starts_with("launched ")
        || lower.starts_with("queued ")
    {
        return ToastTone::Live;
    }
    if is_micro_confirmation(&lower, text) {
        return ToastTone::Micro;
    }
    if lower.starts_with("linked ")
        || lower.starts_with("saved ")
        || lower.starts_with("created ")
        || lower.starts_with("reviewed ")
        || lower.starts_with("sent ")
        || lower.starts_with("merged ")
        || lower.starts_with("approved ")
        || lower.starts_with("committed ")
        || lower.starts_with("pushed ")
    {
        return ToastTone::Success;
    }
    ToastTone::Info
}

fn is_micro_confirmation(lower: &str, raw: &str) -> bool {
    lower.starts_with("copied")
        || lower.ends_with(" copied")
        || matches!(
            lower,
            "draft stashed"
                | "previous draft stashed"
                | "marked thread read"
                | "marked thread unread"
                | "marked side chat read"
                | "marked side chat unread"
                | "marked event read"
                | "marked event unread"
                | "thread woken"
                | "comment posted"
                | "scheduled task saved"
                | "provider updated"
                | "refreshed providers"
                | "project removed"
                | "webhook token rotated"
                | "webhook token rotated (demo)"
                | "workflow resumed"
                | "workflow cancelled"
                | "scheduled task deleted"
                | "saved annotated screenshot"
        )
        || (raw.chars().count() <= 24 && !raw.contains('.') && !raw.contains('“'))
}

impl AppState {
    fn is_toast_timer_paused(&self) -> bool {
        self.toasts.hovered || self.toasts.tray_open
    }

    fn apply_toast_pause_transition(&mut self, was_paused: bool) {
        let now_paused = self.is_toast_timer_paused();
        if was_paused == now_paused {
            return;
        }
        let now = Instant::now();
        if now_paused {
            for item in &mut self.toasts.items {
                if let Some(dl) = item.expires_at.take() {
                    item.remaining = dl.saturating_duration_since(now);
                }
            }
        } else {
            for item in &mut self.toasts.items {
                let resume = item.remaining.max(HOVER_RESUME_GRACE);
                item.remaining = resume;
                item.expires_at = Some(now + resume);
            }
        }
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    fn record_notification_history(
        &mut self,
        id: u64,
        tone: ToastTone,
        title: String,
        subtitle: Option<String>,
        raw_message: String,
        action: Option<ToastAction>,
    ) {
        let recorded_at_epoch_ms = self.adjusted_epoch_ms();
        // Routine micro-confirmations already confirm inline in the toolbar, so keep them
        // retrievable in recent history without leaving a nagging unread dot on the bell.
        let unread = !self.toasts.tray_open && !(tone == ToastTone::Micro && action.is_none());

        if let Some(front) = self.toasts.history.front_mut()
            && front.raw_message == raw_message
            && front.action == action
        {
            front.id = id;
            front.tone = tone;
            front.title = title;
            front.subtitle = subtitle;
            front.recorded_at_epoch_ms = recorded_at_epoch_ms;
            front.unread |= unread;
            return;
        }

        self.toasts.history.push_front(NotificationHistoryItem {
            id,
            tone,
            title,
            subtitle,
            raw_message,
            action,
            recorded_at_epoch_ms,
            unread,
        });
        while self.toasts.history.len() > MAX_NOTIFICATION_HISTORY {
            self.toasts.history.pop_back();
        }
    }

    fn mark_history_read_by_id(&mut self, id: u64) {
        if let Some(entry) = self.toasts.history.iter_mut().find(|h| h.id == id) {
            entry.unread = false;
        }
    }

    pub fn mark_notifications_read(&mut self) {
        for entry in &mut self.toasts.history {
            entry.unread = false;
        }
    }

    /// Number of unread recent notices in the bell tray (excluding currently peeking alerts).
    pub fn unread_notification_count(&self) -> usize {
        self.toasts.history.iter().filter(|h| h.unread).count()
    }

    pub fn notification_history(&self) -> &VecDeque<NotificationHistoryItem> {
        &self.toasts.history
    }

    pub fn toggle_notifications_tray(&mut self) {
        self.clear_active_tooltip();
        let was_paused = self.is_toast_timer_paused();
        self.toasts.tray_open = !self.toasts.tray_open;
        if self.toasts.tray_open {
            self.mark_notifications_read();
            self.nav_server_menu_open = false;
            self.host_pressure_popover_open = false;
            self.usage_bar.popover_open = false;
            self.master_feed.working_popover_open = false;
        }
        self.apply_toast_pause_transition(was_paused);
    }

    pub fn close_notifications_tray(&mut self) {
        if !self.toasts.tray_open {
            return;
        }
        let was_paused = self.is_toast_timer_paused();
        self.toasts.tray_open = false;
        self.apply_toast_pause_transition(was_paused);
    }

    /// Whether a persistent alert (error, host freeze, or non-docked offline banner) is active.
    pub fn has_floating_alert_banner(&self) -> bool {
        self.error_banner.is_some()
            || self.host_freeze_toast.is_some()
            || (!self.shows_composer_offline_banner() && self.offline_banner_copy().is_some())
    }

    /// When solo and the main toolbar has room, a quiet micro-confirmation morphs inline into the
    /// toolbar bell slot instead of floating over the workspace canvas.
    pub fn inline_micro_toast(&self, toolbar_w: f32) -> Option<ToastItem> {
        if toolbar_w < INLINE_MICRO_MIN_W
            || self.toasts.tray_open
            || self.has_blocking_modal()
            || self.is_master_new_work_popup_visible()
            || self.has_floating_alert_banner()
        {
            return None;
        }
        let visible = self.visible_toasts();
        if visible.len() != 1 {
            return None;
        }
        let only = visible.into_iter().next()?;
        (only.tone == ToastTone::Micro && only.subtitle.is_none() && only.action.is_none())
            .then_some(only)
    }

    /// Whether the floating peek stack beneath the toolbar bell is currently mounted.
    pub fn has_peeking_toast_layer(&self, toolbar_w: f32) -> bool {
        if self.toasts.tray_open {
            return false;
        }
        if self.has_floating_alert_banner() {
            return true;
        }
        !self.visible_toasts().is_empty() && self.inline_micro_toast(toolbar_w).is_none()
    }

    fn sync_legacy_notice_fields(&mut self) {
        if let Some(front) = self.toasts.items.back() {
            self.notice_banner = Some(front.raw_message.clone());
            self.notice_banner_expires_at = front.expires_at;
            match front.action {
                Some(ToastAction::UndoSidebar(uid)) => {
                    self.notice_banner_undo_id = Some(uid);
                    self.notice_banner_undo_for = Some(front.raw_message.clone());
                }
                _ => {
                    self.notice_banner_undo_id = None;
                    self.notice_banner_undo_for = None;
                }
            }
        } else {
            self.notice_banner = None;
            self.notice_banner_expires_at = None;
            self.notice_banner_undo_id = None;
            self.notice_banner_undo_for = None;
            self.toasts.hovered = false;
        }
    }

    fn schedule_next_toast_wake(&self) {
        let now = Instant::now();
        let mut earliest: Option<Instant> = None;
        if !self.is_toast_timer_paused() {
            for item in &self.toasts.items {
                if let Some(dl) = item.expires_at {
                    earliest = Some(earliest.map_or(dl, |e| e.min(dl)));
                }
            }
        }
        if let Some(pulse) = self.toasts.working_pill_pulse_until {
            earliest = Some(earliest.map_or(pulse, |e| e.min(pulse)));
        }
        if let Some(target) = earliest {
            let delay = target.saturating_duration_since(now) + Duration::from_millis(50);
            self.schedule_banner_wake(delay);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_toast(
        &mut self,
        tone: ToastTone,
        title: String,
        subtitle: Option<String>,
        raw_message: String,
        action: Option<ToastAction>,
        ttl: Duration,
        pulses_working_on_expire: bool,
    ) {
        let now = Instant::now();
        let paused = self.is_toast_timer_paused();
        let expires_at = (!paused).then_some(now + ttl);

        // Refresh in place if an identical toast is already at the top of the stack.
        if let Some(top) = self.toasts.items.back_mut()
            && top.raw_message == raw_message
            && top.action == action
        {
            let id = top.id;
            top.tone = tone;
            top.title = title.clone();
            top.subtitle = subtitle.clone();
            top.remaining = ttl;
            top.expires_at = expires_at;
            top.pulses_working_on_expire |= pulses_working_on_expire;
            self.record_notification_history(id, tone, title, subtitle, raw_message, action);
            self.sync_legacy_notice_fields();
            self.schedule_next_toast_wake();
            return;
        }

        // Ephemeral micro-confirmations (e.g. "Copied…", "Marked read" -> "Marked unread")
        // replace any prior micro-confirmation rather than piling up stale toggle acks.
        if tone == ToastTone::Micro && action.is_none() {
            self.toasts
                .items
                .retain(|item| !(item.tone == ToastTone::Micro && item.action.is_none()));
        }

        let id = self.toasts.alloc_id();
        self.toasts.items.push_back(ToastItem {
            id,
            tone,
            title: title.clone(),
            subtitle: subtitle.clone(),
            raw_message: raw_message.clone(),
            action: action.clone(),
            remaining: ttl,
            expires_at,
            pulses_working_on_expire,
        });
        while self.toasts.items.len() > MAX_VISIBLE_TOASTS {
            self.toasts.items.pop_front();
        }
        self.record_notification_history(id, tone, title, subtitle, raw_message, action);
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    /// Standard notice toast (auto-classified into Micro / Info / Live / Success).
    pub fn set_notice_banner(&mut self, msg: impl Into<String>) {
        let raw = crate::protocol::redact_sensitive_text(&msg.into());
        let (tone, title, subtitle) = classify_notice_message(&raw);
        let ttl = match tone {
            ToastTone::Micro => TTL_MICRO,
            ToastTone::Live => TTL_LIVE,
            ToastTone::Info | ToastTone::Success => TTL_INFO,
        };
        let pulses = tone == ToastTone::Live
            && (raw.contains("in background") || raw.starts_with("Started parallel batch"));
        self.push_toast(tone, title, subtitle, raw, None, ttl, pulses);
    }

    /// Rich background thread launch toast with an `Open ↗` action and Hub `working`-pill pulse.
    pub fn set_background_launch_toast(
        &mut self,
        title: impl Into<String>,
        env_label: Option<&str>,
        env_id: String,
        thread_id: Option<String>,
        raw_message: impl Into<String>,
    ) {
        let raw = crate::protocol::redact_sensitive_text(&raw_message.into());
        let title = crate::protocol::redact_sensitive_text(&title.into());
        let subtitle = match env_label.map(str::trim).filter(|s| !s.is_empty()) {
            Some(env) => format!("Running in background · {env}"),
            None => "Running in background".to_owned(),
        };
        let action = thread_id
            .filter(|id| !id.trim().is_empty())
            .map(|thread_id| ToastAction::OpenThread { env_id, thread_id });
        self.push_toast(
            ToastTone::Live,
            title,
            Some(subtitle),
            raw,
            action,
            TTL_LIVE,
            true,
        );
    }

    /// Notice toast linked to an existing thread so the user can jump straight to it via `Open ↗`.
    pub fn set_thread_notice_toast(
        &mut self,
        msg: impl Into<String>,
        env_id: String,
        thread_id: String,
    ) {
        let raw = crate::protocol::redact_sensitive_text(&msg.into());
        let (tone, title, subtitle) = classify_notice_message(&raw);
        let tone = if tone == ToastTone::Micro {
            ToastTone::Info
        } else {
            tone
        };
        let action = (!thread_id.trim().is_empty())
            .then_some(ToastAction::OpenThread { env_id, thread_id });
        self.push_toast(tone, title, subtitle, raw, action, TTL_LIVE, false);
    }

    /// Notice toast announcing an agent-opened browser page, carrying an inline `Show` action.
    pub fn set_browser_page_notice_toast(&mut self, msg: impl Into<String>) {
        let raw = crate::protocol::redact_sensitive_text(&msg.into());
        self.push_toast(
            ToastTone::Info,
            raw.clone(),
            None,
            raw,
            Some(ToastAction::OpenBrowser),
            TTL_LIVE,
            false,
        );
    }

    /// Notice toast with an inline `Undo` button bound to the latest sidebar group/park undo entry.
    pub fn set_group_undo_notice_banner(&mut self, msg: impl Into<String>) {
        let entry_id = self.sidebar_group_undo_stack.last().map(|e| e.id);
        let raw = crate::protocol::redact_sensitive_text(&msg.into());
        let (_, title, subtitle) = classify_notice_message(&raw);
        self.push_toast(
            ToastTone::Info,
            title,
            subtitle,
            raw,
            entry_id.map(ToastAction::UndoSidebar),
            TTL_UNDO,
            false,
        );
    }

    pub fn clear_notice_banner(&mut self) {
        self.toasts.items.clear();
        self.mark_notifications_read();
        self.sync_legacy_notice_fields();
    }

    /// Dismisses a single active peeking toast by id (retaining it read in bell history),
    /// or clears a synthetic legacy notice when `id == 0`.
    pub fn dismiss_toast(&mut self, id: u64) {
        if id == 0 {
            self.clear_notice_banner();
            return;
        }
        let mut pulsed = false;
        if let Some(pos) = self.toasts.items.iter().position(|t| t.id == id)
            && let Some(removed) = self.toasts.items.remove(pos)
        {
            pulsed = removed.pulses_working_on_expire;
        }
        self.mark_history_read_by_id(id);
        if pulsed {
            self.trigger_working_pill_pulse();
        }
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    /// Permanently removes a notification from both the active peek queue and bell history.
    pub fn dismiss_history_notification(&mut self, id: u64) {
        if id == 0 {
            self.clear_notice_banner();
            return;
        }
        self.toasts.items.retain(|t| t.id != id);
        self.toasts.history.retain(|h| h.id != id);
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    pub fn clear_all_toasts(&mut self) {
        self.toasts.items.clear();
        self.mark_notifications_read();
        self.sync_legacy_notice_fields();
    }

    pub fn clear_notification_history(&mut self) {
        self.toasts.items.clear();
        self.toasts.history.clear();
        self.sync_legacy_notice_fields();
    }

    /// Pauses all active toast timers while hovered and resumes with a brief grace period on leave.
    pub fn set_toast_stack_hovered(&mut self, hovered: bool) {
        if self.toasts.hovered == hovered {
            return;
        }
        let was_paused = self.is_toast_timer_paused();
        self.toasts.hovered = hovered;
        self.apply_toast_pause_transition(was_paused);
    }

    /// Executes a notification's primary CTA (`Open ↗`, `Undo`, `Show`) from either an active
    /// peek card or the bell history tray.
    pub fn trigger_toast_action(&mut self, id: u64, tx: &mut Tx) {
        let action = if id == 0 {
            self.announces_page().then_some(ToastAction::OpenBrowser)
        } else {
            self.toasts
                .items
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.action.clone())
                .or_else(|| {
                    self.toasts
                        .history
                        .iter()
                        .find(|h| h.id == id)
                        .and_then(|h| h.action.clone())
                })
        };
        let Some(action) = action else {
            return;
        };
        self.close_notifications_tray();
        self.mark_history_read_by_id(id);
        match action {
            ToastAction::OpenThread { env_id, thread_id } => {
                self.dismiss_toast_without_pulse(id);
                if self.active_tab == WorkspaceTab::Master {
                    self.push_master_sheet_thread(env_id, thread_id);
                } else {
                    let focused =
                        crate::app::master_feed::norm_env_id(&self.environment.environment_id);
                    let target = crate::app::master_feed::norm_env_id(&env_id);
                    if target.is_empty() || target == focused {
                        self.select_thread(thread_id);
                        self.switch_tab(WorkspaceTab::Chat);
                    } else {
                        let _ = self.focus_environment(&env_id, Some(thread_id));
                        self.switch_tab(WorkspaceTab::Chat);
                    }
                }
                self.apply_pending_layout_effects(tx);
            }
            ToastAction::UndoSidebar(undo_id) => {
                self.dismiss_toast_without_pulse(id);
                self.toasts.history.retain(|h| h.id != id);
                self.undo_sidebar_entry_by_id(undo_id);
            }
            ToastAction::OpenBrowser => {
                self.dismiss_toast_without_pulse(id);
                self.open_right_panel_browser();
            }
        }
    }

    pub(super) fn dismiss_undo_sidebar_toast(&mut self, undo_id: u64) {
        let before_items = self.toasts.items.len();
        self.toasts
            .items
            .retain(|t| t.action != Some(ToastAction::UndoSidebar(undo_id)));
        self.toasts
            .history
            .retain(|h| h.action != Some(ToastAction::UndoSidebar(undo_id)));
        if self.toasts.items.len() != before_items {
            self.sync_legacy_notice_fields();
            self.schedule_next_toast_wake();
        }
    }

    fn dismiss_toast_without_pulse(&mut self, id: u64) {
        if id == 0 {
            self.clear_notice_banner();
            return;
        }
        if let Some(pos) = self.toasts.items.iter().position(|t| t.id == id) {
            self.toasts.items.remove(pos);
        }
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    fn trigger_working_pill_pulse(&mut self) {
        let now = Instant::now();
        self.toasts.working_pill_pulse_until = Some(now + WORKING_PILL_PULSE);
        self.schedule_banner_wake(WORKING_PILL_PULSE + Duration::from_millis(50));
    }

    pub fn is_working_pill_pulsing(&self) -> bool {
        self.toasts
            .working_pill_pulse_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Active toasts in display order (oldest first, newest/front last). Also covers any caller
    /// that wrote `self.notice_banner = Some(...)` directly without going through `set_notice_banner`.
    pub fn visible_toasts(&self) -> Vec<ToastItem> {
        if !self.toasts.items.is_empty() {
            return self.toasts.items.iter().cloned().collect();
        }
        let Some(raw) = self.notice_banner.as_ref() else {
            return Vec::new();
        };
        let (tone, title, subtitle) = classify_notice_message(raw);
        let action = if let Some(uid) = self.notice_banner_undo_id
            && self.notice_banner_undo_for.as_deref() == Some(raw.as_str())
        {
            Some(ToastAction::UndoSidebar(uid))
        } else if self.announces_page() {
            Some(ToastAction::OpenBrowser)
        } else {
            None
        };
        vec![ToastItem {
            id: 0,
            tone,
            title,
            subtitle,
            raw_message: raw.clone(),
            action,
            remaining: TTL_INFO,
            expires_at: self.notice_banner_expires_at,
            pulses_working_on_expire: false,
        }]
    }

    /// Expires finished toasts and clears the Hub `working`-pill handoff pulse once elapsed.
    pub fn poll_banners(&mut self) -> bool {
        let now = Instant::now();
        let mut dirty = false;

        if self
            .toasts
            .working_pill_pulse_until
            .is_some_and(|until| now >= until)
        {
            self.toasts.working_pill_pulse_until = None;
            dirty = true;
        }
        if self
            .host_freeze_toast_expires_at
            .is_some_and(|dl| now >= dl)
        {
            self.clear_host_freeze_toast();
            dirty = true;
        }

        // Respect direct test overrides of `self.notice_banner_expires_at = Some(past_or_now)`.
        let legacy_front_expired = self.notice_banner_expires_at.is_some_and(|dl| now >= dl);

        if !self.toasts.items.is_empty() {
            if legacy_front_expired
                && let Some(front) = self.toasts.items.back()
                && front.expires_at.is_none_or(|dl| now < dl)
            {
                let pulsed = self
                    .toasts
                    .items
                    .iter()
                    .any(|item| item.pulses_working_on_expire);
                self.toasts.items.clear();
                if pulsed {
                    self.trigger_working_pill_pulse();
                }
                dirty = true;
            }
            if !self.is_toast_timer_paused() {
                let mut pulsed = false;
                let before = self.toasts.items.len();
                self.toasts.items.retain(|item| {
                    let expired = item.expires_at.is_some_and(|dl| now >= dl);
                    if expired && item.pulses_working_on_expire {
                        pulsed = true;
                    }
                    !expired
                });
                if self.toasts.items.len() != before {
                    dirty = true;
                    if pulsed {
                        self.trigger_working_pill_pulse();
                    }
                }
            }
            if dirty {
                self.sync_legacy_notice_fields();
                self.schedule_next_toast_wake();
            }
        } else if legacy_front_expired {
            self.clear_notice_banner();
            dirty = true;
        }

        dirty
    }
}

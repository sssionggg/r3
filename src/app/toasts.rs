#![forbid(unsafe_code)]

//! Structured in-app toast queue with severity tiers, typed actions, hover-to-pause timers,
//! and Hub `working`-pill handoff pulsing for background thread launches.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rune::Tx;

use super::{AppState, WorkspaceTab};

/// Maximum number of concurrent non-error toasts retained in the floating island stack.
pub const MAX_VISIBLE_TOASTS: usize = 3;

const TTL_MICRO: Duration = Duration::from_millis(2600);
const TTL_INFO: Duration = Duration::from_secs(4);
const TTL_LIVE: Duration = Duration::from_secs(5);
const TTL_UNDO: Duration = Duration::from_secs(5);
const HOVER_RESUME_GRACE: Duration = Duration::from_millis(1400);
const WORKING_PILL_PULSE: Duration = Duration::from_millis(1500);

/// Visual weight and lifecycle semantics of a toast in the centered floating island stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToastTone {
    /// Quiet micro-confirmation (`Copied…`, `Marked read`, `Draft stashed`): compact pill.
    Micro,
    /// Standard structured notice (`Thread moved`, `Scheduled task saved`, undoable changes).
    Info,
    /// Active background work or in-flight operation (spinner glyph).
    Live,
    /// Explicit positive confirmation with green dot.
    Success,
}

/// Interactive CTA carried directly by a toast item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ToastAction {
    /// Jump straight to a thread (opens Hub slide-over sheet when on Hub, or Chat otherwise).
    OpenThread { env_id: String, thread_id: String },
    /// Revert a sidebar grouping / park action (`⌘Z`).
    UndoSidebar(u64),
    /// Open the right-panel browser for a page an agent just revealed.
    OpenBrowser,
}

/// One structured toast in the floating island queue.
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

/// Queue state owned by [`AppState`].
#[derive(Default)]
pub struct ToastStackState {
    /// Oldest at front, newest/primary toast at back.
    pub items: VecDeque<ToastItem>,
    pub next_id: u64,
    pub hovered: bool,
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
/// automatically gain crisp two-line hierarchy and compact micro-pill treatment.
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
        return (ToastTone::Info, head.trim().to_owned(), Some("Press ⌘Z to undo".to_owned()));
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
        if !self.toasts.hovered {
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
        let expires_at = (!self.toasts.hovered).then_some(now + ttl);

        // Refresh in place if an identical toast is already at the top of the stack.
        if let Some(top) = self.toasts.items.back_mut()
            && top.raw_message == raw_message
            && top.action == action
        {
            top.tone = tone;
            top.title = title;
            top.subtitle = subtitle;
            top.remaining = ttl;
            top.expires_at = expires_at;
            top.pulses_working_on_expire |= pulses_working_on_expire;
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
            title,
            subtitle,
            raw_message,
            action,
            remaining: ttl,
            expires_at,
            pulses_working_on_expire,
        });
        while self.toasts.items.len() > MAX_VISIBLE_TOASTS {
            self.toasts.items.pop_front();
        }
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
        self.sync_legacy_notice_fields();
    }

    /// Dismisses a single toast by id (or clears a synthetic legacy notice when `id == 0`).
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
        if pulsed {
            self.trigger_working_pill_pulse();
        }
        self.sync_legacy_notice_fields();
        self.schedule_next_toast_wake();
    }

    pub fn clear_all_toasts(&mut self) {
        self.toasts.items.clear();
        self.sync_legacy_notice_fields();
    }

    /// Pauses all active toast timers while hovered and resumes with a brief grace period on leave.
    pub fn set_toast_stack_hovered(&mut self, hovered: bool) {
        if self.toasts.hovered == hovered {
            return;
        }
        self.toasts.hovered = hovered;
        let now = Instant::now();
        if hovered {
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

    /// Executes the toast's primary CTA (`Open ↗`, `Undo`, `Show`) and removes that toast.
    pub fn trigger_toast_action(&mut self, id: u64, tx: &mut Tx) {
        let action = if id == 0 {
            self.announces_page().then_some(ToastAction::OpenBrowser)
        } else {
            self.toasts
                .items
                .iter()
                .find(|t| t.id == id)
                .and_then(|t| t.action.clone())
        };
        let Some(action) = action else {
            return;
        };
        match action {
            ToastAction::OpenThread { env_id, thread_id } => {
                self.dismiss_toast_without_pulse(id);
                if self.active_tab == WorkspaceTab::Master {
                    self.push_master_sheet_thread(env_id, thread_id);
                } else {
                    let focused = crate::app::master_feed::norm_env_id(&self.environment.environment_id);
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
                self.undo_sidebar_entry_by_id(undo_id);
            }
            ToastAction::OpenBrowser => {
                self.dismiss_toast_without_pulse(id);
                self.open_right_panel_browser();
            }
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
            if !self.toasts.hovered {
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

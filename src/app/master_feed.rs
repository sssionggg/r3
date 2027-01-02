#![forbid(unsafe_code)]

//! App-global Master Control Center stream, Option D Split Rail state, inline approval expansion,
//! waiting-thread & preview prefetch queue, on-demand `+ New work` / `↪ Reply` composer banners,
//! keyboard triage (`j`/`k`/`r`/`e`/`Enter`), PR/CI high-signal flip detection, and metadata-only
//! local journal (`master-stream.json`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::attention::{AttentionItem, AttentionKind};
use super::types::{
    ComposerMenuAction, ComposerMenuItem, ComposerTrigger, ComposerTriggerKind,
};
use super::work_news::{EnvThreadKey, Why};
use super::{
    ActiveModal, AppState, ComposerAttachment, ComposerAttachmentStatus, Reach, WorkspaceTab,
};
use crate::client::ClientCommand;
use crate::hub_events::{
    CustomEventAction, CustomEventInput, CustomEventLevel, HUB_EVENTS_FILE, HubCustomEvent,
    HubEventProvenance, HubInboxWatcher, HubRoute, PersistedHubEvents, SuppressedThreadRun,
    content_fingerprint, default_inbox_dir, find_hub_event_blocks, mentions_hub_event, source_of,
    validate_http_url,
};
use crate::protocol::{
    ChatAttachmentSummary, ModelSelection, PendingBackgroundTaskSummary, ProjectEntry,
    ProjectShell, PullRequestEntry, ServerProvider, ThreadShell, TimelineItem, ToolActivityKind,
    VcsRef, is_runtime_request_pending, looks_like_shell_command, parse_iso8601_utc_ms,
    single_line_title, summarize_command_activity,
};
use crate::storage::{app_file_path, load_json_from, write_private_atomic};
use crate::tracked::TrackedVec;

const MASTER_STREAM_FILE: &str = "master-stream.json";
const MAX_FEED_ENTRIES: usize = 1000;
const MAX_CUSTOM_EVENTS: usize = 250;
const MAX_PROCESSED_HUB_MESSAGES: usize = 500;
const MAX_SUPPRESSED_RUNS: usize = 250;
const FEED_RETENTION_MS: i64 = 14 * 24 * 60 * 60 * 1000;
const MAX_CONCURRENT_PREFETCHES: usize = 4;
const MAX_PREVIEW_PREFETCH_BATCH: usize = 32;
const MAX_CACHED_TAKEAWAYS: usize = 256;
/// Sentinel stamp for takeaways captured while a thread is still running or from a stale timeline
/// slice: keeps readable fallback text without blocking preview prefetch once the run completes.
const INCOMPLETE_TAKEAWAY_STAMP: &str = "\0incomplete";
/// Minimum width of the docked Hub stream column beside an open sheet.
pub const HUB_DOCK_MIN_W: f32 = 320.0;
/// Minimum width reserved for the docked sheet beside the Hub stream.
pub const HUB_DOCK_MIN_SHEET_W: f32 = 460.0;

/// Lightweight in-memory takeaway summary for a Hub thread row.
///
/// Retained independently of heavy `timelines` and `cached_thread_pages` (LRU 24) so memory
/// pressure sweeps, LRU eviction, and same-environment reconnects never wipe row descriptions.
/// Kept strictly in memory (never persisted to disk).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CachedTakeaway {
    pub stamp: String,
    pub assistant: Option<String>,
    pub plan: Option<String>,
}

fn strip_markdown_inline(stripped: &str) -> String {
    let mut cleaned = String::with_capacity(stripped.len());
    let chars: Vec<char> = stripped.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some(close_br) = chars[i + 1..].iter().position(|&ch| ch == ']')
        {
            let br_idx = i + 1 + close_br;
            if br_idx + 1 < chars.len()
                && chars[br_idx + 1] == '('
                && let Some(close_p) = chars[br_idx + 2..].iter().position(|&ch| ch == ')')
            {
                for &c in &chars[i + 1..br_idx] {
                    if c != '*' && c != '`' {
                        cleaned.push(c);
                    }
                }
                i = br_idx + 2 + close_p + 1;
                continue;
            }
        }
        let c = chars[i];
        if c != '*' && c != '`' {
            cleaned.push(c);
        }
        i += 1;
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_preamble_line(raw_trimmed: &str, cleaned: &str) -> bool {
    if raw_trimmed.starts_with('#') {
        return true;
    }
    if raw_trimmed.starts_with("**")
        && raw_trimmed.ends_with("**")
        && raw_trimmed.len() > 4
        && !raw_trimmed[2..raw_trimmed.len() - 2].contains("**")
    {
        return true;
    }
    let lower = cleaned.to_ascii_lowercase();
    if lower.ends_with(':') && cleaned.len() <= 48 {
        return true;
    }
    lower.starts_with("executive summary")
        || lower.starts_with("council verdict")
        || lower == "summary"
        || lower == "overview"
        || lower == "tl;dr"
        || lower == "what changed"
        || lower == "result"
        || lower == "verdict"
}

/// Deterministic 1-line takeaway extractor: skips markdown headings, rules, and boilerplate
/// preambles (`Executive Summary`, `Council Verdict`, etc.) when substantive prose follows, and
/// returns the first clean takeaway line without chaining multiple headings with ` · `.
pub(crate) fn clean_preview_excerpt(raw: &str, max_chars: usize) -> String {
    let mut fallback: Option<String> = None;
    let mut best: Option<String> = None;
    let mut in_fence = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        if trimmed
            .chars()
            .all(|ch| matches!(ch, '-' | '_' | '*' | '=' | '─' | '—' | ' '))
        {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches('#')
            .trim_start_matches(['-', '*', '>', '•'])
            .trim();
        if stripped.is_empty() {
            continue;
        }
        let mut collapsed = strip_markdown_inline(stripped);
        if collapsed.is_empty() {
            continue;
        }
        // Strip leading `"Short answer:"` / `"TL;DR:"` label prefixes while keeping the answer.
        for prefix in [
            "Short answer:",
            "Short answer —",
            "TL;DR:",
            "TL;DR —",
            "Bottom line:",
        ] {
            if let Some(rest) = collapsed
                .strip_prefix(prefix)
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                collapsed = rest.to_owned();
                break;
            }
        }
        if fallback.is_none() {
            fallback = Some(collapsed.clone());
        }
        if is_preamble_line(trimmed, &collapsed) {
            continue;
        }
        best = Some(collapsed);
        break;
    }

    let chosen = best.or(fallback).unwrap_or_default();
    let trimmed = chosen.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    for ch in trimmed.chars().take(max_chars) {
        out.push(ch);
    }
    if let Some(last_space) = out.rfind(' ')
        && last_space > max_chars / 2
    {
        out.truncate(last_space);
    }
    format!("{}…", out.trim_end_matches([' ', '.', ',', ';', ':', '·']))
}

/// Extracts the latest clean assistant takeaway line from a timeline slice.
pub(crate) fn extract_assistant_takeaway_from_items(items: &[TimelineItem]) -> Option<String> {
    for item in items.iter().rev() {
        if let TimelineItem::AssistantMessage { text: body, .. } = item
            && !body.trim().is_empty()
        {
            let ex = clean_preview_excerpt(body, 140);
            if !ex.is_empty() {
                return Some(ex);
            }
        }
    }
    None
}

/// Extracts the latest clean proposed-plan (or fallback assistant) takeaway line from a slice.
pub(crate) fn extract_plan_takeaway_from_items(items: &[TimelineItem]) -> Option<String> {
    for item in items.iter().rev() {
        match item {
            TimelineItem::ProposedPlan { markdown, .. } if !markdown.trim().is_empty() => {
                let ex = clean_preview_excerpt(markdown, 140);
                if !ex.is_empty() {
                    return Some(ex);
                }
            }
            TimelineItem::AssistantMessage { text: body, .. } if !body.trim().is_empty() => {
                let ex = clean_preview_excerpt(body, 140);
                if !ex.is_empty() {
                    return Some(ex);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extracts a concise single-line thinking hint from a reasoning block (preferring the latest
/// markdown heading outside fenced code blocks, falling back to `"Thinking…"`).
fn extract_reasoning_step(body: &str, streaming: bool) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return streaming.then(|| "Thinking…".to_owned());
    }
    let mut in_fence = false;
    let mut latest_heading: Option<String> = None;
    let mut latest_prose: Option<String> = None;
    for line in trimmed.lines() {
        let lt = line.trim();
        if lt.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || lt.is_empty() {
            continue;
        }
        let is_heading = (lt.starts_with("**") && lt.ends_with("**") && lt.len() > 4)
            || lt.starts_with('#');
        let cleaned = clean_preview_excerpt(lt, 115);
        if cleaned.is_empty() {
            continue;
        }
        if is_heading {
            latest_heading = Some(cleaned);
        } else if !looks_like_shell_command(&cleaned) {
            latest_prose = Some(cleaned);
        }
    }
    if let Some(hint) = latest_heading.or(latest_prose) {
        if hint.eq_ignore_ascii_case("thinking") {
            return Some("Thinking…".to_owned());
        }
        return Some(hint);
    }
    streaming.then(|| "Thinking…".to_owned())
}

/// Summarizes a pending background task for Hub's running-row subtitle without leaking raw shell
/// commands (which servers populate into `description` when a command item has no explicit title).
pub(crate) fn summarize_background_task_step(
    task: &PendingBackgroundTaskSummary,
) -> Option<String> {
    if task.task_id.starts_with("pull-request-watch:") {
        return Some(
            task.description
                .as_deref()
                .map(|d| clean_preview_excerpt(d, 120))
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| "Watching pull request".to_owned()),
        );
    }
    match task.kind.as_str() {
        "command" | "monitor" => {
            let fallback_noun = if task.kind == "monitor" {
                "monitor"
            } else {
                "command"
            };
            Some(summarize_command_activity(
                task.description.as_deref(),
                None,
                task.command.as_deref().unwrap_or(""),
                true,
                fallback_noun,
            ))
        }
        "subagent" => task
            .description
            .as_deref()
            .map(|d| clean_preview_excerpt(d, 120))
            .filter(|d| !d.is_empty()),
        _ => {
            if let Some(desc) = task
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if looks_like_shell_command(desc) {
                    return Some(summarize_command_activity(
                        Some(desc),
                        None,
                        task.command.as_deref().unwrap_or(""),
                        true,
                        "command",
                    ));
                }
                let ex = clean_preview_excerpt(desc, 120);
                if !ex.is_empty() {
                    return Some(ex);
                }
            }
            task.command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|cmd| summarize_command_activity(None, None, cmd, true, "command"))
        }
    }
}

/// Extracts the latest live activity step from a running thread's timeline slice (stopping at the
/// most recent user prompt so stale previous-turn tool calls are never shown).
pub(crate) fn extract_running_step_from_items(items: &[TimelineItem]) -> Option<String> {
    for item in items.iter().rev() {
        match item {
            TimelineItem::UserMessage { .. } => break,
            TimelineItem::AssistantMessage {
                text: body,
                streaming: true,
                ..
            } if !body.trim().is_empty() => {
                let ex = clean_preview_excerpt(body, 120);
                if !ex.is_empty() {
                    return Some(ex);
                }
            }
            TimelineItem::AssistantMessage {
                streaming: false, ..
            } => break,
            TimelineItem::Reasoning {
                text: body,
                streaming,
                ..
            } => {
                if let Some(step) = extract_reasoning_step(body, *streaming) {
                    return Some(step);
                }
            }
            TimelineItem::CommandExecution(cmd) => {
                return Some(summarize_command_activity(
                    cmd.description.as_deref(),
                    cmd.title.as_deref(),
                    &cmd.command,
                    cmd.running,
                    "command",
                ));
            }
            TimelineItem::FileChange(fc) => {
                let raw = fc.file_name.trim();
                let file = if raw.starts_with('/') || raw.contains(":\\") {
                    raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim()
                } else {
                    raw
                };
                if !file.is_empty() {
                    return Some(format!("Editing {file}"));
                }
            }
            TimelineItem::ToolCall {
                kind,
                title,
                detail,
                running,
                ..
            } => {
                if *kind == ToolActivityKind::Command {
                    return Some(summarize_command_activity(
                        None,
                        Some(title),
                        detail.as_deref().unwrap_or(""),
                        *running,
                        "command",
                    ));
                }
                let t = clean_preview_excerpt(title, 80);
                let d = detail
                    .as_deref()
                    .map(|s| clean_preview_excerpt(s, 70))
                    .filter(|s| !s.is_empty());
                let dup_basename = d.as_deref().is_some_and(|raw| {
                    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
                    !base.is_empty() && t.ends_with(base)
                });
                let combined = match (t.is_empty(), d) {
                    (false, Some(d)) if !d.eq_ignore_ascii_case(&t) && !dup_basename => {
                        format!("{t} · {d}")
                    }
                    (false, _) => t,
                    (true, Some(d)) => d,
                    (true, None) => String::new(),
                };
                if !combined.is_empty() {
                    return Some(combined);
                }
            }
            TimelineItem::Subagent(sub) => {
                let prog = sub
                    .progress
                    .as_deref()
                    .map(|p| clean_preview_excerpt(p, 100))
                    .filter(|p| !p.is_empty());
                if let Some(p) = prog {
                    return Some(p);
                }
                let title = clean_preview_excerpt(&sub.title, 100);
                if !title.is_empty() {
                    return Some(format!("Subagent: {title}"));
                }
            }
            TimelineItem::TodoList { steps, .. } => {
                if let Some(active) = steps.iter().find(|st| {
                    matches!(
                        st.status.to_ascii_lowercase().as_str(),
                        "in_progress" | "in-progress" | "running" | "active"
                    )
                }) {
                    let ex = clean_preview_excerpt(&active.step, 120);
                    if !ex.is_empty() {
                        return Some(ex);
                    }
                }
            }
            TimelineItem::Compaction { status, .. } if status == "running" => {
                return Some("Compacting context…".to_owned());
            }
            _ => {}
        }
    }
    None
}

/// Stable per-run stamp identifying which run a thread's cached preview corresponds to.
pub(crate) fn thread_preview_stamp(thr: &ThreadShell) -> String {
    thr.latest_run_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&thr.updated_at)
        .to_owned()
}

/// Sentinel `env_id` identifying a standalone custom Hub event row in hover/focus/triage state.
pub const CUSTOM_EVENT_ROW_ENV: &str = "__custom__";

pub(super) fn now_epoch_ms() -> i64 {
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

fn running_sort_ms_for_thread(thr: &ThreadShell, fallback_ms: i64) -> i64 {
    thr.activity_run_started_at
        .as_deref()
        .or(thr.latest_run_started_at.as_deref())
        .or(thr.latest_run_requested_at.as_deref())
        .and_then(parse_iso8601_utc_ms)
        .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
        .or_else(|| parse_iso8601_utc_ms(&thr.created_at))
        .unwrap_or(fallback_ms)
}

fn active_run_id_for_thread(thr: &ThreadShell) -> Option<&str> {
    thr.active_run_id.as_deref().filter(|s| !s.is_empty())
}

#[derive(Clone, Debug)]
pub enum NeedsYouSlot {
    Live(AttentionItem),
    ResolvedPlaceholder { stable_key: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MasterSheetKind {
    Thread {
        env_id: String,
        thread_id: String,
        show_diff: bool,
    },
    PullRequest {
        env_id: String,
        thread_id: Option<String>,
        pr_key: String,
        repository: String,
        number: u64,
        /// Custom Hub event row that opened this PR sheet, when any, so Hub highlights that exact
        /// event row instead of an unrelated background thread or sibling event on the same PR.
        source_event_id: Option<String>,
    },
    Recap,
    /// What one custom Hub event says, and where events like it should land.
    CustomEvent { event_id: String },
}

/// Whose rows the Hub stream shows. "Needs you" is there whatever it says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum HubFrom {
    #[default]
    Everything,
    Agents,
    /// Custom events of one source, by its name in lowercase.
    Source(String),
}

/// The Hub item currently targeted by `⇧⌘U` and the Command Palette's Mark unread/read action.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HubUnreadTarget {
    Thread { env_id: String, thread_id: String },
    CustomEvent { event_id: String },
}

/// One stacked Slide-Over Sheet pulled in from the right on top of Master Control Center.
/// Each thread sheet owns its own direct reply input so replying to a stacked thread never
/// collides with Master's composer underneath.
#[derive(Clone, Debug)]
pub struct MasterSheetLayer {
    /// Stable monotonic sheet identity for continuous Rune slide/stack choreography.
    pub id: u64,
    pub kind: MasterSheetKind,
    pub reply_input: rune::TextEdit,
    pub steer: bool,
    pub pr: Option<Box<crate::protocol::ResolvedThreadPr>>,
}

impl MasterSheetLayer {
    pub fn thread(id: u64, env_id: String, thread_id: String, show_diff: bool) -> Self {
        Self {
            id,
            kind: MasterSheetKind::Thread {
                env_id,
                thread_id,
                show_diff,
            },
            reply_input: crate::composer_md::new_edit(""),
            steer: true,
            pr: None,
        }
    }

    pub fn pull_request(
        id: u64,
        env_id: String,
        thread_id: Option<String>,
        pr: crate::protocol::ResolvedThreadPr,
        source_event_id: Option<String>,
    ) -> Self {
        let pr_key = pr.key();
        let repository = pr.repository.clone();
        let number = pr.number;
        Self {
            id,
            kind: MasterSheetKind::PullRequest {
                env_id,
                thread_id,
                pr_key,
                repository,
                number,
                source_event_id,
            },
            reply_input: crate::composer_md::new_edit(""),
            steer: false,
            pr: Some(Box::new(pr)),
        }
    }

    pub fn recap(id: u64) -> Self {
        Self {
            id,
            kind: MasterSheetKind::Recap,
            reply_input: crate::composer_md::new_edit(""),
            steer: false,
            pr: None,
        }
    }

    pub fn custom_event(id: u64, event_id: String) -> Self {
        Self {
            id,
            kind: MasterSheetKind::CustomEvent { event_id },
            reply_input: crate::composer_md::new_edit(""),
            steer: false,
            pr: None,
        }
    }

    pub fn matches_custom_event(&self, id: &str) -> bool {
        matches!(&self.kind, MasterSheetKind::CustomEvent { event_id } if event_id == id)
    }

    pub fn matches_thread(&self, env_id: &str, thread_id: &str) -> bool {
        matches!(
            &self.kind,
            MasterSheetKind::Thread {
                env_id: e,
                thread_id: t,
                ..
            } if norm_env_id(e) == norm_env_id(env_id) && t == thread_id
        )
    }

    pub fn matches_pr(&self, env_id: &str, pr_key: &str) -> bool {
        matches!(
            &self.kind,
            MasterSheetKind::PullRequest {
                env_id: e,
                pr_key: k,
                ..
            } if norm_env_id(e) == norm_env_id(env_id) && k.eq_ignore_ascii_case(pr_key)
        )
    }

    pub fn matches_pr_target(&self, env_id: &str, repository: &str, number: u64) -> bool {
        matches!(
            &self.kind,
            MasterSheetKind::PullRequest {
                env_id: e,
                repository: repo,
                number: num,
                ..
            } if norm_env_id(e) == norm_env_id(env_id)
                && *num == number
                && repo.trim().eq_ignore_ascii_case(repository.trim())
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrFlipKind {
    ChecksFailed,
    Conflicting,
    ReadyToMerge,
    ChangesRequested,
    Merged,
}

impl PrFlipKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::ChecksFailed => "CI failed",
            Self::Conflicting => "Merge conflicts",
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
        run_id: Option<String>,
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
    Woke {
        woke_at_ms: i64,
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
    /// Whether the user explicitly dismissed this card from HQ without settling the thread.
    #[serde(default)]
    pub dismissed: bool,
}

impl MasterFeedEntry {
    pub fn is_active(&self) -> bool {
        !self.superseded && !self.dismissed
    }

    pub fn is_unlinked_pr(&self) -> bool {
        self.thread_id.starts_with("pr:") && matches!(self.kind, MasterFeedKind::PrChanged { .. })
    }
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

/// Configuration for deterministic 0-token thread launches via Hub's `+ New work` popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MasterLaunchDraft {
    pub env_id: Option<String>,
    pub project_id: Option<String>,
    pub no_project: bool,
    pub use_worktree: bool,
    pub base_ref: Option<String>,
    pub model_selection: Option<ModelSelection>,
    pub runtime_mode: Option<String>,
    pub interaction_mode: Option<String>,
    pub batch_models: Vec<ModelSelection>,
}

/// Dedicated composer & popover state for Hub's draft-hero-style `+ New work` popup so opening
/// New Work never clobbers an in-progress Hub prompt or Hub's own model/Plan settings.
pub struct MasterNewWorkPopupState {
    pub input: rune::TextEdit,
    pub attachments: Vec<ComposerAttachment>,
    pub drop_hover: bool,
    pub project_menu_open: bool,
    pub base_menu_open: bool,
    pub base_search: rune::TextEdit,
    pub base_cursor: usize,
    pub env_menu_open: bool,
    pub pending_scratch_req: Option<(String, String)>,
    pub vcs_refs: HashMap<(String, String), Vec<VcsRef>>,
    pub menu_index: usize,
    pub menu_dismissed_text: Option<String>,
    pub picked_command: Option<(String, bool)>,
    pub file_entries: HashMap<(String, String), Vec<ProjectEntry>>,
    pub file_index_requested: HashSet<(String, String)>,
}

impl Default for MasterNewWorkPopupState {
    fn default() -> Self {
        Self {
            input: crate::composer_md::new_edit(""),
            attachments: Vec::new(),
            drop_hover: false,
            project_menu_open: false,
            base_menu_open: false,
            base_search: rune::TextEdit::new(""),
            base_cursor: 0,
            env_menu_open: false,
            pending_scratch_req: None,
            vcs_refs: HashMap::new(),
            menu_index: 0,
            menu_dismissed_text: None,
            picked_command: None,
            file_entries: HashMap::new(),
            file_index_requested: HashSet::new(),
        }
    }
}

impl MasterNewWorkPopupState {
    pub fn close_submenus(&mut self) {
        self.project_menu_open = false;
        self.base_menu_open = false;
        self.base_search = rune::TextEdit::new("");
        self.base_cursor = 0;
        self.env_menu_open = false;
    }

    pub fn has_open_submenu(&self) -> bool {
        self.project_menu_open || self.base_menu_open || self.env_menu_open
    }

    pub fn reset_menu_state(&mut self) {
        self.menu_index = 0;
        self.menu_dismissed_text = None;
        self.picked_command = None;
    }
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
pub(crate) struct PrSignalSnapshot {
    pub(crate) is_open: bool,
    pub(crate) merged: bool,
    pub(crate) closed: bool,
    pub(crate) checks_failed: bool,
    pub(crate) conflicting: bool,
    pub(crate) changes_requested: bool,
    pub(crate) blocked: bool,
    pub(crate) behind: bool,
    pub(crate) ready_to_merge: bool,
}

impl PrSignalSnapshot {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_fields(
        state: Option<&str>,
        is_draft: bool,
        checks_state: Option<&str>,
        review_decision: Option<&str>,
        mergeability: Option<&str>,
        merge_state_status: Option<&str>,
        rebase_required: Option<bool>,
        base_comparison: Option<&str>,
        merge_queue: Option<&crate::protocol::PullRequestMergeQueueEntry>,
    ) -> Self {
        use crate::protocol::{
            pr_is_behind, pr_mergeability_is_blocked, pr_mergeability_is_conflicting, pr_token_eq,
        };
        let merged = pr_token_eq(state, "merged");
        let closed = pr_token_eq(state, "closed");
        let is_open = !merged
            && !closed
            && state.is_none_or(|s| s.trim().is_empty() || pr_token_eq(Some(s), "open"));
        let checks_failed = pr_token_eq(checks_state, "failing")
            || pr_token_eq(checks_state, "failed")
            || pr_token_eq(checks_state, "error")
            || pr_token_eq(checks_state, "failure");
        let checks_pending = pr_token_eq(checks_state, "pending")
            || pr_token_eq(checks_state, "running")
            || pr_token_eq(checks_state, "queued")
            || pr_token_eq(checks_state, "in-progress")
            || pr_token_eq(checks_state, "action-required");
        let checks_green = checks_state.is_none_or(|s| {
            s.trim().is_empty()
                || pr_token_eq(Some(s), "passing")
                || pr_token_eq(Some(s), "passed")
                || pr_token_eq(Some(s), "success")
                || pr_token_eq(Some(s), "neutral")
                || pr_token_eq(Some(s), "none")
        });
        let changes_requested = pr_token_eq(review_decision, "changes-requested");
        let approved = pr_token_eq(review_decision, "approved");
        let merge_queued = merge_queue.is_some();
        let merge_queue_unmergeable = merge_queue.is_some_and(|mq| mq.is_unmergeable());
        let conflicting = is_open
            && (pr_mergeability_is_conflicting(mergeability)
                || pr_mergeability_is_conflicting(merge_state_status)
                || merge_queue_unmergeable);
        let blocked = is_open
            && !conflicting
            && (pr_mergeability_is_blocked(mergeability)
                || pr_mergeability_is_blocked(merge_state_status));
        let behind = is_open
            && !conflicting
            && !merge_queued
            && (pr_is_behind(mergeability, rebase_required, base_comparison)
                || pr_token_eq(merge_state_status, "behind"));
        let ready_to_merge = is_open
            && !is_draft
            && approved
            && !changes_requested
            && checks_green
            && !checks_failed
            && !checks_pending
            && !conflicting
            && !blocked
            && !behind
            && !merge_queued;
        Self {
            is_open,
            merged,
            closed,
            checks_failed: is_open && checks_failed,
            conflicting,
            changes_requested: is_open && changes_requested,
            blocked,
            behind,
            ready_to_merge,
        }
    }

    pub(crate) fn from_entry(pr: &PullRequestEntry) -> Self {
        Self::from_fields(
            Some(pr.state.as_str()),
            pr.is_draft,
            pr.checks_state.as_deref(),
            pr.review_decision.as_deref(),
            Some(pr.mergeability.as_str()),
            None,
            pr.rebase_required,
            None,
            pr.merge_queue.as_deref(),
        )
    }

    pub(crate) fn from_detail(detail: &crate::protocol::PullRequestDetail) -> Self {
        let checks = crate::protocol::PullRequestCheck::overall(&detail.checks);
        Self::from_fields(
            Some(detail.state.as_str()),
            detail.is_draft,
            checks,
            detail.review_decision.as_deref(),
            Some(detail.mergeability.as_str()),
            detail.merge_state_status.as_deref(),
            detail.rebase_required,
            detail.base_comparison.as_deref(),
            detail.merge_queue.as_ref(),
        )
    }

    pub(crate) fn hq_state(self) -> Option<HqPrState> {
        if !self.is_open {
            return None;
        }
        if self.checks_failed {
            Some(HqPrState::ChecksFailed)
        } else if self.conflicting {
            Some(HqPrState::Conflicting)
        } else if self.changes_requested {
            Some(HqPrState::ChangesRequested)
        } else if self.blocked {
            Some(HqPrState::Blocked)
        } else if self.behind {
            Some(HqPrState::Behind)
        } else if self.ready_to_merge {
            Some(HqPrState::ReadyToMerge)
        } else {
            Some(HqPrState::Open)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HqRowLevel {
    /// Exception / decision required: Failed, actionable PlanReady, ChecksFailed, Conflicting, ChangesRequested.
    Decide,
    /// Unread finished or launched work (not visited since completion).
    Unread,
    /// Visited (read) but still unsettled — renders at the same two-line height and 13px title
    /// size with softened regular weight, no unread dot, and a calmed preview subline.
    Read,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HqPrState {
    ChecksFailed,
    Conflicting,
    ChangesRequested,
    Blocked,
    Behind,
    ReadyToMerge,
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HqPrFact {
    pub repository: String,
    pub number: u64,
    pub state: HqPrState,
    pub title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HqDecideReason {
    Failed,
    PlanReady,
    ChecksFailed,
    Conflicting,
    ChangesRequested,
}

/// Consolidated 1-row-per-thread projection item shared by HQ rendering, keyboard triage, and
/// `<r3_master_context>` references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqThreadRow {
    pub env_id: String,
    pub thread_id: String,
    pub level: HqRowLevel,
    pub decide_reason: Option<HqDecideReason>,
    /// True when this thread is currently running again (kept in place in the feed with a live
    /// indicator instead of yanking the row out and shifting the layout).
    pub is_running: bool,
    /// Live PR stack facts attached to this thread (sorted worst-first, deduplicated).
    pub prs: Vec<HqPrFact>,
    /// Repeat finish count (`>= 2` displays a quiet `×N` badge).
    pub finish_count: u32,
    /// Authoritative chronological timestamp for this thread's latest meaningful event.
    pub sort_ms: i64,
    /// Set when the thread recently woke from snooze and has not been visited yet.
    pub woke_at_ms: Option<i64>,
    /// Optional HQ turn anchor for placing this row below the HQ turn that preceded it.
    pub anchor: Option<String>,
    /// True only if every contributing entry came from historical startup seeding.
    pub is_seeded: bool,
    /// Primary contributing entry ID (most recent meaningful event).
    pub primary_entry_id: String,
    /// All active stream entry IDs owned by this row (used for Dismiss / Clear read).
    pub entry_ids: Vec<String>,
    /// Explicit parallel fan-out batch metadata when launched as a multi-model batch.
    pub batch_group_id: Option<String>,
    pub batch_group_name: Option<String>,
    /// Custom events about one of its pull requests, newest first. They have no row of their own.
    pub folded: Vec<HqCustomEventRow>,
}

impl HqThreadRow {
    /// Whether `event` is about a pull request of this thread (requiring matching environment and
    /// unambiguous repository identity so number-only matches never cross repos or servers).
    fn is_about(&self, event: &HqCustomEventRow) -> bool {
        let Some(number) = event.pr.filter(|n| *n > 0) else {
            return false;
        };
        if let Some(ev_env) = event.env_id.as_deref().map(str::trim).filter(|e| !e.is_empty())
            && norm_env_id(ev_env) != norm_env_id(&self.env_id)
        {
            return false;
        }
        let repo = event.repo.as_deref().map(str::trim).filter(|r| !r.is_empty());
        self.prs.iter().any(|pr| {
            if pr.number != number {
                return false;
            }
            match repo {
                Some(repo) => {
                    !pr.repository.is_empty()
                        && (pr.repository.eq_ignore_ascii_case(repo)
                            || (!repo.contains('/')
                                && pr
                                    .repository
                                    .rsplit('/')
                                    .next()
                                    .is_some_and(|name| name.eq_ignore_ascii_case(repo))))
                }
                None => pr.repository.is_empty(),
            }
        })
    }

    /// Takes in what a custom event says about it.
    fn fold(&mut self, event: HqCustomEventRow) {
        if event.level == HqRowLevel::Unread && self.level == HqRowLevel::Read {
            self.level = if self.decide_reason.is_some() {
                HqRowLevel::Decide
            } else {
                HqRowLevel::Unread
            };
        }
        if event.sort_ms > self.sort_ms {
            self.sort_ms = event.sort_ms;
            // It goes where the news belongs, not where the thread was last.
            self.anchor.clone_from(&event.anchor);
            self.is_seeded = false;
        }
        // Hiding the row hides them too, or each would come back as a row of its own.
        self.entry_ids.push(format!("custom:{}", event.id));
        self.folded.push(event);
        self.folded.sort_by(|a, b| b.sort_ms.cmp(&a.sort_ms).then_with(|| a.id.cmp(&b.id)));
    }

    pub fn has_ready_pr(&self) -> bool {
        self.prs.iter().any(|p| p.state == HqPrState::ReadyToMerge)
    }

    pub fn worst_alert_pr(&self) -> Option<&HqPrFact> {
        self.prs.iter().find(|p| {
            matches!(
                p.state,
                HqPrState::ChecksFailed | HqPrState::Conflicting | HqPrState::ChangesRequested
            )
        })
    }
}

/// Origin metadata when a custom Hub event is emitted from a thread reply (`` ```r3-hub ``).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HubEventOrigin {
    pub env_id: String,
    pub thread_id: String,
    pub message_id: Option<String>,
    pub run_id: Option<String>,
    pub default_suppress_thread_row: bool,
    pub allow_alert: bool,
}

/// Active standalone custom event row projected into a chronological Hub band.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqCustomEventRow {
    pub id: String,
    pub key: Option<String>,
    pub source: String,
    pub title: String,
    pub summary: Option<String>,
    pub badge: Option<String>,
    pub repo: Option<String>,
    pub pr: Option<u64>,
    pub url: Option<String>,
    pub prompt: Option<String>,
    pub level: HqRowLevel,
    /// Whether the user has already viewed/activated this event (tracked separately so `Decide`
    /// events keep their `Needs you` placement while clearing their unread dot and CTA once read).
    pub read: bool,
    pub env_id: Option<String>,
    pub thread_id: Option<String>,
    pub sort_ms: i64,
    pub anchor: Option<String>,
}

impl HqCustomEventRow {
    pub fn has_pr_target(&self) -> bool {
        self.pr.is_some_and(|n| n > 0)
            && self
                .repo
                .as_deref()
                .is_some_and(|r| r.contains('/') && !r.trim().is_empty())
    }
}

/// Resolved or `receipt`-level custom Hub event projected into a band's Receipts drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqCustomReceipt {
    pub id: String,
    pub key: Option<String>,
    pub source: String,
    pub title: String,
    pub summary: Option<String>,
    pub repo: Option<String>,
    pub pr: Option<u64>,
    pub url: Option<String>,
    pub env_id: Option<String>,
    pub thread_id: Option<String>,
    pub can_reopen: bool,
}

impl HqCustomReceipt {
    pub fn has_pr_target(&self) -> bool {
        self.pr.is_some_and(|n| n > 0)
            && self
                .repo
                .as_deref()
                .is_some_and(|r| r.contains('/') && !r.trim().is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqReceiptItem {
    pub entry_id: String,
    pub env_id: String,
    pub thread_id: String,
    pub happened_ms: i64,
    pub merged_pr: Option<(String, u64)>,
    pub custom_event: Option<HqCustomReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqLiveItem {
    pub env_id: String,
    pub env_label: String,
    pub thread_id: String,
    pub alert_pr: Option<(u64, HqPrState)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqTurnSpan {
    pub env_id: String,
    pub thread_id: String,
    pub start: usize,
    pub end: usize,
    pub id: String,
    pub sort_ms: i64,
    pub has_timestamp: bool,
    pub is_last: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqStreamBand {
    pub band_id: String,
    pub after_turn: bool,
    pub is_tail: bool,
    pub turn: Option<HqTurnSpan>,
    pub rows: Vec<HqThreadRow>,
    pub custom_events: Vec<HqCustomEventRow>,
    pub receipts: Vec<HqReceiptItem>,
    pub distinct_repo_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HqPrPickerState {
    pub anchor_key: String,
    pub env_id: String,
    pub thread_id: String,
    pub title: String,
    pub prs: Vec<HqPrFact>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HqProjection {
    pub live: Vec<HqLiveItem>,
    pub bands: Vec<HqStreamBand>,
}

/// App-global Master Control Center state (lives directly on `AppState`, never swapped away when
/// focusing another server).
pub struct MasterFeedState {
    pub entries: TrackedVec<MasterFeedEntry>,
    /// Standalone custom Hub events pushed via `` ```r3-hub `` thread replies or `r3 hub push`.
    pub custom_events: TrackedVec<HubCustomEvent>,
    /// Chronological ring + O(1) lookup set of already-scanned `(env/thread/msg)` keys so
    /// reopening or reconnecting never re-ingests old `` ```r3-hub `` replies.
    processed_hub_messages: VecDeque<String>,
    processed_hub_message_set: HashSet<String>,
    /// Latest suppressed run per `(env_id, thread_id)` for threads whose completion emitted
    /// custom Hub events with `keep_thread_row != Some(true)`.
    suppressed_runs: HashMap<(String, String), (Option<String>, i64)>,
    /// Whose rows the stream shows.
    pub from: HubFrom,
    /// The menu of the composer's recipient is open.
    pub to_menu_open: bool,
    /// Threads whose older folded events are shown.
    pub expanded_folds: HashSet<(String, String)>,
    /// Background watcher draining `hub-inbox/` spool files written by `r3 hub push`.
    hub_inbox_watcher: Option<HubInboxWatcher>,
    /// Threads already prefetched once for long-reply `` ```r3-hub `` scanning.
    custom_scan_prefetched: HashSet<(String, String, String)>,
    /// Stack of Slide-Over Sheets pulled in from the right on top of Master (empty = base Master).
    pub sheet_stack: Vec<MasterSheetLayer>,
    /// Monotonic allocator for `MasterSheetLayer::id`.
    next_sheet_id: u64,
    /// Cached resolved PR metadata keyed by `(norm_env_id, pr_key_lower)` so `Cmd+[` / `Cmd+]`
    /// restores PR Slide-Over Sheets faithfully even when a PR is no longer in the live open list.
    pub(super) sheet_pr_cache: HashMap<(String, String), crate::protocol::ResolvedThreadPr>,
    /// Whether the right-hand Thread Details card is shown on stacked HQ Slide-Over Sheets
    /// (defaults to `true`, independent of `WorkspaceTab::Chat`'s right-panel auto-hide).
    pub sheet_details_open: bool,
    /// True while the user is actively dragging `hub-dock-div`.
    pub hub_dock_resizing: bool,
    /// Saved `persisted.hub_dock_width` captured at drag start so cancelling (`Esc`) restores it.
    pub hub_dock_drag_prev: Option<f32>,
    /// Fallback edit buffer used only if a deferred text-edit callback fires after the sheet pops.
    fallback_sheet_edit: rune::TextEdit,
    pub composer_mode: MasterComposerMode,
    pub new_work: MasterNewWorkPopupState,
    pub working_popover_open: bool,
    /// Open native snooze preset menu anchored to a Hub row or sheet `(env_id, thread_id)`.
    pub snooze_menu_target: Option<(String, String)>,
    /// Open native right-click context menu anchored to a Hub feed item `(env_id, item_id)`.
    pub context_menu_target: Option<(String, String)>,
    /// Open multi-PR picker popover anchored to a clicked multi-PR pill on an HQ row.
    pub pr_picker: Option<HqPrPickerState>,
    /// Expanded unified receipt drawers keyed by stable band ID (`"pre"`, `"tail"`, or turn ID).
    pub expanded_receipt_bands: HashSet<String>,
    /// Older HQ chat turns explicitly expanded by the user from their default 1-line summary bar.
    /// All turns except the latest collapse by default so the stream stays focused while keeping
    /// the latest turn full.
    pub expanded_turns: HashSet<String>,
    /// Currently hovered thread row `(env_id, thread_id)` for hover-revealed action dock.
    pub hovered_row_key: Option<(String, String)>,
    /// Currently keyboard-focused thread row `(env_id, thread_id)` for base-stream triage.
    pub focused_row_key: Option<(String, String)>,
    /// Hover-freeze on the stream list so rows never shift under a click.
    pub stream_hover_frozen: bool,
    pub frozen_row_order: Vec<(String, String)>,
    /// Optional `By repo` grouping toggle for high-load multi-repo sessions.
    pub group_by_repo: bool,
    /// Ephemeral toggle hiding clearable plain read rows from the Hub stream without dismissing them.
    pub hide_read_rows: bool,
    /// Entry IDs cleared by the latest `Clear N read` action so Undo restores them cleanly.
    pub last_cleared_read_ids: Vec<String>,
    /// Threads already preview-prefetched for a given `(env_id, thread_id, run_or_updated_key)`.
    preview_prefetched: HashSet<(String, String, String)>,
    /// Lightweight in-memory takeaway cache (`(env_id, thread_id) -> CachedTakeaway`), LRU-capped
    /// at `MAX_CACHED_TAKEAWAYS`, surviving timeline pruning, 24-page cache LRU eviction, memory
    /// warnings, and same-environment reconnects.
    takeaway_cache: HashMap<(String, String), CachedTakeaway>,
    takeaway_cache_order: VecDeque<(String, String)>,
    /// Inline expanded approvals (explicitly toggled open by the user).
    pub expanded_approvals: HashSet<String>,
    /// Inline collapsed approvals (explicitly collapsed so auto-expand doesn't fight the user).
    pub collapsed_approvals: HashSet<String>,
    /// Hover-freeze on the Needs You rail so newly arriving blockers never shift buttons under
    /// the user's pointer.
    pub needs_you_hover_frozen: bool,
    pub frozen_needs_you_keys: Vec<String>,
    /// Approval `stable_key` that was already auto-expanded when hover-freeze began, so hovering
    /// neither collapses the open approval (causing a hover/layout bounce loop) nor auto-expands
    /// a newly promoted or newly arriving approval under the cursor.
    pub frozen_auto_expanded_approval: Option<String>,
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
    /// Project ID associated with each observed PR snapshot so even when the last open PR in a
    /// repo merges, a complete refresh of that project still detects it vanished.
    pr_snapshot_projects: HashMap<(String, String, u64), String>,
    /// Global last known PR states keyed by `(repo_lower, number)` to suppress duplicate flips
    /// when multiple connected servers observe the same GitHub repository.
    pr_global_snapshots: HashMap<(String, u64), PrSignalSnapshot>,
    /// PRs absent from a complete, untruncated, error-free open-PR refresh of their covered
    /// repository (merged or closed on GitHub before thread snapshots or done-PR refreshes catch
    /// up). Keyed globally by `(repo_lower, number)` so shared repos stay in sync across servers.
    pub(crate) pr_absent_from_open: HashSet<(String, u64)>,
    pr_seeded_envs: HashSet<String>,
    /// Local counter for monotonic ordering & memo invalidation.
    pub rev: u64,
    dirty: bool,
    last_save: Option<Instant>,
    custom_dirty: bool,
    last_custom_save: Option<Instant>,
    pub persist_enabled: bool,
}

impl Default for MasterFeedState {
    fn default() -> Self {
        Self {
            entries: TrackedVec::default(),
            custom_events: TrackedVec::default(),
            processed_hub_messages: VecDeque::new(),
            processed_hub_message_set: HashSet::new(),
            suppressed_runs: HashMap::new(),
            from: HubFrom::default(),
            to_menu_open: false,
            expanded_folds: HashSet::new(),
            hub_inbox_watcher: None,
            custom_scan_prefetched: HashSet::new(),
            sheet_stack: Vec::new(),
            next_sheet_id: 1,
            sheet_pr_cache: HashMap::new(),
            sheet_details_open: true,
            hub_dock_resizing: false,
            hub_dock_drag_prev: None,
            fallback_sheet_edit: crate::composer_md::new_edit(""),
            composer_mode: MasterComposerMode::Master,
            new_work: MasterNewWorkPopupState::default(),
            working_popover_open: false,
            snooze_menu_target: None,
            context_menu_target: None,
            pr_picker: None,
            expanded_receipt_bands: HashSet::new(),
            expanded_turns: HashSet::new(),
            hovered_row_key: None,
            focused_row_key: None,
            stream_hover_frozen: false,
            frozen_row_order: Vec::new(),
            group_by_repo: false,
            hide_read_rows: false,
            last_cleared_read_ids: Vec::new(),
            preview_prefetched: HashSet::new(),
            takeaway_cache: HashMap::new(),
            takeaway_cache_order: VecDeque::new(),
            expanded_approvals: HashSet::new(),
            collapsed_approvals: HashSet::new(),
            needs_you_hover_frozen: false,
            frozen_needs_you_keys: Vec::new(),
            frozen_auto_expanded_approval: None,
            frozen_visible_refs: None,
            last_full_snapshot_msg_count: None,
            last_compaction_count: 0,
            prefetch_queue: VecDeque::new(),
            prefetch_in_flight: HashSet::new(),
            prefetch_retries: HashMap::new(),
            attachment_envs: HashMap::new(),
            seeded_envs: HashSet::new(),
            pr_snapshots: HashMap::new(),
            pr_snapshot_projects: HashMap::new(),
            pr_global_snapshots: HashMap::new(),
            pr_absent_from_open: HashSet::new(),
            pr_seeded_envs: HashSet::new(),
            rev: 0,
            dirty: false,
            last_save: None,
            custom_dirty: false,
            last_custom_save: None,
            persist_enabled: false,
        }
    }
}

impl MasterFeedState {
    pub fn load_persisted() -> Self {
        let mut st = Self {
            persist_enabled: true,
            hub_inbox_watcher: default_inbox_dir().map(HubInboxWatcher::new),
            ..Self::default()
        };
        let now_ms = now_epoch_ms();
        if let Some(path) = app_file_path(MASTER_STREAM_FILE)
            && let Some(saved) = load_json_from::<PersistedMasterStream>(&path)
        {
            st.entries = TrackedVec::from(saved.entries);
        }
        if let Some(path) = app_file_path(HUB_EVENTS_FILE)
            && let Some(mut saved) = load_json_from::<PersistedHubEvents>(&path)
        {
            for event in &mut saved.events {
                event.restore_metadata(now_ms);
            }
            st.custom_events = TrackedVec::from(saved.events);
            for msg_key in saved.processed_messages {
                st.mark_message_hub_processed_inner(msg_key);
            }
            for sup in saved.suppressed_runs {
                st.suppressed_runs.insert(
                    (norm_env_id(&sup.env_id), sup.thread_id),
                    (sup.run_id, sup.happened_ms),
                );
            }
        }
        st.prune(now_ms);
        st
    }

    pub fn watch_hub_inbox(&mut self, waker: rune::Waker) {
        if let Some(watcher) = self.hub_inbox_watcher.as_mut() {
            watcher.start(waker);
        }
    }

    #[cfg(test)]
    pub fn set_hub_inbox_dir_for_test(&mut self, dir: std::path::PathBuf) {
        self.hub_inbox_watcher = Some(HubInboxWatcher::new(dir));
    }

    pub fn unread_decide_custom_count(&self) -> usize {
        self.custom_events
            .iter()
            .filter(|e| e.is_active() && !e.is_receipt() && e.level == CustomEventLevel::Decide)
            .count()
    }

    fn is_message_hub_processed(&self, msg_key: &str) -> bool {
        self.processed_hub_message_set.contains(msg_key)
    }

    fn mark_message_hub_processed_inner(&mut self, msg_key: String) -> bool {
        if !self.processed_hub_message_set.insert(msg_key.clone()) {
            return false;
        }
        self.processed_hub_messages.push_back(msg_key);
        while self.processed_hub_messages.len() > MAX_PROCESSED_HUB_MESSAGES {
            if let Some(old) = self.processed_hub_messages.pop_front() {
                self.processed_hub_message_set.remove(&old);
            }
        }
        true
    }

    fn record_suppressed_run(
        &mut self,
        env_id: &str,
        thread_id: &str,
        run_id: Option<String>,
        happened_ms: i64,
    ) {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        self.suppressed_runs
            .entry(key)
            .and_modify(|cur| {
                if happened_ms >= cur.1 {
                    *cur = (run_id.clone(), happened_ms);
                }
            })
            .or_insert((run_id, happened_ms));
        if self.suppressed_runs.len() > MAX_SUPPRESSED_RUNS
            && let Some(oldest) = self
                .suppressed_runs
                .iter()
                .min_by_key(|(_, (_, ms))| *ms)
                .map(|(k, _)| k.clone())
        {
            self.suppressed_runs.remove(&oldest);
        }
    }

    pub fn is_thread_run_suppressed(
        &self,
        env_id: &str,
        thread_id: &str,
        latest_run_id: Option<&str>,
        row_sort_ms: i64,
    ) -> bool {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        let Some((sup_run, sup_ms)) = self.suppressed_runs.get(&key) else {
            return false;
        };
        match (
            sup_run.as_deref().filter(|s| !s.is_empty()),
            latest_run_id.filter(|s| !s.is_empty()),
        ) {
            (Some(sr), Some(lr)) => sr == lr,
            _ => row_sort_ms <= sup_ms.saturating_add(5_000),
        }
    }

    pub fn is_pr_known_merged_in_feed(&self, repo: &str, number: u64) -> bool {
        let repo_lower = repo.to_ascii_lowercase();
        if self
            .pr_global_snapshots
            .get(&(repo_lower, number))
            .is_some_and(|s| s.merged)
        {
            return true;
        }
        self.entries.iter().any(|e| {
            matches!(
                &e.kind,
                MasterFeedKind::PrChanged {
                    repository,
                    number: n,
                    change: PrFlipKind::Merged,
                } if *n == number && repository.eq_ignore_ascii_case(repo)
            )
        })
    }

    pub(super) fn alloc_sheet_id(&mut self) -> u64 {
        let id = self.next_sheet_id.max(1);
        self.next_sheet_id = id.wrapping_add(1).max(1);
        id
    }

    pub fn bump(&mut self) {
        self.rev = self.rev.wrapping_add(1);
    }

    pub fn toggle_pr_picker(&mut self, picker: HqPrPickerState) {
        if self
            .pr_picker
            .as_ref()
            .is_some_and(|cur| cur.anchor_key == picker.anchor_key)
        {
            self.pr_picker = None;
        } else {
            self.pr_picker = Some(picker);
        }
        self.bump();
    }

    pub fn close_pr_picker(&mut self) {
        if self.pr_picker.take().is_some() {
            self.bump();
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.bump();
    }

    fn mark_custom_dirty(&mut self) {
        self.custom_dirty = true;
        self.bump();
    }

    pub fn flush(&mut self, force: bool) {
        if !self.persist_enabled {
            return;
        }
        let now_ms = now_epoch_ms();
        if self.dirty && (force || self.last_save.is_none_or(|t| t.elapsed().as_secs() >= 15)) {
            self.prune(now_ms);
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
        if self.custom_dirty
            && (force || self.last_custom_save.is_none_or(|t| t.elapsed().as_secs() >= 5))
        {
            self.prune(now_ms);
            self.last_custom_save = Some(Instant::now());
            if let Some(path) = app_file_path(HUB_EVENTS_FILE) {
                let suppressed_runs: Vec<SuppressedThreadRun> = self
                    .suppressed_runs
                    .iter()
                    .map(|((env_id, thread_id), (run_id, happened_ms))| SuppressedThreadRun {
                        env_id: env_id.clone(),
                        thread_id: thread_id.clone(),
                        run_id: run_id.clone(),
                        happened_ms: *happened_ms,
                    })
                    .collect();
                let payload = PersistedHubEvents {
                    events: self.custom_events.as_slice().to_vec(),
                    processed_messages: self.processed_hub_messages.iter().cloned().collect(),
                    suppressed_runs,
                };
                if let Ok(bytes) = serde_json::to_vec(&payload)
                    && write_private_atomic(&path, &bytes).is_ok()
                {
                    self.custom_dirty = false;
                }
            }
        }
    }

    /// Resets all in-memory Master stream state (used when clearing warm caches or signing out so
    /// a subsequent flush never re-persists cleared journal data).
    pub fn clear_all(&mut self) {
        self.entries = TrackedVec::default();
        self.custom_events = TrackedVec::default();
        self.from = HubFrom::default();
        self.to_menu_open = false;
        self.expanded_folds.clear();
        self.processed_hub_messages.clear();
        self.processed_hub_message_set.clear();
        self.suppressed_runs.clear();
        self.custom_scan_prefetched.clear();
        self.seeded_envs.clear();
        self.pr_seeded_envs.clear();
        self.pr_snapshots.clear();
        self.pr_snapshot_projects.clear();
        self.pr_global_snapshots.clear();
        self.pr_absent_from_open.clear();
        self.prefetch_queue.clear();
        self.prefetch_in_flight.clear();
        self.prefetch_retries.clear();
        self.attachment_envs.clear();
        self.expanded_approvals.clear();
        self.collapsed_approvals.clear();
        self.expanded_receipt_bands.clear();
        self.expanded_turns.clear();
        self.hovered_row_key = None;
        self.focused_row_key = None;
        self.stream_hover_frozen = false;
        self.frozen_row_order.clear();
        self.last_cleared_read_ids.clear();
        self.preview_prefetched.clear();
        self.takeaway_cache.clear();
        self.takeaway_cache_order.clear();
        self.clear_needs_you_hover_freeze();
        self.frozen_visible_refs = None;
        self.last_full_snapshot_msg_count = None;
        self.last_compaction_count = 0;
        self.sheet_stack.clear();
        self.snooze_menu_target = None;
        self.context_menu_target = None;
        self.sheet_pr_cache.clear();
        self.composer_mode = MasterComposerMode::Master;
        self.new_work = MasterNewWorkPopupState::default();
        self.dirty = false;
        self.custom_dirty = false;
        self.bump();
    }

    pub fn forget_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        let before = self.entries.len();
        let before_custom = self.custom_events.len();
        self.entries.retain(|e| e.env_id != env);
        self.custom_events
            .retain(|e| e.env_id.as_deref().map(norm_env_id).as_deref() != Some(env.as_str()));
        let msg_prefix = format!("{env}/");
        let prev_prefix = format!("preview/{env}/");
        self.processed_hub_messages
            .retain(|k| !k.starts_with(&msg_prefix) && !k.starts_with(&prev_prefix));
        self.processed_hub_message_set
            .retain(|k| !k.starts_with(&msg_prefix) && !k.starts_with(&prev_prefix));
        self.suppressed_runs.retain(|(e, _), _| e != &env);
        self.custom_scan_prefetched.retain(|(e, _, _)| e != &env);
        self.seeded_envs.remove(&env);
        self.pr_seeded_envs.remove(&env);
        self.pr_snapshots.retain(|(e, _, _), _| e != &env);
        self.pr_snapshot_projects.retain(|(e, _, _), _| e != &env);
        self.prefetch_queue.retain(|(e, _)| e != &env);
        self.prefetch_in_flight.retain(|(e, _)| e != &env);
        self.prefetch_retries.retain(|(e, _), _| e != &env);
        self.attachment_envs.retain(|_, e| e != &env);
        self.new_work.vcs_refs.retain(|(e, _), _| e != &env);
        if self
            .new_work
            .pending_scratch_req
            .as_ref()
            .is_some_and(|(e, _)| e == &env)
        {
            self.new_work.pending_scratch_req = None;
        }
        self.preview_prefetched.retain(|(e, _, _)| e != &env);
        self.takeaway_cache.retain(|(e, _), _| e != &env);
        self.takeaway_cache_order.retain(|(e, _)| e != &env);
        self.frozen_visible_refs = None;
        if self
            .snooze_menu_target
            .as_ref()
            .is_some_and(|(e, _)| e == &env)
        {
            self.snooze_menu_target = None;
        }
        if self
            .context_menu_target
            .as_ref()
            .is_some_and(|(e, _)| e == &env)
        {
            self.context_menu_target = None;
        }
        self.sheet_stack.retain(|layer| {
            !matches!(
                &layer.kind,
                MasterSheetKind::Thread { env_id: e, .. }
                    | MasterSheetKind::PullRequest { env_id: e, .. }
                    if norm_env_id(e) == env
            )
        });
        self.sheet_pr_cache.retain(|(e, _), _| e != &env);
        match &self.composer_mode {
            MasterComposerMode::ReplyThread(t) if t.env_id == env => {
                self.composer_mode = MasterComposerMode::Master;
            }
            MasterComposerMode::NewWork(d)
                if d.env_id.as_deref().map(norm_env_id).as_deref() == Some(env.as_str()) =>
            {
                self.composer_mode = MasterComposerMode::Master;
                self.new_work.close_submenus();
                self.new_work.input.focused = false;
            }
            _ => {}
        }
        if self.entries.len() != before {
            self.mark_dirty();
        }
        if self.custom_events.len() != before_custom {
            self.mark_custom_dirty();
        } else if self.entries.len() == before {
            self.bump();
        }
    }

    pub(super) fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(FEED_RETENTION_MS);
        // Drop expired entries, unlinked PR entries, and dead superseded non-dismissed entries so
        // superseded history never evicts active inbox threads from the journal.
        self.entries.retain(|e| {
            e.happened_ms >= cutoff && !e.is_unlinked_pr() && !(e.superseded && !e.dismissed)
        });
        if self.entries.len() > MAX_FEED_ENTRIES {
            let mut drop_n = self.entries.len() - MAX_FEED_ENTRIES;
            let mut keep = vec![true; self.entries.len()];
            // Prefer trimming oldest dismissed tombstones before ever evicting active entries.
            for (idx, e) in self.entries.iter().enumerate() {
                if drop_n == 0 {
                    break;
                }
                if !e.is_active() {
                    keep[idx] = false;
                    drop_n -= 1;
                }
            }
            for flag in &mut keep {
                if drop_n == 0 {
                    break;
                }
                if *flag {
                    *flag = false;
                    drop_n -= 1;
                }
            }
            let mut next: Vec<MasterFeedEntry> = self
                .entries
                .as_slice()
                .iter()
                .zip(keep)
                .filter(|(_, keep_it)| *keep_it)
                .map(|(e, _)| e.clone())
                .collect();
            next.shrink_to_fit();
            self.entries = TrackedVec::from(next);
        }
        self.custom_events.retain(|e| e.happened_ms >= cutoff);
        if self.custom_events.len() > MAX_CUSTOM_EVENTS {
            let drop_n = self.custom_events.len() - MAX_CUSTOM_EVENTS;
            let mut next = self.custom_events.as_slice()[drop_n..].to_vec();
            next.shrink_to_fit();
            self.custom_events = TrackedVec::from(next);
        }
        self.suppressed_runs.retain(|_, (_, ms)| *ms >= cutoff);
    }

    pub fn clear_needs_you_hover_freeze(&mut self) {
        self.needs_you_hover_frozen = false;
        self.frozen_needs_you_keys.clear();
        self.frozen_auto_expanded_approval = None;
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

    pub fn toggle_receipt_band(&mut self, band_id: String) {
        if !self.expanded_receipt_bands.remove(&band_id) {
            self.expanded_receipt_bands.insert(band_id);
        }
        self.bump();
    }

    pub fn toggle_folded_turn(&mut self, turn_id: String) {
        if !self.expanded_turns.remove(&turn_id) {
            self.expanded_turns.insert(turn_id);
        }
        self.bump();
    }

    pub fn set_group_by_repo(&mut self, enabled: bool) {
        if self.group_by_repo != enabled {
            self.group_by_repo = enabled;
            self.bump();
        }
    }

    pub fn toggle_hide_read_rows(&mut self) {
        self.hide_read_rows = !self.hide_read_rows;
        self.bump();
    }

    pub fn is_sheet_reply_focused(&self) -> bool {
        self.sheet_stack
            .last()
            .is_some_and(|layer| layer.reply_input.focused)
    }

    pub fn top_sheet_reply_edit_mut(&mut self) -> &mut rune::TextEdit {
        self.sheet_stack
            .last_mut()
            .map(|layer| &mut layer.reply_input)
            .unwrap_or(&mut self.fallback_sheet_edit)
    }

    pub(super) fn cache_sheet_pr(&mut self, env_id: &str, pr: &crate::protocol::ResolvedThreadPr) {
        let key = (norm_env_id(env_id), pr.key().to_ascii_lowercase());
        if self.sheet_pr_cache.len() >= 128 && !self.sheet_pr_cache.contains_key(&key) {
            self.sheet_pr_cache.clear();
        }
        self.sheet_pr_cache.insert(key, pr.clone());
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_launch(
        &mut self,
        env_id: &str,
        thread_id: &str,
        batch_id: Option<String>,
        group_id: Option<String>,
        group_name: Option<String>,
        after_master_msg_id: Option<String>,
        happened_ms: i64,
    ) {
        let env = norm_env_id(env_id);
        let entry = MasterFeedEntry {
            id: format!("launch/{env}/{thread_id}/{}", Uuid::new_v4()),
            env_id: env,
            thread_id: thread_id.to_owned(),
            kind: MasterFeedKind::Launched {
                run_id: None,
                batch_id,
                group_id,
                group_name,
            },
            happened_ms,
            after_master_msg_id,
            disclosed_to_master: false,
            superseded: false,
            dismissed: false,
        };
        self.entries.push(entry);
        self.prune(now_epoch_ms());
        self.mark_dirty();
    }

    pub(crate) fn cached_takeaway(&self, env_id: &str, thread_id: &str) -> Option<&CachedTakeaway> {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        self.takeaway_cache.get(&key)
    }

    pub(crate) fn store_takeaway(
        &mut self,
        env_id: &str,
        thread_id: &str,
        entry: CachedTakeaway,
    ) -> bool {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        let unchanged = self.takeaway_cache.get(&key).is_some_and(|cur| cur == &entry);
        self.takeaway_cache_order.retain(|k| k != &key);
        self.takeaway_cache_order.push_back(key.clone());
        if unchanged {
            return false;
        }
        self.takeaway_cache.insert(key, entry);
        while self.takeaway_cache.len() > MAX_CACHED_TAKEAWAYS {
            let Some(oldest) = self.takeaway_cache_order.pop_front() else {
                break;
            };
            self.takeaway_cache.remove(&oldest);
        }
        true
    }

    pub(crate) fn remove_takeaway(&mut self, env_id: &str, thread_id: &str) -> bool {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        self.takeaway_cache_order.retain(|k| k != &key);
        self.takeaway_cache.remove(&key).is_some()
    }

    pub(crate) fn clear_preview_prefetched_for_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        self.preview_prefetched.retain(|(e, _, _)| e != &env);
    }

    pub(crate) fn clear_all_preview_prefetched(&mut self) {
        self.preview_prefetched.clear();
    }

    pub(crate) fn unmark_preview_prefetched(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        self.preview_prefetched
            .retain(|(e, t, _)| !(e == &env && t == thread_id));
    }

    pub(crate) fn is_preview_prefetched(&self, env_id: &str, thread_id: &str) -> bool {
        let env = norm_env_id(env_id);
        self.preview_prefetched
            .iter()
            .any(|(e, t, _)| e == &env && t == thread_id)
    }

    pub(crate) fn forget_thread(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        self.takeaway_cache
            .retain(|(e, t), _| !(e == &env && t == thread_id));
        self.takeaway_cache_order
            .retain(|(e, t)| !(e == &env && t == thread_id));
        self.preview_prefetched
            .retain(|(e, t, _)| !(e == &env && t == thread_id));
        self.prefetch_queue
            .retain(|(e, t)| !(e == &env && t == thread_id));
        self.prefetch_in_flight
            .retain(|(e, t)| !(e == &env && t == thread_id));
        self.prefetch_retries
            .retain(|(e, t), _| !(e == &env && t == thread_id));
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
    if let Some(path) = app_file_path(HUB_EVENTS_FILE)
        && let Some(mut saved) = load_json_from::<PersistedHubEvents>(&path)
    {
        let before = saved.events.len() + saved.processed_messages.len() + saved.suppressed_runs.len();
        saved
            .events
            .retain(|e| e.env_id.as_deref().map(norm_env_id).as_deref() != Some(env.as_str()));
        let msg_prefix = format!("{env}/");
        let prev_prefix = format!("preview/{env}/");
        saved
            .processed_messages
            .retain(|k| !k.starts_with(&msg_prefix) && !k.starts_with(&prev_prefix));
        saved
            .suppressed_runs
            .retain(|s| norm_env_id(&s.env_id) != env);
        let after = saved.events.len() + saved.processed_messages.len() + saved.suppressed_runs.len();
        if after != before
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
                e.is_active()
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
            self.scan_thread_preview_or_prefetch_hub_events(&key.env_id, &key.thread_id, true, true);
            if self.is_master_page_active() {
                self.prefetch_recent_master_previews();
            }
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
                && e.is_active()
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
            dismissed: false,
        });
        self.master_feed.prune(now_epoch_ms());
        self.master_feed.mark_dirty();
        if matches!(why, Why::Finished | Why::PlanReady) {
            self.scan_thread_preview_or_prefetch_hub_events(&key.env_id, &key.thread_id, true, true);
        }
        if self.is_master_page_active() {
            self.prefetch_recent_master_previews();
        }
    }

    /// Records a snooze wake into the Hub stream so the thread resurfaces chronologically at its
    /// wake time (e.g., in `SINCE YOUR LAST MESSAGE`) and stays in place as `Read` once visited.
    pub(crate) fn record_master_snooze_wake(
        &mut self,
        env_id: &str,
        thread_id: &str,
        woke_at_ms: i64,
    ) {
        let env = norm_env_id(env_id);
        if self.is_master_on(&env, thread_id) {
            return;
        }
        let Some(thr) = self.thread_in_env(&env, thread_id) else {
            return;
        };
        if thr.deleted_at.is_some()
            || !thr.is_listed()
            || thr.is_archived()
            || thr.is_settled()
            || thr.is_snoozed()
        {
            return;
        }
        if self.master_feed.entries.iter().any(|e| {
            norm_env_id(&e.env_id) == env
                && e.thread_id == thread_id
                && (matches!(e.kind, MasterFeedKind::Woke { woke_at_ms: w } if w == woke_at_ms)
                    || (e.dismissed && e.happened_ms >= woke_at_ms)
                    || (e.is_active()
                        && !matches!(e.kind, MasterFeedKind::PrChanged { .. })
                        && e.happened_ms > woke_at_ms))
        }) {
            return;
        }
        for e in self.master_feed.entries.iter_mut() {
            if norm_env_id(&e.env_id) == env
                && e.thread_id == thread_id
                && e.is_active()
                && !matches!(e.kind, MasterFeedKind::PrChanged { .. })
                && e.happened_ms <= woke_at_ms
            {
                e.superseded = true;
            }
        }
        self.master_feed.entries.push(MasterFeedEntry {
            id: format!("woke/{env}/{thread_id}/{woke_at_ms}"),
            env_id: env,
            thread_id: thread_id.to_owned(),
            kind: MasterFeedKind::Woke { woke_at_ms },
            happened_ms: woke_at_ms,
            after_master_msg_id: None,
            disclosed_to_master: false,
            superseded: false,
            dismissed: false,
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
            other.threads.clone()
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

        // Re-seeding on reconnects is safe because existing active entries and matching-run
        // dismissed tombstones are deduplicated below.
        self.master_feed.seeded_envs.insert(env.clone());

        let mut added = false;
        let mut eligible: Vec<(&ThreadShell, MasterFeedKind, i64)> = Vec::new();
        for thr in &threads {
            if thr.deleted_at.is_some()
                || !thr.is_listed()
                || !thr.is_in_inbox()
                || self.is_master_on(&env, &thr.id)
                || thr.is_working_or_waiting()
            {
                continue;
            }
            let unread = self.is_thread_unread_in_env(&env, thr);
            let is_cancelled_or_stopped = matches!(
                thr.effective_runtime_status(),
                "interrupted" | "cancelled"
            ) || thr.latest_run_stop_requested == Some(true);
            let woke_ms = self.unseen_snooze_wake_ms_in_env(&env, thr);
            let run_id = thr.latest_run_id.as_deref().map(str::to_owned);
            let completed_at = thr
                .latest_result_completed_at()
                .or(thr.latest_run_completed_at.as_deref());
            let kind = if let Some(woke_at_ms) = woke_ms {
                Some((MasterFeedKind::Woke { woke_at_ms }, woke_at_ms))
            } else if thr.has_actionable_plan() {
                let ts = completed_at
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .unwrap_or_else(now_epoch_ms);
                Some((MasterFeedKind::PlanReady { run_id }, ts))
            } else if thr.needs_attention() {
                let ts = completed_at
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .unwrap_or_else(now_epoch_ms);
                Some((MasterFeedKind::Failed { run_id }, ts))
            } else if unread && !is_cancelled_or_stopped && completed_at.is_some() {
                let ts = completed_at
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .unwrap_or_else(now_epoch_ms);
                Some((
                    MasterFeedKind::Finished {
                        run_id,
                        count: 1,
                        group_id: thr.group.as_ref().map(|g| g.id.clone()),
                        group_name: thr.group.as_ref().map(|g| g.name.clone()),
                    },
                    ts,
                ))
            } else {
                None
            };
            if let Some((kind, happened_ms)) = kind {
                eligible.push((thr, kind, happened_ms));
            }
        }
        // Sort newest-first, keep all unread/actionable threads (generous bound), then append
        // oldest-to-newest so chronological order and front-pruning stay consistent.
        eligible.sort_by_key(|a| std::cmp::Reverse(a.2));
        eligible.truncate(256);
        eligible.reverse();

        for (thr, kind, happened_ms) in eligible {
            if let MasterFeedKind::Woke { woke_at_ms } = kind {
                if self.master_feed.entries.iter().any(|e| {
                    e.env_id == env
                        && e.thread_id == thr.id
                        && (matches!(e.kind, MasterFeedKind::Woke { woke_at_ms: w } if w == woke_at_ms)
                            || (e.dismissed && e.happened_ms >= woke_at_ms))
                }) {
                    continue;
                }
                for e in self.master_feed.entries.iter_mut() {
                    if e.env_id == env
                        && e.thread_id == thr.id
                        && e.is_active()
                        && !matches!(e.kind, MasterFeedKind::PrChanged { .. })
                    {
                        e.superseded = true;
                    }
                }
                self.master_feed.entries.push(MasterFeedEntry {
                    id: format!("woke/{env}/{}/{woke_at_ms}", thr.id),
                    env_id: env.clone(),
                    thread_id: thr.id.clone(),
                    kind,
                    happened_ms: woke_at_ms,
                    after_master_msg_id: None,
                    disclosed_to_master: false,
                    superseded: false,
                    dismissed: false,
                });
                added = true;
                continue;
            }
            let run_id = thr.latest_run_id.as_deref();
            let seed_id = format!("seed/{env}/{}/{happened_ms}", thr.id);
            let marked_unread = super::read_state::is_marked_unread(thr);
            if self.master_feed.entries.iter().any(|e| {
                e.env_id == env
                    && e.thread_id == thr.id
                    && (e.is_active()
                        || (!marked_unread
                            && e.dismissed
                            && (e.id == seed_id
                                || run_id.is_some_and(|rid| match &e.kind {
                                    MasterFeedKind::Finished { run_id: Some(r), .. }
                                    | MasterFeedKind::Failed { run_id: Some(r) }
                                    | MasterFeedKind::PlanReady { run_id: Some(r) } => r == rid,
                                    _ => false,
                                }))))
            }) {
                continue;
            }
            // Historical seeded cards carry no turn anchor so the HQ stream interleaves them
            // purely by their real `happened_ms` relative to HQ chat turns.
            self.master_feed.entries.push(MasterFeedEntry {
                id: seed_id,
                env_id: env.clone(),
                thread_id: thr.id.clone(),
                kind,
                happened_ms,
                after_master_msg_id: None,
                disclosed_to_master: false,
                superseded: false,
                dismissed: false,
            });
            added = true;
        }
        if added {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        }
        let mut scan_ids: Vec<String> = threads
            .iter()
            .filter(|thr| {
                thr.deleted_at.is_none()
                    && !thr.is_archived()
                    && thr.is_listed()
                    && !self.is_master_on(&env, &thr.id)
                    && thr
                        .latest_visible_message
                        .as_deref()
                        .is_some_and(|m| mentions_hub_event(&m.text))
            })
            .map(|thr| thr.id.clone())
            .collect();
        // Also scan up to 6 most recent unread finished inbox threads whose shell preview hit the
        // 512-char truncation cap, so ```r3-hub blocks at the bottom of long replies that finished
        // while r3 was closed or disconnected are caught automatically on reconnect.
        let mut truncated_unread: Vec<(i64, String)> = threads
            .iter()
            .filter(|thr| {
                thr.deleted_at.is_none()
                    && !thr.is_archived()
                    && thr.is_listed()
                    && thr.is_in_inbox()
                    && !thr.is_working_or_waiting()
                    && !self.is_master_on(&env, &thr.id)
                    && !scan_ids.iter().any(|id| id == &thr.id)
                    && self.timeline_slice_in_env(&env, &thr.id).is_empty()
                    && thr.latest_visible_message.as_deref().is_some_and(|m| {
                        (m.role.is_empty() || m.role.eq_ignore_ascii_case("assistant"))
                            && m.text.chars().count() >= 500
                    })
                    && self.is_thread_unread_in_env(&env, thr)
            })
            .map(|thr| {
                let ts = thr
                    .latest_result_completed_at()
                    .or(thr.latest_run_completed_at.as_deref())
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .unwrap_or(0);
                (ts, thr.id.clone())
            })
            .collect();
        truncated_unread.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, tid) in truncated_unread.into_iter().take(6) {
            scan_ids.push(tid);
        }
        for tid in scan_ids {
            self.scan_thread_preview_or_prefetch_hub_events(&env, &tid, false, true);
        }
        if self.is_master_page_active() {
            self.prefetch_recent_master_previews();
        }
    }

    /// Detects high-signal PR/CI flips (`ChecksFailed`, `ReadyToMerge`, `ChangesRequested`,
    /// `Merged`) for PRs linked to active threads and emits deduplicated, self-superseding entries
    /// into the Master stream. Never fires on the initial PR load or for unlinked org PRs.
    #[cfg(test)]
    pub(super) fn observe_master_pr_changes(&mut self, env_id: &str, prs: &[PullRequestEntry]) {
        self.observe_master_pr_changes_with_refresh(env_id, prs, false);
    }

    /// Same as `observe_master_pr_changes`, with `complete_repo_refresh` indicating a full,
    /// error-free open-PR refresh epoch so PRs that left a refreshed repository's open list
    /// immediately stop showing stale `ready` / `CI failed` pills.
    #[cfg(test)]
    pub(super) fn observe_master_pr_changes_with_refresh(
        &mut self,
        env_id: &str,
        prs: &[PullRequestEntry],
        complete_repo_refresh: bool,
    ) {
        let empty_errored: HashSet<String> = HashSet::new();
        self.observe_master_pr_changes_detailed(
            env_id,
            prs,
            complete_repo_refresh,
            &[],
            &empty_errored,
        );
    }

    /// Reconciles an environment's refreshed PR list with Hub's live PR signal tracker, superseding
    /// stale flips when PRs merge, close, develop conflicts, or vanish from a complete, untruncated,
    /// error-free open-PR refresh for their covered repositories.
    pub(super) fn observe_master_pr_changes_detailed(
        &mut self,
        env_id: &str,
        prs: &[PullRequestEntry],
        complete_repo_refresh: bool,
        covered_projects: &[String],
        errored_projects: &HashSet<String>,
    ) {
        let env = norm_env_id(env_id);
        let first_load = self.master_feed.pr_seeded_envs.insert(env.clone());
        let anchor = self.latest_master_turn_anchor();
        let mut added = false;
        let mut changed_existing = false;
        let mut seen_repos: HashSet<String> = HashSet::new();
        let mut seen_open_keys: HashSet<(String, u64)> = HashSet::new();

        for pr in prs {
            let repo_lower = pr.repository.to_ascii_lowercase();
            let errored_proj =
                !pr.project_id.is_empty() && errored_projects.contains(&pr.project_id);
            if !errored_proj && !repo_lower.is_empty() {
                seen_repos.insert(repo_lower.clone());
            }
            let key = (env.clone(), repo_lower.clone(), pr.number);
            let global_key = (repo_lower.clone(), pr.number);
            if !pr.project_id.is_empty() {
                self.master_feed
                    .pr_snapshot_projects
                    .insert(key.clone(), pr.project_id.clone());
            }
            if pr.state.eq_ignore_ascii_case("open") {
                seen_open_keys.insert(global_key.clone());
                if self.master_feed.pr_absent_from_open.remove(&global_key) {
                    changed_existing = true;
                }
            }
            let next = PrSignalSnapshot::from_entry(pr);
            let prev = self.master_feed.pr_snapshots.insert(key, next);
            let global_prev = self
                .master_feed
                .pr_global_snapshots
                .insert(global_key, next);

            if !next.is_open && self.supersede_stale_pr_entries(&pr.repository, pr.number, next) {
                changed_existing = true;
            }
            if first_load {
                if next.is_open
                    && self.supersede_stale_pr_entries(&pr.repository, pr.number, next)
                {
                    changed_existing = true;
                }
                continue;
            }
            let Some(prev) = prev else {
                if next.is_open
                    && self.supersede_stale_pr_entries(&pr.repository, pr.number, next)
                {
                    changed_existing = true;
                }
                continue;
            };
            let flip = if next.merged && !prev.merged {
                Some(PrFlipKind::Merged)
            } else if next.checks_failed && !prev.checks_failed {
                Some(PrFlipKind::ChecksFailed)
            } else if next.conflicting && !prev.conflicting {
                Some(PrFlipKind::Conflicting)
            } else if next.changes_requested && !prev.changes_requested {
                Some(PrFlipKind::ChangesRequested)
            } else if next.ready_to_merge && !prev.ready_to_merge {
                Some(PrFlipKind::ReadyToMerge)
            } else {
                None
            };
            let Some(change) = flip else {
                if prev != next
                    && (self.supersede_stale_pr_entries(&pr.repository, pr.number, next)
                        || self.has_active_non_merged_pr_entry(&pr.repository, pr.number))
                {
                    changed_existing = true;
                }
                continue;
            };
            // Suppress cross-server duplicates when another connected server already observed this
            // exact PR state transition.
            if let Some(gp) = global_prev {
                let already_global = match change {
                    PrFlipKind::Merged => gp.merged,
                    PrFlipKind::ChecksFailed => gp.checks_failed,
                    PrFlipKind::Conflicting => gp.conflicting,
                    PrFlipKind::ChangesRequested => gp.changes_requested,
                    PrFlipKind::ReadyToMerge => gp.ready_to_merge,
                };
                if already_global {
                    if self.supersede_stale_pr_entries(&pr.repository, pr.number, next) {
                        changed_existing = true;
                    }
                    continue;
                }
            }
            if self.emit_master_pr_flip(&env, &pr.repository, pr.number, change, anchor.clone()) {
                added = true;
            } else if self.supersede_stale_pr_entries(&pr.repository, pr.number, next) {
                changed_existing = true;
            }
        }

        // When a complete, untruncated, error-free open-PR refresh finishes, compute every
        // repository covered by this refresh (seen open repos + tracked project canonical repos +
        // repos previously seen under queried projects, excluding errored projects). Any PR in a
        // covered repo that is absent from `seen_open_keys` is no longer open on GitHub.
        let mut verify_targets: Vec<(String, String, Option<String>, String, u64)> = Vec::new();
        if complete_repo_refresh {
            let mut covered_repos = seen_repos;
            for p in self.projects_for_env(Some(&env)) {
                if p.archived_at.is_some() || errored_projects.contains(&p.id) {
                    continue;
                }
                if !covered_projects.is_empty() && !covered_projects.iter().any(|cp| cp == &p.id) {
                    continue;
                }
                if let Some(repo_lower) = Self::canonical_repo_name_for_project(p) {
                    covered_repos.insert(repo_lower);
                }
            }
            for ((c_env, repo_lower, _), pid) in &self.master_feed.pr_snapshot_projects {
                if c_env == &env
                    && !repo_lower.is_empty()
                    && !errored_projects.contains(pid)
                    && (covered_projects.is_empty()
                        || covered_projects.iter().any(|cp| cp == pid))
                {
                    covered_repos.insert(repo_lower.clone());
                }
            }

            if !covered_repos.is_empty() {
                // 1. PRs previously seen open in `pr_snapshots` that vanished from `seen_open_keys`.
                let vanished: Vec<(String, u64)> = self
                    .master_feed
                    .pr_snapshots
                    .iter()
                    .filter_map(|((c_env, repo_lower, num), snap)| {
                        if c_env == &env
                            && snap.is_open
                            && covered_repos.contains(repo_lower)
                            && !seen_open_keys.contains(&(repo_lower.clone(), *num))
                        {
                            Some((repo_lower.clone(), *num))
                        } else {
                            None
                        }
                    })
                    .collect();
                for (repo_lower, num) in vanished {
                    let abs_key = (repo_lower.clone(), num);
                    if self.master_feed.pr_absent_from_open.insert(abs_key.clone()) {
                        changed_existing = true;
                    }
                    let snap_key = (env.clone(), repo_lower.clone(), num);
                    if let Some(snap) = self.master_feed.pr_snapshots.get_mut(&snap_key) {
                        snap.is_open = false;
                        snap.ready_to_merge = false;
                        snap.checks_failed = false;
                        snap.conflicting = false;
                        snap.changes_requested = false;
                        snap.blocked = false;
                        snap.behind = false;
                    }
                    if let Some(gsnap) = self.master_feed.pr_global_snapshots.get_mut(&abs_key) {
                        gsnap.is_open = false;
                        gsnap.ready_to_merge = false;
                        gsnap.checks_failed = false;
                        gsnap.conflicting = false;
                        gsnap.changes_requested = false;
                        gsnap.blocked = false;
                        gsnap.behind = false;
                    }
                    if self.supersede_non_merged_pr_entries(&repo_lower, num) {
                        changed_existing = true;
                    }
                }

                // 2. Active thread PR links whose snapshot still claims open (or unknown) for a
                //    covered repo, yet are absent from the complete open-PR list (e.g. merged on
                //    GitHub before r3 started). Immediately drop their stale ready/open status and
                //    queue a bounded `pullRequests.summary` verification so GitHub's authoritative
                //    `merged` / `closed` state syncs into thread snapshots & sidebar badges.
                let mut absent_linked: Vec<(String, String, Option<String>, String, u64)> =
                    Vec::new();
                let mut seen_verify: HashSet<(String, u64)> = HashSet::new();
                let focused_env = norm_env_id(&self.environment.environment_id);
                let mut scan_threads = |t_env: &str, threads: &[ThreadShell]| {
                    for thr in threads {
                        if thr.deleted_at.is_some() || thr.is_archived() || thr.is_settled() {
                            continue;
                        }
                        for linked in thr.active_pull_requests() {
                            if linked.number == 0 || linked.repository.is_empty() {
                                continue;
                            }
                            let repo_lower = linked.repository.to_ascii_lowercase();
                            if !covered_repos.contains(&repo_lower) {
                                continue;
                            }
                            if seen_open_keys.contains(&(repo_lower.clone(), linked.number)) {
                                continue;
                            }
                            let snap_already_done = linked.state.as_deref().is_some_and(|st| {
                                st.eq_ignore_ascii_case("merged")
                                    || st.eq_ignore_ascii_case("closed")
                            });
                            if snap_already_done {
                                continue;
                            }
                            let key = (repo_lower, linked.number);
                            if seen_verify.insert(key) {
                                let project_id = if !linked.project_id.is_empty() {
                                    linked.project_id
                                } else {
                                    thr.project_id.clone()
                                };
                                absent_linked.push((
                                    t_env.to_owned(),
                                    project_id,
                                    linked.host,
                                    linked.repository,
                                    linked.number,
                                ));
                            }
                        }
                    }
                };
                scan_threads(&focused_env, self.threads.as_slice());
                for other in self.other_servers.list() {
                    if other.reach == Reach::Live {
                        let oenv = norm_env_id(&other.id);
                        scan_threads(&oenv, other.threads.as_slice());
                    }
                }
                for (t_env, project_id, host, repo, num) in absent_linked {
                    let repo_lower = repo.to_ascii_lowercase();
                    if self
                        .master_feed
                        .pr_absent_from_open
                        .insert((repo_lower.clone(), num))
                    {
                        changed_existing = true;
                    }
                    if self.supersede_non_merged_pr_entries(&repo_lower, num) {
                        changed_existing = true;
                    }
                    verify_targets.push((t_env, project_id, host, repo, num));
                }
            }
        }
        if added {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        } else if changed_existing {
            self.master_feed.bump();
        }
        if !verify_targets.is_empty() {
            self.verify_absent_linked_prs(&env, verify_targets);
        }
        if self.is_master_page_active() {
            self.prefetch_recent_master_previews();
        }
    }

    /// Dispatches bounded `LoadPullRequestSummary` checks for linked PRs absent from a complete
    /// open-PR refresh so thread snapshots and sidebar badges quickly receive GitHub's exact
    /// `"merged"` / `"closed"` state (or restore `"open"` if a brand-new PR was still indexing).
    fn verify_absent_linked_prs(
        &mut self,
        refreshed_env: &str,
        targets: Vec<(String, String, Option<String>, String, u64)>,
    ) {
        const MAX_VERIFY_PER_REFRESH: usize = 6;
        let now = Instant::now();
        let mut dispatched = 0usize;
        for (owner_env, project_id, host, repository, number) in targets {
            if dispatched >= MAX_VERIFY_PER_REFRESH {
                break;
            }
            if project_id.is_empty() || repository.is_empty() || number == 0 {
                continue;
            }
            let route_env = if self.env_is_live(Some(&owner_env)) {
                owner_env
            } else if self.env_is_live(Some(refreshed_env)) {
                refreshed_env.to_owned()
            } else {
                continue;
            };
            if self.is_pr_env_rate_limited(Some(&route_env), now) {
                continue;
            }
            let pr_key_l = crate::protocol::pr_identity_key(host.as_deref(), &repository, number)
                .to_ascii_lowercase();
            if self.pr_follow.linked_pr_summary_recently_read(&pr_key_l, now) {
                continue;
            }
            let cmd = ClientCommand::LoadPullRequestSummary {
                project_id,
                host,
                repository,
                number,
            };
            if self.send_to_pr_env(Some(&route_env), cmd) {
                self.pr_follow.mark_linked_pr_summary_read(pr_key_l, now);
                dispatched += 1;
            }
        }
    }

    /// Updates Hub's PR signal state from a single authoritative `PullRequestEntry` (e.g.
    /// `pullRequests.summary` or action summary response).
    pub(super) fn observe_master_single_pr(&mut self, env_id: Option<&str>, pr: &PullRequestEntry) {
        if pr.number == 0 || pr.repository.is_empty() {
            return;
        }
        let next = PrSignalSnapshot::from_entry(pr);
        self.observe_master_pr_snapshot(env_id, &pr.repository, pr.number, &pr.project_id, next);
    }

    /// Updates Hub's PR signal state from a single authoritative `PrSignalSnapshot` (e.g.
    /// `pullRequests.detail` or `pullRequests.summary`).
    pub(super) fn observe_master_pr_snapshot(
        &mut self,
        env_id: Option<&str>,
        repository: &str,
        number: u64,
        project_id: &str,
        next: PrSignalSnapshot,
    ) {
        if number == 0 || repository.is_empty() {
            return;
        }
        let env = norm_env_id(env_id.unwrap_or(&self.environment.environment_id));
        let repo_lower = repository.to_ascii_lowercase();
        let key = (env.clone(), repo_lower.clone(), number);
        let global_key = (repo_lower.clone(), number);
        if !project_id.is_empty() {
            self.master_feed
                .pr_snapshot_projects
                .insert(key.clone(), project_id.to_owned());
        }
        if next.is_open {
            self.master_feed.pr_absent_from_open.remove(&global_key);
        } else {
            self.master_feed
                .pr_absent_from_open
                .insert(global_key.clone());
        }
        let already_merged_entry = self.master_feed.entries.iter().any(|e| {
            matches!(
                &e.kind,
                MasterFeedKind::PrChanged {
                    repository: r,
                    number: n,
                    change: PrFlipKind::Merged,
                } if *n == number && r.eq_ignore_ascii_case(repository)
            )
        });
        let prev = self.master_feed.pr_snapshots.insert(key, next);
        let global_prev = self
            .master_feed
            .pr_global_snapshots
            .insert(global_key, next);

        let mut added = false;
        let superseded = self.supersede_stale_pr_entries(repository, number, next);
        if next.merged
            && !prev.is_some_and(|p| p.merged)
            && !global_prev.is_some_and(|gp| gp.merged)
            && !already_merged_entry
        {
            let anchor = self.latest_master_turn_anchor();
            added = self.emit_master_pr_flip(
                &env,
                repository,
                number,
                PrFlipKind::Merged,
                anchor,
            );
        }
        if added || superseded {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        } else {
            self.master_feed.bump();
        }
    }

    /// Marks a PR immediately terminal (`"merged"` or `"closed"`) in Hub's feed and snapshot state
    /// (called on r3 merge/close actions, checks terminal transitions, and merged thread snapshots).
    pub(super) fn note_master_pr_terminal(
        &mut self,
        env_id: Option<&str>,
        repository: &str,
        number: u64,
        state: &str,
        emit_receipt: bool,
    ) {
        if number == 0 || repository.is_empty() {
            return;
        }
        let merged = state.eq_ignore_ascii_case("merged");
        let closed = state.eq_ignore_ascii_case("closed");
        if !merged && !closed {
            return;
        }
        let env = norm_env_id(env_id.unwrap_or(&self.environment.environment_id));
        let repo_lower = repository.to_ascii_lowercase();
        let global_key = (repo_lower.clone(), number);
        let already_merged_entry = self.master_feed.entries.iter().any(|e| {
            matches!(
                &e.kind,
                MasterFeedKind::PrChanged {
                    repository: r,
                    number: n,
                    change: PrFlipKind::Merged,
                } if *n == number && r.eq_ignore_ascii_case(repository)
            )
        });
        let snap = PrSignalSnapshot {
            is_open: false,
            merged,
            closed,
            checks_failed: false,
            conflicting: false,
            changes_requested: false,
            blocked: false,
            behind: false,
            ready_to_merge: false,
        };
        let prev_global_merged = self
            .master_feed
            .pr_global_snapshots
            .get(&global_key)
            .is_some_and(|s| s.merged);
        self.master_feed
            .pr_snapshots
            .insert((env.clone(), repo_lower.clone(), number), snap);
        if !prev_global_merged || merged {
            self.master_feed
                .pr_global_snapshots
                .insert(global_key.clone(), snap);
        }
        self.master_feed.pr_absent_from_open.insert(global_key);
        let superseded = self.supersede_non_merged_pr_entries(&repo_lower, number);
        let mut added = false;
        if emit_receipt && merged && !already_merged_entry && !prev_global_merged {
            let anchor = self.latest_master_turn_anchor();
            added = self.emit_master_pr_flip(
                &env,
                repository,
                number,
                PrFlipKind::Merged,
                anchor,
            );
        }
        if added || superseded {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.mark_dirty();
        } else {
            self.master_feed.bump();
        }
    }

    fn has_active_non_merged_pr_entry(&self, repository: &str, number: u64) -> bool {
        self.master_feed.entries.iter().any(|e| {
            e.is_active()
                && matches!(
                    &e.kind,
                    MasterFeedKind::PrChanged {
                        repository: r,
                        number: n,
                        change,
                    } if *n == number
                        && r.eq_ignore_ascii_case(repository)
                        && !matches!(change, PrFlipKind::Merged)
                )
        })
    }

    fn supersede_non_merged_pr_entries(&mut self, repository: &str, number: u64) -> bool {
        let mut changed = false;
        for e in self.master_feed.entries.iter_mut() {
            if e.is_active()
                && matches!(
                    &e.kind,
                    MasterFeedKind::PrChanged {
                        repository: r,
                        number: n,
                        change,
                    } if *n == number
                        && r.eq_ignore_ascii_case(repository)
                        && !matches!(change, PrFlipKind::Merged)
                )
            {
                e.superseded = true;
                changed = true;
            }
        }
        changed
    }

    fn supersede_stale_pr_entries(
        &mut self,
        repository: &str,
        number: u64,
        snap: PrSignalSnapshot,
    ) -> bool {
        let mut changed = false;
        for e in self.master_feed.entries.iter_mut() {
            if !e.is_active() {
                continue;
            }
            let MasterFeedKind::PrChanged {
                repository: r,
                number: n,
                change,
            } = &e.kind
            else {
                continue;
            };
            if *n != number || !r.eq_ignore_ascii_case(repository) {
                continue;
            }
            let still_valid = match change {
                PrFlipKind::Merged => true,
                PrFlipKind::ReadyToMerge => snap.ready_to_merge,
                PrFlipKind::Conflicting => snap.is_open && snap.conflicting,
                PrFlipKind::ChecksFailed => snap.is_open && snap.checks_failed,
                PrFlipKind::ChangesRequested => snap.is_open && snap.changes_requested,
            };
            if !still_valid {
                e.superseded = true;
                changed = true;
            }
        }
        changed
    }

    fn emit_master_pr_flip(
        &mut self,
        env: &str,
        repository: &str,
        number: u64,
        change: PrFlipKind,
        anchor: Option<String>,
    ) -> bool {
        // Only surface PRs linked to a real thread (never unlinked org PRs that belong in the
        // dedicated PRs tab). Non-merged flips require a non-settled, non-archived thread.
        let allow_settled = matches!(change, PrFlipKind::Merged);
        let Some((owner_env, thread_id)) =
            self.find_thread_for_pr_any_env(env, repository, number, allow_settled)
        else {
            return false;
        };
        // Supersede any prior active `PrChanged` entry for this `(repository, number)` across
        // all environments so CI failed → Conflicts → Ready to merge → Merged never stacks cards.
        for e in self.master_feed.entries.iter_mut() {
            if !e.superseded
                && matches!(
                    &e.kind,
                    MasterFeedKind::PrChanged {
                        repository: r,
                        number: n,
                        ..
                    } if *n == number && r.eq_ignore_ascii_case(repository)
                )
            {
                e.superseded = true;
            }
        }
        let now_ms = now_epoch_ms();
        self.master_feed.entries.push(MasterFeedEntry {
            id: format!("pr/{owner_env}/{repository}/{number}/{change:?}/{now_ms}"),
            env_id: owner_env,
            thread_id,
            kind: MasterFeedKind::PrChanged {
                repository: repository.to_owned(),
                number,
                change,
            },
            happened_ms: now_ms,
            after_master_msg_id: anchor,
            disclosed_to_master: false,
            superseded: false,
            dismissed: false,
        });
        true
    }

    fn find_thread_for_pr_in_slice(
        threads: &[ThreadShell],
        repo: &str,
        number: u64,
        allow_settled: bool,
    ) -> Option<String> {
        let matches_pr = |t: &&ThreadShell| {
            t.deleted_at.is_none()
                && !t.is_archived()
                && (allow_settled || !t.is_settled())
                && t.active_pull_requests()
                    .iter()
                    .any(|p| p.number == number && p.repository.eq_ignore_ascii_case(repo))
        };
        // Prefer an active (non-settled) thread first even when `allow_settled` is true.
        threads
            .iter()
            .find(|t| matches_pr(t) && !t.is_settled())
            .or_else(|| threads.iter().find(|t| matches_pr(t)))
            .map(|t| t.id.clone())
    }

    fn find_thread_for_pr_any_env(
        &self,
        preferred_env: &str,
        repo: &str,
        number: u64,
        allow_settled: bool,
    ) -> Option<(String, String)> {
        let pref = norm_env_id(preferred_env);
        let focused = norm_env_id(&self.environment.environment_id);
        let check_env = |env: &str| -> Option<String> {
            if env == focused {
                Self::find_thread_for_pr_in_slice(
                    self.threads.as_slice(),
                    repo,
                    number,
                    allow_settled,
                )
            } else {
                self.other_servers.get(env).and_then(|o| {
                    Self::find_thread_for_pr_in_slice(
                        o.threads.as_slice(),
                        repo,
                        number,
                        allow_settled,
                    )
                })
            }
        };
        if let Some(tid) = check_env(&pref) {
            return Some((pref, tid));
        }
        if pref != focused
            && let Some(tid) = check_env(&focused)
        {
            return Some((focused, tid));
        }
        for other in self.other_servers.list() {
            let oid = norm_env_id(&other.id);
            if oid == pref || oid == focused || other.reach != Reach::Live {
                continue;
            }
            if let Some(tid) = Self::find_thread_for_pr_in_slice(
                other.threads.as_slice(),
                repo,
                number,
                allow_settled,
            ) {
                return Some((oid, tid));
            }
        }
        None
    }

    /// Looks up the freshest loaded `PullRequestEntry` for `(repo, number)` across the owning env
    /// first, then the focused env and live pooled servers.
    pub fn live_pr_entry(
        &self,
        env_id: &str,
        repo: &str,
        number: u64,
    ) -> Option<&PullRequestEntry> {
        let env = norm_env_id(env_id);
        let focused = norm_env_id(&self.environment.environment_id);
        let matches = |p: &&PullRequestEntry| {
            p.number == number && p.repository.eq_ignore_ascii_case(repo)
        };
        if env == focused {
            if let Some(pr) = self.pull_requests.iter().find(matches) {
                return Some(pr);
            }
        } else if let Some(pr) = self
            .other_servers
            .get(&env)
            .and_then(|o| o.live.pull_requests.iter().find(matches))
        {
            return Some(pr);
        }
        if env != focused
            && let Some(pr) = self.pull_requests.iter().find(matches)
        {
            return Some(pr);
        }
        for other in self.other_servers.list() {
            if norm_env_id(&other.id) == env {
                continue;
            }
            if let Some(pr) = other.live.pull_requests.iter().find(matches) {
                return Some(pr);
            }
        }
        None
    }

    /// Returns `true` if `(repo, number)` is irreversibly known to be merged across any live
    /// source in memory (PR lists, views, global snapshots, or `Merged` feed receipts).
    pub fn is_pr_known_merged_globally(&self, repo: &str, number: u64) -> bool {
        if number == 0 || repo.is_empty() {
            return false;
        }
        if self.master_feed.is_pr_known_merged_in_feed(repo, number) {
            return true;
        }
        let matches_entry = |p: &PullRequestEntry| {
            p.number == number
                && p.repository.eq_ignore_ascii_case(repo)
                && p.state.eq_ignore_ascii_case("merged")
        };
        if self.pull_requests.iter().any(matches_entry) {
            return true;
        }
        let matches_view = |v: &super::OpenPullRequestView| {
            v.number == number
                && v.repository.eq_ignore_ascii_case(repo)
                && (v
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.state.eq_ignore_ascii_case("merged"))
                    || v.fallback_state
                        .as_deref()
                        .is_some_and(|st| st.eq_ignore_ascii_case("merged")))
        };
        if self.active_pr_view.as_ref().is_some_and(matches_view)
            || self.cached_pr_views.values().any(matches_view)
        {
            return true;
        }
        for other in self.other_servers.list() {
            if other.live.pull_requests.iter().any(matches_entry)
                || other.live.active_pr_view.as_ref().is_some_and(matches_view)
                || other.live.cached_pr_views.values().any(matches_view)
            {
                return true;
            }
        }
        false
    }

    /// Returns `true` if `(repo, number)` is known to be merged or closed from ANY authoritative
    /// source in memory: live PR list, open/cached PR views (focused + pooled servers), thread PR
    /// link snapshots, recorded `Merged` feed receipts, global PR snapshots, or absence from a
    /// completed open-PR refresh for that repository.
    pub fn is_pr_known_closed_or_merged(
        &self,
        env_id: &str,
        thr: Option<&ThreadShell>,
        repo: &str,
        number: u64,
    ) -> bool {
        let is_done = |st: &str| {
            st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed")
        };
        if let Some(live) = self.live_pr_entry(env_id, repo, number)
            && is_done(&live.state)
        {
            return true;
        }
        let view_is_done = |v: &super::OpenPullRequestView| {
            v.number == number
                && v.repository.eq_ignore_ascii_case(repo)
                && (v.detail.as_ref().is_some_and(|d| is_done(&d.state))
                    || v.fallback_state.as_deref().is_some_and(is_done))
        };
        if self.active_pr_view.as_ref().is_some_and(view_is_done)
            || self.cached_pr_views.values().any(view_is_done)
        {
            return true;
        }
        for other in self.other_servers.list() {
            if other.live.active_pr_view.as_ref().is_some_and(view_is_done)
                || other.live.cached_pr_views.values().any(view_is_done)
            {
                return true;
            }
        }
        if let Some(t) = thr {
            for link in &t.pull_requests {
                if link.number == number
                    && (link.repository.is_empty() || link.repository.eq_ignore_ascii_case(repo))
                    && link
                        .snapshot
                        .as_deref()
                        .and_then(|s| s.state.as_deref())
                        .is_some_and(is_done)
                {
                    return true;
                }
            }
        }
        let repo_lower = repo.to_ascii_lowercase();
        if self
            .master_feed
            .pr_global_snapshots
            .get(&(repo_lower.clone(), number))
            .is_some_and(|s| s.merged || s.closed)
        {
            return true;
        }
        if self.master_feed.is_pr_known_merged_in_feed(repo, number) {
            return true;
        }
        self.master_feed
            .pr_absent_from_open
            .contains(&(repo_lower, number))
    }

    /// Resolves the freshest live `PrSignalSnapshot` and display title for `(repo, number)` across
    /// active/cached PR detail views, live `pull_requests` lists (focused + pooled), and thread
    /// link snapshots. Returns `None` when the PR is merged, closed, absent from a complete open-PR
    /// refresh, or has no live metadata in memory yet.
    pub(super) fn resolve_live_pr_signal_in_env(
        &self,
        env_id: &str,
        thr: Option<&ThreadShell>,
        linked: Option<&crate::protocol::ResolvedThreadPr>,
        repo: &str,
        number: u64,
    ) -> Option<(PrSignalSnapshot, Option<String>)> {
        if number == 0 || repo.is_empty() {
            return None;
        }
        if self.is_pr_known_closed_or_merged(env_id, thr, repo, number) {
            return None;
        }
        let synthetic = linked.is_none().then(|| crate::protocol::ResolvedThreadPr {
            project_id: thr.map(|t| t.project_id.clone()).unwrap_or_default(),
            host: None,
            repository: repo.to_owned(),
            number,
            url: String::new(),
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
        });
        let pr_ref = linked.or(synthetic.as_ref())?;
        let src = self.resolve_live_thread_pr_sources_in_env(Some(env_id), thr, pr_ref);
        let has_metadata = src.detail.is_some()
            || src.entry.is_some()
            || src.link_snap.is_some()
            || linked.is_some_and(|l| {
                l.state.is_some()
                    || l.checks_state.is_some()
                    || l.review_decision.is_some()
                    || l.mergeability.is_some()
                    || l.rebase_required.is_some()
                    || l.is_draft
            });
        if !has_metadata {
            return None;
        }
        let detail = src.detail;
        let entry = src.entry;
        let link_snap = src.link_snap;

        let detail_checks = detail.and_then(|d| crate::protocol::PullRequestCheck::overall(&d.checks));
        let entry_checks = entry.and_then(|e| e.checks_state.as_deref());
        let checks = if src.prefer_entry {
            entry_checks.or(detail_checks)
        } else {
            detail_checks.or(entry_checks)
        }
        .or_else(|| link_snap.and_then(|sn| sn.checks_state.as_deref()))
        .or_else(|| linked.and_then(|l| l.checks_state.as_deref()));

        let detail_review = detail.and_then(|d| d.review_decision.as_deref());
        let entry_review = entry.and_then(|e| e.review_decision.as_deref());
        let review = if src.prefer_entry {
            entry_review.or(detail_review)
        } else {
            detail_review.or(entry_review)
        }
        .or_else(|| link_snap.and_then(|sn| sn.review_decision.as_deref()))
        .or_else(|| linked.and_then(|l| l.review_decision.as_deref()));

        let detail_mergeability = detail
            .map(|d| d.mergeability.as_str())
            .filter(|m| crate::protocol::pr_mergeability_is_known(Some(m)));
        let entry_mergeability = entry
            .map(|e| e.mergeability.as_str())
            .filter(|m| crate::protocol::pr_mergeability_is_known(Some(m)));
        let snap_mergeability = link_snap
            .and_then(|sn| sn.mergeability.as_deref())
            .filter(|m| crate::protocol::pr_mergeability_is_known(Some(m)));
        let linked_mergeability = linked
            .and_then(|l| l.mergeability.as_deref())
            .filter(|m| crate::protocol::pr_mergeability_is_known(Some(m)));
        let mergeability = if src.prefer_entry {
            entry_mergeability.or(detail_mergeability)
        } else {
            detail_mergeability.or(entry_mergeability)
        }
        .or(snap_mergeability)
        .or(linked_mergeability);

        let detail_rebase = detail.and_then(|d| d.rebase_required);
        let entry_rebase = entry.and_then(|e| e.rebase_required);
        let rebase_required = if src.prefer_entry {
            entry_rebase.or(detail_rebase)
        } else {
            detail_rebase.or(entry_rebase)
        }
        .or_else(|| link_snap.and_then(|sn| sn.rebase_required))
        .or_else(|| linked.and_then(|l| l.rebase_required));

        let detail_mq = detail.and_then(|d| d.merge_queue.as_ref());
        let entry_mq = entry.and_then(|e| e.merge_queue.as_deref());
        let merge_queue = if src.prefer_entry {
            entry_mq.or(detail_mq)
        } else {
            detail_mq.or(entry_mq)
        };

        let snap = PrSignalSnapshot::from_fields(
            src.state,
            src.is_draft,
            checks,
            review,
            mergeability,
            detail.and_then(|d| d.merge_state_status.as_deref()),
            rebase_required,
            detail.and_then(|d| d.base_comparison.as_deref()),
            merge_queue,
        );
        if !snap.is_open {
            return None;
        }
        let detail_title = detail
            .map(|d| d.title.as_str())
            .filter(|t| !t.trim().is_empty());
        let entry_title = entry
            .map(|e| e.title.as_str())
            .filter(|t| !t.trim().is_empty());
        let title = if src.prefer_entry {
            entry_title.or(detail_title)
        } else {
            detail_title.or(entry_title)
        }
        .or_else(|| {
            link_snap
                .and_then(|sn| sn.title.as_deref())
                .filter(|t| !t.trim().is_empty())
        })
        .or_else(|| {
            linked
                .and_then(|l| l.title.as_deref())
                .filter(|t| !t.trim().is_empty())
        })
        .map(single_line_title)
        .filter(|t| !t.is_empty());
        Some((snap, title))
    }

    /// Returns whether a non-merged `PrChanged` entry no longer matches the live PR state (for
    /// example, a `ReadyToMerge` PR that has since been merged/closed or developed merge conflicts,
    /// or a `ChecksFailed` PR whose CI is now passing).
    pub fn is_pr_entry_stale(&self, entry: &MasterFeedEntry) -> bool {
        let MasterFeedKind::PrChanged {
            repository,
            number,
            change,
        } = &entry.kind
        else {
            return false;
        };
        if matches!(change, PrFlipKind::Merged) {
            return false;
        }
        let thr = self.thread_in_env(&entry.env_id, &entry.thread_id);
        if self.is_pr_known_closed_or_merged(&entry.env_id, thr, repository, *number) {
            return true;
        }
        let Some((snap, _)) =
            self.resolve_live_pr_signal_in_env(&entry.env_id, thr, None, repository, *number)
        else {
            return false;
        };
        match change {
            PrFlipKind::ReadyToMerge => !snap.ready_to_merge,
            PrFlipKind::Conflicting => !snap.is_open || !snap.conflicting,
            PrFlipKind::ChecksFailed => !snap.is_open || !snap.checks_failed,
            PrFlipKind::ChangesRequested => !snap.is_open || !snap.changes_requested,
            PrFlipKind::Merged => false,
        }
    }

    /// Dismisses a batch of stream entries (e.g. a coalesced PR card or a quiet bundle) from HQ
    /// without settling or modifying the underlying threads.
    pub fn dismiss_master_entries(&mut self, entry_ids: &[String]) {
        if entry_ids.is_empty() {
            return;
        }
        // News that was folded onto a hidden row would come back as a row of its own.
        let mut hid_custom = false;
        for ev in self.master_feed.custom_events.iter_mut() {
            if !ev.dismissed
                && entry_ids.iter().any(|id| id.strip_prefix("custom:") == Some(ev.id.as_str()))
            {
                ev.dismissed = true;
                hid_custom = true;
            }
        }
        if hid_custom {
            self.master_feed.mark_custom_dirty();
        }
        let mut changed = false;
        let mut matched: HashSet<&str> = HashSet::new();
        let mut dismissed_threads: HashSet<(String, String)> = HashSet::new();
        for e in self.master_feed.entries.iter_mut() {
            if entry_ids.iter().any(|id| id == &e.id) {
                matched.insert(e.id.as_str());
                dismissed_threads.insert((e.env_id.clone(), e.thread_id.clone()));
                if !e.dismissed {
                    e.dismissed = true;
                    changed = true;
                }
            }
        }
        // When dismissing a live-synthesized inbox row (`live/{env}/{tid}/{ms}`,
        // `woke/{env}/{tid}/{ms}`, or `run/{env}/{tid}/{ms}`) that had no persisted journal entry
        // yet, store a dismissed tombstone so explicit `Hide from Hub` persists cleanly until a
        // new run starts/finishes, a later snooze wakes, or it is marked unread.
        #[derive(Clone, Copy)]
        enum SyntheticKind {
            Live,
            Woke,
            Run,
        }
        let synthetic_to_tombstone: Vec<(String, String, String, i64, SyntheticKind)> = entry_ids
            .iter()
            .filter(|id| !matched.contains(id.as_str()))
            .filter_map(|id| {
                let (kind, rest) = if let Some(r) = id.strip_prefix("woke/") {
                    (SyntheticKind::Woke, r)
                } else if let Some(r) = id.strip_prefix("run/") {
                    (SyntheticKind::Run, r)
                } else {
                    (SyntheticKind::Live, id.strip_prefix("live/")?)
                };
                let (env_and_tid, ms_str) = rest.rsplit_once('/')?;
                let (env, tid) = env_and_tid.split_once('/')?;
                let ms = ms_str.parse::<i64>().ok()?;
                Some((id.clone(), norm_env_id(env), tid.to_owned(), ms, kind))
            })
            .collect();
        for (id, env, tid, ms, synth_kind) in synthetic_to_tombstone {
            dismissed_threads.insert((env.clone(), tid.clone()));
            let kind = match synth_kind {
                SyntheticKind::Woke => MasterFeedKind::Woke { woke_at_ms: ms },
                SyntheticKind::Run => {
                    let run_id = self
                        .thread_in_env(&env, &tid)
                        .and_then(active_run_id_for_thread)
                        .map(str::to_owned);
                    MasterFeedKind::Launched {
                        run_id,
                        batch_id: None,
                        group_id: None,
                        group_name: None,
                    }
                }
                SyntheticKind::Live => {
                    let run_id = self
                        .thread_in_env(&env, &tid)
                        .and_then(|t| t.latest_run_id.as_deref())
                        .map(str::to_owned);
                    MasterFeedKind::Finished {
                        run_id,
                        count: 1,
                        group_id: None,
                        group_name: None,
                    }
                }
            };
            self.master_feed.entries.push(MasterFeedEntry {
                id,
                env_id: env,
                thread_id: tid,
                kind,
                happened_ms: ms,
                after_master_msg_id: None,
                disclosed_to_master: true,
                superseded: false,
                dismissed: true,
            });
            changed = true;
        }
        // If any dismissed thread also has a live unseen snooze wake newer than its dismissed
        // entries, store a dismissed `Woke` tombstone so explicit `Hide from Hub` does not get
        // resurrected on the next projection pass.
        let wake_tombstones: Vec<(String, String, i64)> = dismissed_threads
            .iter()
            .filter_map(|(env, tid)| {
                let thr = self.thread_in_env(env, tid)?;
                let woke_ms = self.unseen_snooze_wake_ms_in_env(env, thr)?;
                let already = self.master_feed.entries.iter().any(|e| {
                    e.dismissed
                        && e.env_id == *env
                        && e.thread_id == *tid
                        && (matches!(e.kind, MasterFeedKind::Woke { woke_at_ms: w } if w == woke_ms)
                            || e.happened_ms >= woke_ms)
                });
                (!already).then(|| (env.clone(), tid.clone(), woke_ms))
            })
            .collect();
        for (env, tid, woke_ms) in wake_tombstones {
            self.master_feed.entries.push(MasterFeedEntry {
                id: format!("woke/{env}/{tid}/{woke_ms}"),
                env_id: env,
                thread_id: tid,
                kind: MasterFeedKind::Woke {
                    woke_at_ms: woke_ms,
                },
                happened_ms: woke_ms,
                after_master_msg_id: None,
                disclosed_to_master: true,
                superseded: false,
                dismissed: true,
            });
            changed = true;
        }
        // If any dismissed thread is currently running (e.g., hiding a thread that already had an
        // older Finished/Launched entry), store a dismissed `Launched` tombstone for the active
        // run so live running reconciliation does not immediately resurrect it, while still
        // allowing its completion or a subsequent run to surface normally.
        let now_ms = self.adjusted_epoch_ms();
        let completed_tombstones: Vec<(String, String, Option<String>, i64)> = dismissed_threads
            .iter()
            .filter_map(|(env, tid)| {
                let thr = self.thread_in_env(env, tid)?;
                if self.is_thread_running_for_hq(env, thr) {
                    return None;
                }
                let completed_ms = thr
                    .latest_result_completed_at()
                    .or(thr.latest_run_completed_at.as_deref())
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| {
                        thr.latest_visible_message
                            .as_deref()
                            .and_then(|m| parse_iso8601_utc_ms(&m.updated_at))
                    })
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .or_else(|| parse_iso8601_utc_ms(&thr.created_at))
                    .unwrap_or(now_ms);
                let run_id = thr.latest_run_id.as_deref();
                let already = self.master_feed.entries.iter().any(|e| {
                    if !e.dismissed || e.env_id != *env || e.thread_id != *tid {
                        return false;
                    }
                    match &e.kind {
                        MasterFeedKind::Finished { run_id: entry_run, .. }
                        | MasterFeedKind::Failed { run_id: entry_run }
                        | MasterFeedKind::PlanReady { run_id: entry_run } => {
                            if let (Some(er), Some(tr)) = (entry_run.as_deref(), run_id) {
                                er == tr
                            } else {
                                e.happened_ms >= completed_ms
                            }
                        }
                        MasterFeedKind::PrChanged { .. } | MasterFeedKind::Woke { .. } => {
                            e.happened_ms >= completed_ms
                        }
                        _ => false,
                    }
                });
                (!already).then(|| (env.clone(), tid.clone(), run_id.map(str::to_owned), completed_ms))
            })
            .collect();
        for (env, tid, run_id, completed_ms) in completed_tombstones {
            self.master_feed.entries.push(MasterFeedEntry {
                id: format!("live/{env}/{tid}/{completed_ms}"),
                env_id: env,
                thread_id: tid,
                kind: MasterFeedKind::Finished {
                    run_id,
                    count: 1,
                    group_id: None,
                    group_name: None,
                },
                happened_ms: completed_ms,
                after_master_msg_id: None,
                disclosed_to_master: true,
                superseded: false,
                dismissed: true,
            });
            changed = true;
        }
        let running_tombstones: Vec<(String, String, Option<String>, i64)> = dismissed_threads
            .into_iter()
            .filter_map(|(env, tid)| {
                let thr = self.thread_in_env(&env, &tid)?;
                if !self.is_thread_running_for_hq(&env, thr) {
                    return None;
                }
                let started_ms = running_sort_ms_for_thread(thr, now_ms);
                let active_run = active_run_id_for_thread(thr).map(str::to_owned);
                let already = self.master_feed.entries.iter().any(|e| {
                    if !e.dismissed || e.env_id != env || e.thread_id != tid {
                        return false;
                    }
                    match &e.kind {
                        MasterFeedKind::Launched { run_id: entry_run, .. } => {
                            if let (Some(er), Some(ar)) =
                                (entry_run.as_deref(), active_run.as_deref())
                            {
                                er == ar
                            } else {
                                active_run.is_none() && e.happened_ms >= started_ms
                            }
                        }
                        _ => false,
                    }
                });
                (!already).then_some((env, tid, active_run, started_ms))
            })
            .collect();
        for (env, tid, run_id, started_ms) in running_tombstones {
            self.master_feed.entries.push(MasterFeedEntry {
                id: format!("run/{env}/{tid}/{started_ms}"),
                env_id: env,
                thread_id: tid,
                kind: MasterFeedKind::Launched {
                    run_id,
                    batch_id: None,
                    group_id: None,
                    group_name: None,
                },
                happened_ms: started_ms,
                after_master_msg_id: None,
                disclosed_to_master: true,
                superseded: false,
                dismissed: true,
            });
            changed = true;
        }
        if changed {
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_dirty();
        }
    }

    /// Clears only the given `Read` row entry IDs from HQ (never touching unread work, `Decide`
    /// alerts, HQ chat turns, or underlying threads) and saves them for 1-click / `z` Undo.
    pub fn clear_read_master_entries(&mut self, entry_ids: &[String]) {
        if entry_ids.is_empty() {
            return;
        }
        let mut cleared = Vec::new();
        let mut matched: HashSet<&str> = HashSet::new();
        let mut cleared_entries = false;
        let mut cleared_custom = false;
        for e in self.master_feed.entries.iter_mut() {
            if e.is_active() && entry_ids.iter().any(|id| id == &e.id) {
                matched.insert(e.id.as_str());
                e.dismissed = true;
                cleared.push(e.id.clone());
                cleared_entries = true;
            }
        }
        // Also tombstone live-reconciled read rows (`live/{env}/{tid}/{ms}`) that had no persisted
        // journal entry yet so `Clear N read` persists cleanly and `Undo` restores them.
        let synthetic_live: Vec<(String, String, String, i64)> = entry_ids
            .iter()
            .filter(|id| !matched.contains(id.as_str()))
            .filter_map(|id| {
                let rest = id.strip_prefix("live/")?;
                let (env_and_tid, ms_str) = rest.rsplit_once('/')?;
                let (env, tid) = env_and_tid.split_once('/')?;
                let ms = ms_str.parse::<i64>().ok()?;
                Some((id.clone(), norm_env_id(env), tid.to_owned(), ms))
            })
            .collect();
        for (id, env, tid, ms) in synthetic_live {
            let run_id = self
                .thread_in_env(&env, &tid)
                .and_then(|t| t.latest_run_id.as_deref())
                .map(str::to_owned);
            self.master_feed.entries.push(MasterFeedEntry {
                id: id.clone(),
                env_id: env,
                thread_id: tid,
                kind: MasterFeedKind::Finished {
                    run_id,
                    count: 1,
                    group_id: None,
                    group_name: None,
                },
                happened_ms: ms,
                after_master_msg_id: None,
                disclosed_to_master: true,
                superseded: false,
                dismissed: true,
            });
            cleared.push(id);
            cleared_entries = true;
        }
        for ev in self.master_feed.custom_events.iter_mut() {
            if ev.is_active() && !ev.is_receipt() {
                let prefixed = format!("custom:{}", ev.id);
                if entry_ids.iter().any(|id| id == &prefixed || id == &ev.id) {
                    ev.dismissed = true;
                    cleared.push(prefixed);
                    cleared_custom = true;
                }
            }
        }
        if !cleared.is_empty() {
            let n = cleared.len();
            self.master_feed.last_cleared_read_ids = cleared;
            self.master_feed.frozen_visible_refs = None;
            self.set_notice_banner(format!(
                "Cleared {} read {} from Hub",
                n,
                if n == 1 { "row" } else { "rows" }
            ));
            if cleared_entries {
                self.master_feed.mark_dirty();
            }
            if cleared_custom {
                self.master_feed.mark_custom_dirty();
            }
        }
    }

    /// Clears non-merged dismissed tombstones for `(env_id, thread_id)` so a thread that
    /// resurfaced via Mark Unread or an active Hub entry stays visible after it is opened/viewed
    /// instead of dropping back into an older `Clear N read` / `Hide from Hub` tombstone.
    pub(crate) fn revive_dismissed_hub_thread(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        let mut removed_ids: HashSet<String> = HashSet::new();
        self.master_feed.entries.retain(|e| {
            let is_dismissed_tombstone = e.dismissed
                && norm_env_id(&e.env_id) == env
                && e.thread_id == thread_id
                && !matches!(
                    e.kind,
                    MasterFeedKind::PrChanged {
                        change: PrFlipKind::Merged,
                        ..
                    }
                );
            if is_dismissed_tombstone {
                removed_ids.insert(e.id.clone());
                false
            } else {
                true
            }
        });
        if !removed_ids.is_empty() {
            self.master_feed
                .last_cleared_read_ids
                .retain(|id| !removed_ids.contains(id));
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_dirty();
        }
    }

    /// Preserves a thread's Hub feed presence right before its visit timestamp advances:
    /// - If the thread woke from snooze and hasn't been visited since, persists a `Woke` entry so
    ///   clearing the unseen wake keeps it in place as `Read` instead of vanishing or jumping back.
    /// - If the thread was explicitly marked unread (including remotely on another client), clears
    ///   older dismissed tombstones so clearing the unread mark doesn't drop it from Hub.
    pub(crate) fn preserve_hub_thread_before_visit(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        let (woke_ms, marked_unread) = {
            let Some(thr) = self.thread_in_env(&env, thread_id) else {
                return;
            };
            (
                self.unseen_snooze_wake_ms_in_env(&env, thr),
                super::read_state::is_marked_unread(thr),
            )
        };
        if let Some(wms) = woke_ms {
            self.record_master_snooze_wake(&env, thread_id, wms);
        }
        if marked_unread {
            self.revive_dismissed_hub_thread(&env, thread_id);
        }
    }

    /// Returns whether `(env_id, thread_id)` currently has an active non-merged Hub stream entry.
    fn has_active_hub_thread_entry(&self, env_id: &str, thread_id: &str) -> bool {
        let env = norm_env_id(env_id);
        self.master_feed.entries.iter().any(|e| {
            e.is_active()
                && norm_env_id(&e.env_id) == env
                && e.thread_id == thread_id
                && !matches!(
                    e.kind,
                    MasterFeedKind::PrChanged {
                        change: PrFlipKind::Merged,
                        ..
                    }
                )
        })
    }

    fn queue_scroll_into_view(&mut self, key: String) {
        if !self.pending_scroll_into_view.contains(&key) {
            self.pending_scroll_into_view.push(key);
        }
    }

    /// Restores rows dismissed by the most recent `Clear N read` action.
    pub fn undo_clear_read_master_entries(&mut self) -> bool {
        let ids = std::mem::take(&mut self.master_feed.last_cleared_read_ids);
        if ids.is_empty() {
            return false;
        }
        let mut restored = 0usize;
        let mut restored_entries = false;
        let mut restored_custom = false;
        let mut drop_synthetic: HashSet<String> = HashSet::new();
        for e in self.master_feed.entries.iter_mut() {
            if e.dismissed && ids.iter().any(|id| id == &e.id) {
                if e.id.starts_with("live/") {
                    drop_synthetic.insert(e.id.clone());
                } else {
                    e.dismissed = false;
                }
                restored += 1;
                restored_entries = true;
            }
        }
        if !drop_synthetic.is_empty() {
            self.master_feed
                .entries
                .retain(|e| !drop_synthetic.contains(&e.id));
        }
        for ev in self.master_feed.custom_events.iter_mut() {
            if ev.dismissed {
                let prefixed = format!("custom:{}", ev.id);
                if ids.iter().any(|id| id == &prefixed || id == &ev.id) {
                    ev.dismissed = false;
                    restored += 1;
                    restored_custom = true;
                }
            }
        }
        if restored > 0 {
            self.master_feed.frozen_visible_refs = None;
            self.clear_notice_banner();
            if restored_entries {
                self.master_feed.mark_dirty();
            }
            if restored_custom {
                self.master_feed.mark_custom_dirty();
            }
            true
        } else {
            false
        }
    }

    pub fn set_master_hovered_row(&mut self, key: Option<(String, String)>) {
        if self.master_feed.hovered_row_key != key {
            self.master_feed.hovered_row_key = key;
            self.master_feed.bump();
        }
    }

    pub fn set_master_stream_hovered(&mut self, hovered: bool) {
        if self.master_feed.stream_hover_frozen == hovered {
            return;
        }
        self.master_feed.stream_hover_frozen = hovered;
        if hovered {
            let proj = self.project_hq_stream();
            // As on screen, oldest first (chronological, newest at the bottom).
            let mut order = Vec::new();
            for b in proj.bands {
                let mut band_items: Vec<(i64, String, String)> = Vec::new();
                for r in b.rows {
                    band_items.push((r.sort_ms, r.env_id, r.thread_id));
                }
                for ev in b.custom_events {
                    band_items.push((ev.sort_ms, CUSTOM_EVENT_ROW_ENV.to_owned(), ev.id));
                }
                band_items.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
                order.extend(band_items.into_iter().map(|(_, e, t)| (e, t)));
            }
            self.master_feed.frozen_row_order = order;
        } else {
            self.master_feed.frozen_row_order.clear();
            self.master_feed.hovered_row_key = None;
        }
        self.master_feed.bump();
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

    /// Lazily prefetches bounded snapshots for up to `MAX_PREVIEW_PREFETCH_BATCH` visible
    /// non-running Hub rows (newest-first, prioritizing `Decide` / `Unread` ahead of `Read`)
    /// that lack a fresh takeaway, so every row displays a 2-line preview subline automatically
    /// even when the server omits `latestVisibleMessage`.
    pub(crate) fn prefetch_recent_master_previews(&mut self) {
        let proj = self.project_hq_stream();
        let mut to_fetch: Vec<(String, String, String)> = Vec::new();
        for read_pass in [false, true] {
            'bands: for band in proj.bands.iter().rev() {
                for row in band.rows.iter().rev() {
                    if to_fetch.len() >= MAX_PREVIEW_PREFETCH_BATCH {
                        break 'bands;
                    }
                    let is_read = row.level == HqRowLevel::Read;
                    if is_read != read_pass
                        || row.is_running
                        || row.decide_reason == Some(HqDecideReason::Failed)
                    {
                        continue;
                    }
                    let Some(thr) = self.thread_in_env(&row.env_id, &row.thread_id) else {
                        continue;
                    };
                    if thr.deleted_at.is_some()
                        || thr.is_archived()
                        || thr.is_settled()
                        || thr.is_working_or_waiting()
                    {
                        continue;
                    }
                    let plan_ready = row.decide_reason == Some(HqDecideReason::PlanReady);
                    if self.thread_has_fresh_takeaway(&row.env_id, thr, plan_ready) {
                        continue;
                    }
                    let env = norm_env_id(&row.env_id);
                    let stamp = thread_preview_stamp(thr);
                    let dedup = (env.clone(), row.thread_id.clone(), stamp);
                    if self.master_feed.preview_prefetched.contains(&dedup)
                        || to_fetch
                            .iter()
                            .any(|(e, t, _)| e == &env && t == &row.thread_id)
                    {
                        continue;
                    }
                    to_fetch.push(dedup);
                }
            }
        }
        for (env, tid, stamp) in to_fetch {
            self.master_feed
                .preview_prefetched
                .insert((env.clone(), tid.clone(), stamp));
            self.enqueue_master_waiting_prefetch(&env, &tid);
        }
    }

    /// Returns whether the currently loaded timeline / cached page for `thr` is known to belong to
    /// an earlier run than `thr.latest_run_id` (or marked stale on a pooled server).
    pub(crate) fn timeline_slice_is_stale_for_thread(&self, env_id: &str, thr: &ThreadShell) -> bool {
        let env = norm_env_id(env_id);
        let latest_rid = thr.latest_run_id.as_deref().filter(|s| !s.is_empty());
        if norm_env_id(&self.environment.environment_id) == env {
            if self.timelines.contains_key(&thr.id) {
                if let Some(rid) = latest_rid
                    && let Some(run_map) = self.timeline_run_ids.get(&thr.id)
                    && !run_map.is_empty()
                    && !run_map.values().any(|r| r == rid)
                {
                    return true;
                }
            } else if let Some(page) = self.cached_thread_pages.get(&thr.id)
                && let Some(rid) = latest_rid
                && !page.run_ids.is_empty()
                && !page.run_ids.values().any(|r| r == rid)
            {
                return true;
            }
        } else if let Some(other) = self.other_servers.get(&env) {
            if other.live.stale_timeline_threads.contains(&thr.id) {
                return true;
            }
            if other.live.timelines.contains_key(&thr.id) {
                if let Some(rid) = latest_rid
                    && let Some(run_map) = other.live.timeline_run_ids.get(&thr.id)
                    && !run_map.is_empty()
                    && !run_map.values().any(|r| r == rid)
                {
                    return true;
                }
            } else if let Some(page) = other.live.cached_thread_pages.get(&thr.id)
                && let Some(rid) = latest_rid
                && !page.run_ids.is_empty()
                && !page.run_ids.values().any(|r| r == rid)
            {
                return true;
            }
        }
        false
    }

    /// Returns true when `thr` already has a fresh takeaway for its current run (via shell preview,
    /// compact `takeaway_cache`, or a non-stale in-memory timeline/cached page).
    fn thread_has_fresh_takeaway(&self, env_id: &str, thr: &ThreadShell, plan_ready: bool) -> bool {
        if thr
            .latest_visible_message
            .as_deref()
            .is_some_and(|m| !m.text.trim().is_empty())
        {
            return true;
        }
        let stamp = thread_preview_stamp(thr);
        if let Some(cached) = self.master_feed.cached_takeaway(env_id, &thr.id)
            && cached.stamp == stamp
            && (if plan_ready {
                cached.plan.is_some()
            } else {
                cached.assistant.is_some()
            })
        {
            return true;
        }
        if !self.timeline_slice_is_stale_for_thread(env_id, thr) {
            let slice = self.timeline_slice_in_env(env_id, &thr.id);
            let extracted = if plan_ready {
                extract_plan_takeaway_from_items(slice)
            } else {
                extract_assistant_takeaway_from_items(slice)
            };
            if extracted.is_some() {
                return true;
            }
        }
        false
    }

    /// Extracts and caches the compact takeaway for `(env_id, thread_id)` from `items` when they
    /// contain a substantive assistant reply or proposed plan. Never overwrites a prior takeaway
    /// with empty text (e.g. a `[UserMessage]`-only slice captured mid-run).
    pub(crate) fn record_thread_takeaway_from_items(
        &mut self,
        env_id: &str,
        thread_id: &str,
        items: &[TimelineItem],
        shell_hint: Option<&ThreadShell>,
    ) {
        let assistant = extract_assistant_takeaway_from_items(items);
        let plan = extract_plan_takeaway_from_items(items);
        if assistant.is_none() && plan.is_none() {
            return;
        }
        let env = norm_env_id(env_id);
        let live_thr = self.thread_in_env(&env, thread_id);
        let thr = live_thr.or(shell_hint);
        let stamp = match thr {
            Some(t) if t.is_working_or_waiting() => INCOMPLETE_TAKEAWAY_STAMP.to_owned(),
            Some(t) => thread_preview_stamp(t),
            None => INCOMPLETE_TAKEAWAY_STAMP.to_owned(),
        };
        if self.master_feed.store_takeaway(
            &env,
            thread_id,
            CachedTakeaway {
                stamp,
                assistant,
                plan,
            },
        ) {
            self.master_feed.bump();
        }
    }

    /// Snapshots `(env_id, thread_id)`'s current in-memory timeline or cached page into
    /// `takeaway_cache`, marking the stamp incomplete if the slice is stale or still running.
    pub(crate) fn record_thread_takeaway_from_env_slice(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        let slice = self.timeline_slice_in_env(&env, thread_id);
        let assistant = extract_assistant_takeaway_from_items(slice);
        let plan = extract_plan_takeaway_from_items(slice);
        if assistant.is_none() && plan.is_none() {
            return;
        }
        let stamp = match self.thread_in_env(&env, thread_id) {
            Some(t) if t.is_working_or_waiting() || self.timeline_slice_is_stale_for_thread(&env, t) => {
                INCOMPLETE_TAKEAWAY_STAMP.to_owned()
            }
            Some(t) => thread_preview_stamp(t),
            None => INCOMPLETE_TAKEAWAY_STAMP.to_owned(),
        };
        if self.master_feed.store_takeaway(
            &env,
            thread_id,
            CachedTakeaway {
                stamp,
                assistant,
                plan,
            },
        ) {
            self.master_feed.bump();
        }
    }

    /// Recomputes or clears `(env_id, thread_id)`'s cached takeaway after an item or run is
    /// explicitly removed (e.g., rollback), so rolled-back replies never linger in Hub.
    pub(crate) fn refresh_thread_takeaway_after_mutation(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        let slice = self.timeline_slice_in_env(&env, thread_id);
        let assistant = extract_assistant_takeaway_from_items(slice);
        let plan = extract_plan_takeaway_from_items(slice);
        if assistant.is_none() && plan.is_none() {
            if self.master_feed.remove_takeaway(&env, thread_id) {
                self.master_feed.bump();
            }
        } else {
            self.record_thread_takeaway_from_env_slice(&env, thread_id);
        }
    }

    /// Preserves lightweight takeaways for all focused-environment timelines and cached pages
    /// before an aggressive memory-pressure sweep clears heavy timeline structures.
    pub(crate) fn snapshot_focus_takeaways_before_clear(&mut self) {
        let env = norm_env_id(&self.environment.environment_id);
        let mut ids: Vec<String> = self
            .timelines
            .keys()
            .chain(self.cached_thread_pages.keys())
            .cloned()
            .collect();
        ids.sort();
        ids.dedup();
        for tid in ids {
            self.record_thread_takeaway_from_env_slice(&env, &tid);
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
            let thr = self.thread_in_env(&key.0, &key.1);
            let still_waiting = thr.is_some_and(ThreadShell::is_waiting_on_user);
            let still_needs_preview = !still_waiting
                && thr.is_some_and(|t| {
                    t.deleted_at.is_none()
                        && !t.is_archived()
                        && !t.is_settled()
                        && !t.is_working_or_waiting()
                        && self.master_feed.is_preview_prefetched(&key.0, &key.1)
                        && !self.thread_has_fresh_takeaway(&key.0, t, t.has_actionable_plan())
                });
            let queued = self.master_feed.prefetch_queue.contains(&key);
            let attempts = self.master_feed.prefetch_retries.entry(key.clone()).or_insert(0);
            if *attempts < 2 && (still_waiting || still_needs_preview) && !queued {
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
    /// or session reset so dropped RPCs never permanently exhaust the 4 concurrent slots or leave
    /// interrupted preview prefetches permanently poisoned in `preview_prefetched`).
    pub(crate) fn clear_master_prefetches_for_env(&mut self, env_id: &str) {
        let env = norm_env_id(env_id);
        let before = self.master_feed.prefetch_in_flight.len() + self.master_feed.prefetch_queue.len();
        self.master_feed.prefetch_in_flight.retain(|(e, _)| e != &env);
        self.master_feed.prefetch_queue.retain(|(e, _)| e != &env);
        self.master_feed.prefetch_retries.retain(|(e, _), _| e != &env);
        self.master_feed.clear_preview_prefetched_for_env(&env);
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
            } else {
                // Bridge not live yet — clear `preview_prefetched` so it can retry once connected.
                self.master_feed.unmark_preview_prefetched(env_id, thread_id);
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

    /// Server-clock-adjusted current epoch time (ms) for any environment (focused or pooled).
    pub(crate) fn adjusted_epoch_ms_for_env(&self, env_id: &str) -> i64 {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.adjusted_epoch_ms()
        } else {
            let offset = self
                .other_servers
                .get(&env)
                .and_then(|o| o.live.server_clock_offset_ms)
                .unwrap_or(0);
            now_epoch_ms().saturating_add(offset)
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

    /// Project title for `(env_id, project_id)`, omitting scratch / `"No project"` placeholders.
    pub fn project_title_in_env(&self, env_id: &str, project_id: &str) -> String {
        let env = norm_env_id(env_id);
        let raw = if norm_env_id(&self.environment.environment_id) == env {
            self.project_for(project_id)
                .filter(|p| !self.is_project_scratch(p))
                .map(|p| single_line_title(&p.title))
                .unwrap_or_default()
        } else if let Some(other) = self.other_servers.get(&env) {
            let t = single_line_title(other.project_title(project_id));
            if t.eq_ignore_ascii_case("no project") || t.eq_ignore_ascii_case("scratch") {
                String::new()
            } else {
                t
            }
        } else {
            String::new()
        };
        if raw.eq_ignore_ascii_case("no project") {
            String::new()
        } else {
            raw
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

    /// How much is under `Needs you` in Hub: what the threads ask, and what came from outside.
    pub fn hub_needs_count(&self) -> usize {
        self.attention_items().len() + self.master_feed.unread_decide_custom_count()
    }

    /// Whether plain read rows in Hub render as compact 1-line rows.
    pub fn hub_compact_read_rows(&self) -> bool {
        self.persisted.hub_compact_read_rows
    }

    /// Toggles compact 1-line read rows in Hub and persists the preference.
    pub fn toggle_hub_compact_read_rows(&mut self) {
        self.persisted.hub_compact_read_rows = !self.persisted.hub_compact_read_rows;
        self.save_persisted();
        self.master_feed.bump();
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
        if hovered {
            let focused = norm_env_id(&self.environment.environment_id);
            let items = self.attention_items();
            self.master_feed.frozen_auto_expanded_approval = items
                .iter()
                .find(|item| item.kind == AttentionKind::Approval)
                .and_then(|item| {
                    let env_id = norm_env_id(item.resolved_env_id(&focused));
                    let stable_key = item.stable_key(&focused);
                    let runtime_key = item.runtime_key();
                    let hydrated = matches!(
                        self.pending_request_in_env(&env_id, &runtime_key),
                        Some(TimelineItem::ApprovalRequest(_))
                    );
                    (hydrated && !self.master_feed.collapsed_approvals.contains(&stable_key))
                        .then_some(stable_key)
                });
            self.master_feed.frozen_needs_you_keys = items
                .iter()
                .map(|item| item.stable_key(&focused))
                .collect();
            self.master_feed.needs_you_hover_frozen = true;
        } else {
            self.master_feed.clear_needs_you_hover_freeze();
        }
        self.master_feed.bump();
    }

    /// Unified "currently running" predicate for HQ across focused and pooled servers.
    /// Threads blocked on user input (`is_waiting_on_user`) belong in `Needs you`, not `LIVE`.
    pub fn is_thread_running_for_hq(&self, env_id: &str, thr: &ThreadShell) -> bool {
        let env = norm_env_id(env_id);
        if thr.deleted_at.is_some()
            || thr.is_archived()
            || !thr.is_listed()
            || self.is_master_on(&env, &thr.id)
            || thr.is_waiting_on_user()
        {
            return false;
        }
        if norm_env_id(&self.environment.environment_id) == env {
            self.is_thread_effectively_busy(&thr.id) || thr.is_waiting()
        } else {
            thr.is_working_or_waiting()
        }
    }

    /// Collects all currently working threads across focused and live pooled environments for the
    /// Master header Ambient Live Bar and Working popover.
    pub fn master_working_threads(&self) -> Vec<(String, String, ThreadShell)> {
        let mut out = Vec::new();
        let focused = norm_env_id(&self.environment.environment_id);
        let focused_label = self.env_label_for(&focused);
        for t in self.threads.iter() {
            if self.is_thread_running_for_hq(&focused, t) {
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
                if self.is_thread_running_for_hq(&env, t) {
                    out.push((env.clone(), label.clone(), t.clone()));
                }
            }
        }
        out
    }

    /// Returns whether a thread is currently unread (never visited yet, or completed after its
    /// last visit) on either the focused server or a pooled `OtherServer`.
    pub fn is_thread_unread_in_env(&self, env_id: &str, thr: &ThreadShell) -> bool {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            if self.is_thread_unread(thr) {
                return true;
            }
            let has_visit = if self.server_tracks_visits() {
                thr.last_visited_at.is_some()
                    || matches!(
                        self.queued_change(&thr.id, true).map(|q| &q.change),
                        Some(crate::protocol::ThreadChange::Visit { .. })
                    )
            } else {
                self.persisted.thread_last_visited_at.contains_key(&thr.id)
            };
            !has_visit
        } else if let Some(other) = self.other_servers.get(&env) {
            if self.is_unseen_elsewhere(other, thr)
                || (!thr.is_working_or_waiting()
                    && !thr.is_archived()
                    && !other.live.draft_threads.contains(&thr.id)
                    && super::read_state::result_completed_ms(thr).is_some()
                    && ((other.tracks_visits() && super::read_state::is_marked_unread(thr))
                        || (!other.tracks_visits()
                            && other.live.thread_completed_unseen.contains(&thr.id))))
            {
                return true;
            }
            let has_visit = if other.tracks_visits() {
                thr.last_visited_at.is_some()
            } else {
                self.persisted.thread_last_visited_at.contains_key(&thr.id)
            };
            !has_visit
        } else {
            false
        }
    }

    /// Resolves a thread's full live PR stack (worst-first: `ChecksFailed`, `Conflicting`,
    /// `ChangesRequested`, `Blocked`, `Behind`, `ReadyToMerge`, `Open`), deduplicated by
    /// `(repo_lower, number)`.
    pub fn thread_pr_facts_in_env(
        &self,
        env_id: &str,
        thr: &ThreadShell,
        extra_flips: &[(String, u64, PrFlipKind)],
    ) -> Vec<HqPrFact> {
        let env = norm_env_id(env_id);
        let mut by_key: HashMap<(String, u64), HqPrFact> = HashMap::new();
        let mut live_resolved: HashSet<(String, u64)> = HashSet::new();

        for raw_linked in thr.active_pull_requests() {
            if raw_linked.number == 0 || raw_linked.repository.is_empty() {
                continue;
            }
            if self.is_pr_known_closed_or_merged(
                &env,
                Some(thr),
                &raw_linked.repository,
                raw_linked.number,
            ) {
                continue;
            }
            let repo_lower = raw_linked.repository.to_ascii_lowercase();
            let key = (repo_lower, raw_linked.number);
            if let Some((snap, title)) = self.resolve_live_pr_signal_in_env(
                &env,
                Some(thr),
                Some(&raw_linked),
                &raw_linked.repository,
                raw_linked.number,
            ) {
                live_resolved.insert(key.clone());
                if let Some(state) = snap.hq_state() {
                    let repository = self
                        .live_pr_entry(&env, &raw_linked.repository, raw_linked.number)
                        .map(|e| e.repository.clone())
                        .unwrap_or(raw_linked.repository);
                    by_key.insert(
                        key,
                        HqPrFact {
                            repository,
                            number: raw_linked.number,
                            state,
                            title,
                        },
                    );
                }
            } else {
                let is_closed_or_merged = raw_linked.state.as_deref().is_some_and(|st| {
                    st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed")
                });
                if is_closed_or_merged {
                    continue;
                }
                by_key.insert(
                    key,
                    HqPrFact {
                        repository: raw_linked.repository,
                        number: raw_linked.number,
                        state: HqPrState::Open,
                        title: raw_linked
                            .title
                            .as_deref()
                            .map(single_line_title)
                            .filter(|t| !t.is_empty()),
                    },
                );
            }
        }

        for (repo, num, flip) in extra_flips {
            if matches!(flip, PrFlipKind::Merged) {
                continue;
            }
            let key = (repo.to_ascii_lowercase(), *num);
            if self.is_pr_known_closed_or_merged(&env, Some(thr), repo, *num) {
                by_key.remove(&key);
                continue;
            }
            if let Some((snap, title)) =
                self.resolve_live_pr_signal_in_env(&env, Some(thr), None, repo, *num)
            {
                if let Some(state) = snap.hq_state() {
                    let repository = self
                        .live_pr_entry(&env, repo, *num)
                        .map(|e| e.repository.clone())
                        .unwrap_or_else(|| repo.clone());
                    by_key.insert(
                        key,
                        HqPrFact {
                            repository,
                            number: *num,
                            state,
                            title,
                        },
                    );
                } else {
                    by_key.remove(&key);
                }
            } else if !live_resolved.contains(&key) {
                let state = match flip {
                    PrFlipKind::ChecksFailed => HqPrState::ChecksFailed,
                    PrFlipKind::Conflicting => HqPrState::Conflicting,
                    PrFlipKind::ChangesRequested => HqPrState::ChangesRequested,
                    PrFlipKind::ReadyToMerge => HqPrState::ReadyToMerge,
                    PrFlipKind::Merged => continue,
                };
                by_key
                    .entry(key)
                    .and_modify(|existing| {
                        if state < existing.state {
                            existing.state = state;
                        }
                    })
                    .or_insert_with(|| HqPrFact {
                        repository: repo.clone(),
                        number: *num,
                        state,
                        title: None,
                    });
            }
        }

        let mut facts: Vec<HqPrFact> = by_key.into_values().collect();
        facts.sort_by_key(|f| (f.state, f.number));
        facts
    }

    /// Live running thread chips for the top Hub status ribbon across all live environments.
    pub fn master_live_items(&self) -> Vec<HqLiveItem> {
        let working = self.master_working_threads();
        let mut live: Vec<HqLiveItem> = Vec::with_capacity(working.len());
        for (env_id, env_label, thr) in working {
            let env = norm_env_id(&env_id);
            let prs = self.thread_pr_facts_in_env(&env, &thr, &[]);
            let alert_pr = prs
                .iter()
                .find(|p| {
                    matches!(
                        p.state,
                        HqPrState::ChecksFailed
                            | HqPrState::Conflicting
                            | HqPrState::ChangesRequested
                    )
                })
                .map(|p| (p.number, p.state));
            live.push(HqLiveItem {
                env_id: env,
                env_label,
                thread_id: thr.id,
                alert_pr,
            });
        }
        live
    }

    /// Computes the unified 1-row-per-thread HQ projection shared by stream rendering, keyboard
    /// triage, and `<r3_master_context>` visible references.
    pub fn project_hq_stream(&self) -> HqProjection {
        const ANCHOR_CLOCK_SKEW_MS: i64 = 120_000;

        let now_ms = self.adjusted_epoch_ms();

        let live = self.master_live_items();
        let running_set: HashSet<(String, String)> = live
            .iter()
            .map(|item| (item.env_id.clone(), item.thread_id.clone()))
            .collect();

        let home_env = self.home_master_env_id();
        let home_tid = self.home_master_thread_id().map(str::to_owned);
        let master_items = self.home_master_timeline_slice();

        fn turn_span_ts(slice: &[TimelineItem]) -> (Option<i64>, bool) {
            if let Some(TimelineItem::UserMessage { id, timestamp, .. }) = slice.first() {
                if let Some(ms) = parse_iso8601_utc_ms(timestamp) {
                    return (Some(ms), true);
                }
                if id.starts_with("local-") || timestamp.eq_ignore_ascii_case("now") {
                    return (Some(i64::MAX), true);
                }
            }
            for item in slice {
                match item {
                    TimelineItem::UserMessage { timestamp, .. }
                    | TimelineItem::AssistantMessage { timestamp, .. } => {
                        if let Some(ms) = parse_iso8601_utc_ms(timestamp) {
                            return (Some(ms), true);
                        }
                    }
                    other => {
                        let (started, updated) = other.work_timestamps();
                        if let Some(ms) = started
                            .and_then(parse_iso8601_utc_ms)
                            .or_else(|| updated.and_then(parse_iso8601_utc_ms))
                        {
                            return (Some(ms), true);
                        }
                    }
                }
            }
            (None, false)
        }

        let mut raw_spans: Vec<(usize, usize, String, Option<i64>, bool)> = Vec::new();
        if home_tid.is_some() && !master_items.is_empty() {
            let mut start = 0usize;
            let mut current_id = master_items[0].id().to_owned();
            for (idx, item) in master_items.iter().enumerate() {
                if idx > 0 && matches!(item, TimelineItem::UserMessage { .. }) {
                    let (raw_ms, has_ts) = turn_span_ts(&master_items[start..idx]);
                    raw_spans.push((start, idx, current_id, raw_ms, has_ts));
                    start = idx;
                    current_id = item.id().to_owned();
                }
            }
            let (raw_ms, has_ts) = turn_span_ts(&master_items[start..]);
            raw_spans.push((start, master_items.len(), current_id, raw_ms, has_ts));
        }

        let mut prev_ms = i64::MIN;
        let total_turns = raw_spans.len();
        let mut turn_spans: Vec<HqTurnSpan> = Vec::with_capacity(total_turns);
        if let Some(ref mtid) = home_tid {
            for idx in 0..total_turns {
                let (start, end, ref id, raw_ms, has_timestamp) = raw_spans[idx];
                let resolved = match raw_ms {
                    Some(ms) => ms,
                    None => raw_spans[idx + 1..]
                        .iter()
                        .find_map(|(_, _, _, ms, _)| ms.filter(|&m| m < i64::MAX))
                        .unwrap_or(if prev_ms > i64::MIN { prev_ms } else { now_ms }),
                };
                let sort_ms = resolved.max(prev_ms);
                prev_ms = sort_ms;
                turn_spans.push(HqTurnSpan {
                    env_id: home_env.clone(),
                    thread_id: mtid.clone(),
                    start,
                    end,
                    id: id.clone(),
                    sort_ms,
                    has_timestamp,
                    is_last: idx + 1 == total_turns,
                });
            }
        }

        // Consolidate stream entries strictly to 1 row per `(env_id, thread_id)`, separating
        // settled threads and merged PRs into receipts.
        struct ThreadAcc {
            env_id: String,
            thread_id: String,
            pr_flips: Vec<(String, u64, PrFlipKind)>,
            decide_event_ms: Option<i64>,
            finish_count: u32,
            sort_ms: i64,
            woke_at_ms: Option<i64>,
            has_woke_entry: bool,
            has_meaningful_ts: bool,
            anchor: Option<String>,
            is_seeded: bool,
            primary_entry_id: String,
            entry_ids: Vec<String>,
            batch_group_id: Option<String>,
            batch_group_name: Option<String>,
        }

        let mut thread_accs: HashMap<(String, String), ThreadAcc> = HashMap::new();
        let mut raw_receipts: Vec<(HqReceiptItem, Option<String>, bool)> = Vec::new();

        for e in self.master_feed.entries.iter() {
            if !e.is_active() {
                continue;
            }
            let env = norm_env_id(&e.env_id);
            if matches!(e.kind, MasterFeedKind::PrChanged { .. })
                && (e.is_unlinked_pr()
                    || self.thread_in_env(&env, &e.thread_id).is_none()
                    || self.is_pr_entry_stale(e))
            {
                continue;
            }

            // 1. Merged PRs always go to band receipts.
            if let MasterFeedKind::PrChanged {
                repository,
                number,
                change: PrFlipKind::Merged,
            } = &e.kind
            {
                raw_receipts.push((
                    HqReceiptItem {
                        entry_id: e.id.clone(),
                        env_id: env,
                        thread_id: e.thread_id.clone(),
                        happened_ms: e.happened_ms,
                        merged_pr: Some((repository.clone(), *number)),
                        custom_event: None,
                    },
                    e.after_master_msg_id.clone(),
                    e.id.starts_with("seed/"),
                ));
                continue;
            }

            let Some(thr) = self.thread_in_env(&env, &e.thread_id) else {
                continue;
            };
            if thr.deleted_at.is_some() || thr.is_snoozed() {
                continue;
            }

            // 2. Settled / archived threads always go to band receipts.
            if thr.is_settled() || thr.is_archived() {
                raw_receipts.push((
                    HqReceiptItem {
                        entry_id: e.id.clone(),
                        env_id: env,
                        thread_id: e.thread_id.clone(),
                        happened_ms: e.happened_ms,
                        merged_pr: None,
                        custom_event: None,
                    },
                    e.after_master_msg_id.clone(),
                    e.id.starts_with("seed/"),
                ));
                continue;
            }

            // 3. Active thread row consolidation (1 Thread = 1 Row). Threads already in the
            //    feed that start running again stay in place with `is_running: true` so the
            //    layout never jumps by yanking/re-inserting rows mid-session.
            let is_ready_only = matches!(
                e.kind,
                MasterFeedKind::PrChanged {
                    change: PrFlipKind::ReadyToMerge,
                    ..
                }
            );
            let is_seed = e.id.starts_with("seed/");
            let key = (env.clone(), e.thread_id.clone());
            let acc = thread_accs.entry(key).or_insert_with(|| ThreadAcc {
                env_id: env.clone(),
                thread_id: e.thread_id.clone(),
                pr_flips: Vec::new(),
                decide_event_ms: None,
                finish_count: 0,
                sort_ms: e.happened_ms,
                woke_at_ms: None,
                has_woke_entry: false,
                has_meaningful_ts: !is_ready_only,
                anchor: e.after_master_msg_id.clone(),
                is_seeded: is_seed,
                primary_entry_id: e.id.clone(),
                entry_ids: Vec::new(),
                batch_group_id: None,
                batch_group_name: None,
            });
            acc.entry_ids.push(e.id.clone());
            if !is_seed {
                acc.is_seeded = false;
            }
            // Only meaningful events (runs, failures, plans, PR alerts) move a row's timestamp/
            // band; ReadyToMerge updates the existing row in place without yanking it.
            if !is_ready_only {
                if !acc.has_meaningful_ts || e.happened_ms >= acc.sort_ms {
                    acc.sort_ms = e.happened_ms;
                    acc.anchor = e.after_master_msg_id.clone();
                    acc.primary_entry_id = e.id.clone();
                }
                acc.has_meaningful_ts = true;
            } else if !acc.has_meaningful_ts && e.happened_ms >= acc.sort_ms {
                acc.sort_ms = e.happened_ms;
                acc.anchor = e.after_master_msg_id.clone();
                acc.primary_entry_id = e.id.clone();
            }

            match &e.kind {
                MasterFeedKind::Finished { count, .. } => {
                    acc.finish_count = acc.finish_count.max(*count);
                }
                MasterFeedKind::Failed { .. } | MasterFeedKind::PlanReady { .. } => {
                    acc.decide_event_ms = Some(
                        acc.decide_event_ms
                            .map_or(e.happened_ms, |prev| prev.max(e.happened_ms)),
                    );
                }
                MasterFeedKind::Launched {
                    batch_id: Some(_),
                    group_id: Some(gid),
                    group_name,
                    ..
                } => {
                    acc.batch_group_id = Some(gid.clone());
                    if acc.batch_group_name.is_none() {
                        acc.batch_group_name = group_name.clone();
                    }
                }
                MasterFeedKind::Launched { .. } => {}
                MasterFeedKind::PrChanged {
                    repository,
                    number,
                    change,
                } => {
                    if matches!(
                        change,
                        PrFlipKind::ChecksFailed
                            | PrFlipKind::Conflicting
                            | PrFlipKind::ChangesRequested
                    ) {
                        acc.decide_event_ms = Some(
                            acc.decide_event_ms
                                .map_or(e.happened_ms, |prev| prev.max(e.happened_ms)),
                        );
                    }
                    acc.pr_flips.push((repository.clone(), *number, *change));
                }
                MasterFeedKind::Woke { .. } => {
                    acc.has_woke_entry = true;
                }
            }
        }

        // Reconcile live inbox shells against the journal so HQ and the sidebar never drift:
        // every active unsettled inbox thread with completed work, visible messages, open PRs,
        // actionable plans, or failures (including never-visited threads created externally or
        // during disconnect, read unsettled threads whose journal entries were pruned or happened
        // on another client, and cached threads on temporarily offline pooled servers) surfaces
        // in HQ unless the user explicitly hid or cleared this run.
        let is_dismissed_for = |env: &str, thr: &ThreadShell, completed_ms: i64| -> bool {
            if super::read_state::is_marked_unread(thr) {
                return false;
            }
            let run_id = thr.latest_run_id.as_deref();
            self.master_feed.entries.iter().any(|e| {
                if !e.dismissed || e.env_id != env || e.thread_id != thr.id {
                    return false;
                }
                match &e.kind {
                    MasterFeedKind::Finished { run_id: entry_run, .. }
                    | MasterFeedKind::Failed { run_id: entry_run }
                    | MasterFeedKind::PlanReady { run_id: entry_run } => {
                        if let (Some(er), Some(tr)) = (entry_run.as_deref(), run_id) {
                            er == tr
                        } else {
                            e.happened_ms >= completed_ms
                        }
                    }
                    MasterFeedKind::PrChanged { .. } | MasterFeedKind::Woke { .. } => {
                        e.happened_ms >= completed_ms
                    }
                    _ => false,
                }
            })
        };

        let is_wake_dismissed = |env: &str, thread_id: &str, woke_ms: i64| -> bool {
            self.master_feed.entries.iter().any(|e| {
                e.dismissed
                    && e.env_id == env
                    && e.thread_id == thread_id
                    && (matches!(e.kind, MasterFeedKind::Woke { woke_at_ms: w } if w == woke_ms)
                        || e.happened_ms >= woke_ms)
            })
        };

        let is_running_dismissed = |env: &str, thr: &ThreadShell, started_ms: i64| -> bool {
            let active_run = active_run_id_for_thread(thr);
            self.master_feed.entries.iter().any(|e| {
                if !e.dismissed || e.env_id != env || e.thread_id != thr.id {
                    return false;
                }
                match &e.kind {
                    MasterFeedKind::Launched {
                        run_id: entry_run, ..
                    } => {
                        if let (Some(er), Some(ar)) = (entry_run.as_deref(), active_run) {
                            er == ar
                        } else if entry_run.is_none() && thr.latest_run_completed_at.is_none() {
                            started_ms.saturating_sub(e.happened_ms) <= 120_000
                        } else {
                            e.happened_ms >= started_ms
                        }
                    }
                    _ => false,
                }
            })
        };

        let wall_now_ms = crate::protocol::epoch_ms_now();
        let focused_env_norm = norm_env_id(&self.environment.environment_id);
        let mut reconcile_thread =
            |env: &str, thr: &ThreadShell, is_unread_live: bool, is_draft: bool| {
                if thr.deleted_at.is_some()
                    || !thr.is_listed()
                    || !thr.is_in_inbox()
                    || thr.is_settled()
                    || thr.is_archived()
                    || thr.is_snoozed()
                    || self.is_master_on(env, &thr.id)
                    || thr.is_waiting_on_user()
                    || is_draft
                {
                    return;
                }
                let woke_ms = self.unseen_snooze_wake_ms_in_env_at(env, thr, wall_now_ms);
                let key = (env.to_owned(), thr.id.clone());
                let is_running = running_set.contains(&key);
                if let Some(acc) = thread_accs.get_mut(&key) {
                    if let Some(wms) = woke_ms {
                        acc.woke_at_ms = Some(wms);
                        if wms > acc.sort_ms {
                            acc.sort_ms = wms;
                            acc.has_meaningful_ts = true;
                            acc.anchor = None;
                            acc.is_seeded = false;
                        }
                    }
                    return;
                }
                if let Some(wms) = woke_ms {
                    if !is_wake_dismissed(env, &thr.id, wms) {
                        let wake_id = format!("woke/{env}/{}/{wms}", thr.id);
                        thread_accs.insert(
                            key,
                            ThreadAcc {
                                env_id: env.to_owned(),
                                thread_id: thr.id.clone(),
                                pr_flips: Vec::new(),
                                decide_event_ms: None,
                                finish_count: 0,
                                sort_ms: wms,
                                woke_at_ms: Some(wms),
                                has_woke_entry: true,
                                has_meaningful_ts: true,
                                anchor: None,
                                is_seeded: false,
                                primary_entry_id: wake_id.clone(),
                                entry_ids: vec![wake_id],
                                batch_group_id: None,
                                batch_group_name: None,
                            },
                        );
                        return;
                    }
                    if !is_running {
                        return;
                    }
                }
                if is_running {
                    let started_ms = running_sort_ms_for_thread(thr, now_ms);
                    if is_running_dismissed(env, thr, started_ms) {
                        return;
                    }
                    let run_entry_id = format!("run/{env}/{}/{started_ms}", thr.id);
                    thread_accs.insert(
                        key,
                        ThreadAcc {
                            env_id: env.to_owned(),
                            thread_id: thr.id.clone(),
                            pr_flips: Vec::new(),
                            decide_event_ms: None,
                            finish_count: 0,
                            sort_ms: started_ms,
                            woke_at_ms: None,
                            has_woke_entry: false,
                            has_meaningful_ts: true,
                            anchor: None,
                            is_seeded: false,
                            primary_entry_id: run_entry_id.clone(),
                            entry_ids: vec![run_entry_id],
                            batch_group_id: None,
                            batch_group_name: None,
                        },
                    );
                    return;
                }
                let is_actionable =
                    thr.has_actionable_plan() || (thr.needs_attention() && !thr.is_busy());
                let is_cancelled_or_stopped = matches!(
                    thr.effective_runtime_status(),
                    "interrupted" | "cancelled"
                ) || thr.latest_run_stop_requested == Some(true);
                let completed_at = thr
                    .latest_result_completed_at()
                    .or(thr.latest_run_completed_at.as_deref());
                let has_completed_work = !is_cancelled_or_stopped
                    && (completed_at.is_some()
                        || thr.latest_visible_message.is_some()
                        || thr.item_count > 0);
                let has_live_pr =
                    !has_completed_work && !self.thread_pr_facts_in_env(env, thr, &[]).is_empty();
                let _ = is_unread_live;
                if !is_actionable && !has_completed_work && !has_live_pr {
                    return;
                }
                let completed_ms = completed_at
                    .and_then(parse_iso8601_utc_ms)
                    .or_else(|| {
                        thr.latest_visible_message
                            .as_deref()
                            .and_then(|m| parse_iso8601_utc_ms(&m.updated_at))
                    })
                    .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                    .or_else(|| parse_iso8601_utc_ms(&thr.created_at))
                    .unwrap_or(now_ms);
                if is_dismissed_for(env, thr, completed_ms) {
                    return;
                }
                let live_id = format!("live/{env}/{}/{completed_ms}", thr.id);
                thread_accs.insert(
                    key,
                    ThreadAcc {
                        env_id: env.to_owned(),
                        thread_id: thr.id.clone(),
                        pr_flips: Vec::new(),
                        decide_event_ms: None,
                        finish_count: 1,
                        sort_ms: completed_ms,
                        woke_at_ms: None,
                        has_woke_entry: false,
                        has_meaningful_ts: true,
                        anchor: None,
                        is_seeded: true,
                        primary_entry_id: live_id.clone(),
                        entry_ids: vec![live_id],
                        batch_group_id: None,
                        batch_group_name: None,
                    },
                );
            };

        for thr in self.threads.iter() {
            let unread = self.is_thread_unread_in_env(&focused_env_norm, thr);
            let is_draft = self.draft_threads.contains(&thr.id);
            reconcile_thread(&focused_env_norm, thr, unread, is_draft);
        }
        for other in self.other_servers.list() {
            if matches!(other.reach, super::Reach::Refused(_)) {
                continue;
            }
            let env = norm_env_id(&other.id);
            for thr in other.threads.iter() {
                let unread = self.is_thread_unread_in_env(&env, thr);
                let is_draft = other.live.draft_threads.contains(&thr.id);
                reconcile_thread(&env, thr, unread, is_draft);
            }
        }

        // Resolve final row level + full live PR stack for each consolidated thread.
        let mut all_rows: Vec<HqThreadRow> = Vec::with_capacity(thread_accs.len());
        for (_, acc) in thread_accs {
            let Some(thr) = self.thread_in_env(&acc.env_id, &acc.thread_id) else {
                continue;
            };
            let prs = self.thread_pr_facts_in_env(&acc.env_id, thr, &acc.pr_flips);
            let decide_reason = if prs.iter().any(|p| p.state == HqPrState::ChecksFailed) {
                Some(HqDecideReason::ChecksFailed)
            } else if prs.iter().any(|p| p.state == HqPrState::Conflicting) {
                Some(HqDecideReason::Conflicting)
            } else if prs.iter().any(|p| p.state == HqPrState::ChangesRequested) {
                Some(HqDecideReason::ChangesRequested)
            } else if thr.needs_attention() && !thr.is_waiting_on_user() {
                Some(HqDecideReason::Failed)
            } else if thr.has_actionable_plan() {
                Some(HqDecideReason::PlanReady)
            } else {
                None
            };
            let seen_ms = self.thread_seen_until_ms_in_env(&acc.env_id, thr);
            let has_unseen_decide_event = decide_reason.is_some()
                && (acc
                    .decide_event_ms
                    .is_some_and(|ms| seen_ms.is_none_or(|s| ms > s))
                    || (matches!(
                        decide_reason,
                        Some(HqDecideReason::Failed | HqDecideReason::PlanReady)
                    ) && thr
                        .latest_result_completed_at()
                        .or(thr.latest_run_completed_at.as_deref())
                        .and_then(parse_iso8601_utc_ms)
                        .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
                        .is_some_and(|ms| seen_ms.is_none_or(|s| ms > s))));
            let is_unread = acc.woke_at_ms.is_some()
                || self.is_thread_unread_in_env(&acc.env_id, thr)
                || has_unseen_decide_event;
            let level = if decide_reason.is_some() && is_unread {
                HqRowLevel::Decide
            } else if is_unread {
                HqRowLevel::Unread
            } else {
                HqRowLevel::Read
            };
            let is_running = running_set.contains(&(acc.env_id.clone(), acc.thread_id.clone()));
            let is_peeked = self
                .master_feed
                .sheet_stack
                .iter()
                .any(|layer| layer.matches_thread(&acc.env_id, &acc.thread_id));
            let is_suppressed = !is_running
                && !is_peeked
                && decide_reason.is_none()
                && acc.woke_at_ms.is_none()
                && !acc.has_woke_entry
                && prs.is_empty()
                && acc.batch_group_id.is_none()
                && self.master_feed.is_thread_run_suppressed(
                    &acc.env_id,
                    &acc.thread_id,
                    thr.latest_run_id.as_deref(),
                    acc.sort_ms,
                );
            if is_suppressed {
                continue;
            }
            let row = HqThreadRow {
                env_id: acc.env_id,
                thread_id: acc.thread_id,
                level,
                decide_reason,
                is_running,
                prs,
                finish_count: acc.finish_count,
                sort_ms: acc.sort_ms,
                woke_at_ms: acc.woke_at_ms,
                anchor: acc.anchor,
                is_seeded: acc.is_seeded,
                primary_entry_id: acc.primary_entry_id,
                entry_ids: acc.entry_ids,
                batch_group_id: acc.batch_group_id,
                batch_group_name: acc.batch_group_name,
                folded: Vec::new(),
            };
            all_rows.push(row);
        }

        // Project standalone custom Hub events into active rows or band receipts.
        let mut all_custom_rows: Vec<HqCustomEventRow> = Vec::new();
        for ev in self.master_feed.custom_events.iter() {
            if !ev.is_active() {
                continue;
            }
            if ev.is_receipt() {
                raw_receipts.push((
                    HqReceiptItem {
                        entry_id: format!("custom:{}", ev.id),
                        env_id: ev
                            .env_id
                            .as_deref()
                            .map(norm_env_id)
                            .unwrap_or_else(|| CUSTOM_EVENT_ROW_ENV.to_owned()),
                        thread_id: ev
                            .thread_id
                            .clone()
                            .unwrap_or_else(|| format!("custom:{}", ev.id)),
                        happened_ms: ev.happened_ms,
                        merged_pr: None,
                        custom_event: Some(HqCustomReceipt {
                            id: ev.id.clone(),
                            key: ev.key.clone(),
                            source: ev.source.clone(),
                            title: ev.title.clone(),
                            summary: ev.summary.clone(),
                            repo: ev.repo.clone(),
                            pr: ev.pr,
                            url: ev.url.clone(),
                            env_id: ev.env_id.clone(),
                            thread_id: ev.thread_id.clone(),
                            can_reopen: ev.resolved && ev.level != CustomEventLevel::Receipt,
                        }),
                    },
                    ev.after_master_msg_id.clone(),
                    false,
                ));
                continue;
            }
            let level = match ev.level {
                CustomEventLevel::Decide => HqRowLevel::Decide,
                CustomEventLevel::Unread => {
                    if ev.read {
                        HqRowLevel::Read
                    } else {
                        HqRowLevel::Unread
                    }
                }
                CustomEventLevel::Receipt => continue,
            };
            let row = HqCustomEventRow {
                id: ev.id.clone(),
                key: ev.key.clone(),
                source: ev.source.clone(),
                title: ev.title.clone(),
                summary: ev.summary.clone(),
                badge: ev.badge.clone(),
                repo: ev.repo.clone(),
                pr: ev.pr,
                url: ev.url.clone(),
                prompt: ev.prompt.clone(),
                level,
                read: ev.read,
                env_id: ev.env_id.clone(),
                thread_id: ev.thread_id.clone(),
                sort_ms: ev.happened_ms,
                anchor: ev.after_master_msg_id.clone(),
            };
            // News about a pull request goes on the row of the thread that works on it. What
            // needs the user keeps its own place.
            let subject = (level != HqRowLevel::Decide)
                .then(|| {
                    all_rows
                        .iter_mut()
                        .filter(|thread| thread.is_about(&row))
                        .max_by(|a, b| {
                            a.sort_ms.cmp(&b.sort_ms).then_with(|| b.thread_id.cmp(&a.thread_id))
                        })
                })
                .flatten();
            match subject {
                Some(thread) => thread.fold(row),
                None => all_custom_rows.push(row),
            }
        }

        // Partition rows & receipts into chronological bands around HQ chat turns.
        let mut item_to_turn_idx: HashMap<&str, usize> = HashMap::new();
        for (t_idx, span) in turn_spans.iter().enumerate() {
            for item in &master_items[span.start..span.end] {
                if matches!(
                    item,
                    TimelineItem::UserMessage { .. } | TimelineItem::AssistantMessage { .. }
                ) {
                    item_to_turn_idx.insert(item.id(), t_idx);
                }
            }
        }

        let resolve_slot = |is_seed: bool, anchor: Option<&str>, ts: i64| -> Option<usize> {
            if turn_spans.is_empty() {
                return None;
            }
            let anchored = if is_seed {
                None
            } else {
                anchor
                    .and_then(|id| item_to_turn_idx.get(id).copied())
                    .filter(|&t_idx| {
                        let span = &turn_spans[t_idx];
                        !(span.has_timestamp
                            && span.sort_ms < i64::MAX
                            && ts.saturating_add(ANCHOR_CLOCK_SKEW_MS) < span.sort_ms)
                    })
            };
            if let Some(idx) = anchored {
                Some(idx)
            } else {
                let slot = turn_spans.partition_point(|span| span.sort_ms <= ts);
                slot.checked_sub(1)
            }
        };

        let finalize_band = |band_id: String,
                             after_turn: bool,
                             is_tail: bool,
                             turn: Option<HqTurnSpan>,
                             mut rows: Vec<HqThreadRow>,
                             mut custom_events: Vec<HqCustomEventRow>,
                             receipts_in: Vec<HqReceiptItem>|
         -> HqStreamBand {
            rows.sort_by(|a, b| {
                a.sort_ms.cmp(&b.sort_ms).then_with(|| a.thread_id.cmp(&b.thread_id))
            });
            custom_events.sort_by(|a, b| {
                a.sort_ms.cmp(&b.sort_ms).then_with(|| a.id.cmp(&b.id))
            });

            // Deduplicate receipts once per band (merged PRs globally by repo/number, settled
            // threads by env/thread, custom events by id).
            let mut receipts: Vec<HqReceiptItem> = Vec::new();
            let mut seen_r: HashMap<String, usize> = HashMap::new();
            for item in receipts_in {
                let dkey = if let Some(ref cev) = item.custom_event {
                    format!("custom/{}", cev.id)
                } else if let Some((repo, num)) = &item.merged_pr {
                    format!("pr/{}/{num}", repo.to_ascii_lowercase())
                } else {
                    format!("thr/{}/{}", item.env_id, item.thread_id)
                };
                if let Some(&idx) = seen_r.get(&dkey) {
                    if item.happened_ms >= receipts[idx].happened_ms {
                        receipts[idx] = item;
                    }
                } else {
                    seen_r.insert(dkey, receipts.len());
                    receipts.push(item);
                }
            }
            receipts.sort_by_key(|a| std::cmp::Reverse(a.happened_ms));

            let mut repos: HashSet<String> = HashSet::new();
            for r in &rows {
                let repo = self
                    .thread_in_env(&r.env_id, &r.thread_id)
                    .map(|t| self.project_title_in_env(&r.env_id, &t.project_id))
                    .unwrap_or_default();
                repos.insert(if repo.is_empty() {
                    "General".to_owned()
                } else {
                    repo
                });
            }
            for ev in &custom_events {
                let repo = ev
                    .repo
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        ev.env_id.as_deref().zip(ev.thread_id.as_deref()).and_then(|(e, t)| {
                            self.thread_in_env(e, t)
                                .map(|thr| self.project_title_in_env(e, &thr.project_id))
                                .filter(|p| !p.is_empty())
                        })
                    })
                    .unwrap_or_else(|| {
                        if ev.source.is_empty() {
                            "General".to_owned()
                        } else {
                            ev.source.clone()
                        }
                    });
                repos.insert(repo);
            }

            HqStreamBand {
                band_id,
                after_turn,
                is_tail,
                turn,
                rows,
                custom_events,
                receipts,
                distinct_repo_count: repos.len(),
            }
        };

        let mut bands = Vec::new();
        if !turn_spans.is_empty() {
            let mut pre_rows = Vec::new();
            let mut post_rows: Vec<Vec<HqThreadRow>> = vec![Vec::new(); turn_spans.len()];
            for row in all_rows {
                match resolve_slot(row.is_seeded, row.anchor.as_deref(), row.sort_ms) {
                    Some(idx) => post_rows[idx].push(row),
                    None => pre_rows.push(row),
                }
            }
            let mut pre_custom = Vec::new();
            let mut post_custom: Vec<Vec<HqCustomEventRow>> = vec![Vec::new(); turn_spans.len()];
            for ev in all_custom_rows {
                match resolve_slot(false, ev.anchor.as_deref(), ev.sort_ms) {
                    Some(idx) => post_custom[idx].push(ev),
                    None => pre_custom.push(ev),
                }
            }
            let mut pre_receipts = Vec::new();
            let mut post_receipts: Vec<Vec<HqReceiptItem>> = vec![Vec::new(); turn_spans.len()];
            for (rcpt, anchor, is_seed) in raw_receipts {
                match resolve_slot(is_seed, anchor.as_deref(), rcpt.happened_ms) {
                    Some(idx) => post_receipts[idx].push(rcpt),
                    None => pre_receipts.push(rcpt),
                }
            }
            if !pre_rows.is_empty() || !pre_custom.is_empty() || !pre_receipts.is_empty() {
                bands.push(finalize_band(
                    "pre".to_owned(),
                    false,
                    false,
                    None,
                    pre_rows,
                    pre_custom,
                    pre_receipts,
                ));
            }
            for (span, ((r_rows, r_custom), r_rcpts)) in turn_spans.into_iter().zip(
                post_rows
                    .into_iter()
                    .zip(post_custom)
                    .zip(post_receipts),
            ) {
                let is_last = span.is_last;
                let band_id = if is_last {
                    "tail".to_owned()
                } else {
                    span.id.clone()
                };
                bands.push(finalize_band(
                    band_id,
                    true,
                    is_last,
                    Some(span),
                    r_rows,
                    r_custom,
                    r_rcpts,
                ));
            }
        } else if !all_rows.is_empty()
            || !all_custom_rows.is_empty()
            || !raw_receipts.is_empty()
            || !self.master_feed.last_cleared_read_ids.is_empty()
        {
            let rcpts: Vec<HqReceiptItem> = raw_receipts.into_iter().map(|(r, _, _)| r).collect();
            bands.push(finalize_band(
                "tail".to_owned(),
                false,
                true,
                None,
                all_rows,
                all_custom_rows,
                rcpts,
            ));
        }

        HqProjection { live, bands }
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
        let proj = self.project_hq_stream();
        let mut flat: Vec<&HqThreadRow> = proj
            .bands
            .iter()
            .flat_map(|b| b.rows.iter())
            .collect();
        flat.reverse();

        let mut refs = Vec::new();
        for row in flat {
            if refs.len() >= 10 {
                break;
            }
            if !self.is_env_peer_linked_to_home(&row.env_id) {
                continue;
            }
            let title = self
                .thread_in_env(&row.env_id, &row.thread_id)
                .map(|t| single_line_title(&t.title))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| row.thread_id.clone());
            let pr_number = row.prs.first().map(|p| p.number);
            let kind_label = match row.decide_reason {
                Some(HqDecideReason::ChecksFailed) => "ci_failed".to_owned(),
                Some(HqDecideReason::Conflicting) => "conflicts".to_owned(),
                Some(HqDecideReason::ChangesRequested) => "changes_requested".to_owned(),
                Some(HqDecideReason::Failed) => "failed".to_owned(),
                Some(HqDecideReason::PlanReady) => "plan_ready".to_owned(),
                None if row.is_running => "running".to_owned(),
                None if row.woke_at_ms.is_some() => "woke".to_owned(),
                None if row.has_ready_pr() => "ready_to_merge".to_owned(),
                None if row.finish_count > 1 => format!("finished x{}", row.finish_count),
                None if row.level == HqRowLevel::Read => "read".to_owned(),
                None => "finished".to_owned(),
            };
            refs.push(MasterStreamRef {
                env_id: row.env_id.clone(),
                thread_id: row.thread_id.clone(),
                title,
                kind_label,
                pr_number,
                happened_ms: row.sort_ms,
            });
        }
        refs
    }

    /// Returns `(env_id, thread_id)` of the topmost stacked thread sheet, if any.
    pub fn master_top_sheet_thread(&self) -> Option<(&str, &str)> {
        match &self.master_feed.sheet_stack.last()?.kind {
            MasterSheetKind::Thread {
                env_id, thread_id, ..
            } => Some((env_id.as_str(), thread_id.as_str())),
            MasterSheetKind::PullRequest { .. }
            | MasterSheetKind::Recap
            | MasterSheetKind::CustomEvent { .. } => None,
        }
    }

    /// Returns `(env_id, pr_key)` of the topmost stacked PR sheet, if any.
    pub fn master_top_sheet_pr(&self) -> Option<(&str, &str)> {
        match &self.master_feed.sheet_stack.last()?.kind {
            MasterSheetKind::PullRequest { env_id, pr_key, .. } => {
                Some((env_id.as_str(), pr_key.as_str()))
            }
            _ => None,
        }
    }

    /// Returns whether the topmost Master Slide-Over Sheet is currently showing a native
    /// focused-server thread (`timeline::chat_workspace` / `diff_view::diff_workspace`).
    pub fn is_master_focused_thread_sheet_open(&self) -> bool {
        self.is_master_page_active()
            && self.master_top_sheet_thread().is_some_and(|(env, tid)| {
                norm_env_id(env) == norm_env_id(&self.environment.environment_id)
                    && self.selected_thread.as_deref() == Some(tid)
            })
    }

    /// Returns whether the topmost HQ Slide-Over Sheet is rendering the native focused-server
    /// chat workspace (including `"composer-input"`), i.e. focused server & `!show_diff`.
    pub fn is_master_focused_thread_chat_sheet_open(&self) -> bool {
        self.is_master_page_active()
            && self.master_feed.sheet_stack.last().is_some_and(|layer| {
                matches!(
                    &layer.kind,
                    MasterSheetKind::Thread {
                        env_id,
                        thread_id,
                        show_diff: false,
                    } if norm_env_id(env_id) == norm_env_id(&self.environment.environment_id)
                        && self.selected_thread.as_deref() == Some(thread_id.as_str())
                )
            })
    }

    /// Whether a text input owned by the topmost Hub Slide-Over Sheet currently has focus
    /// (native focused-server `"composer-input"` or remote-server `"master-sheet-reply-input"`).
    pub fn is_master_sheet_input_focused(&self) -> bool {
        if !self.is_master_page_active() || self.master_feed.sheet_stack.is_empty() {
            return false;
        }
        if self.is_master_focused_thread_chat_sheet_open() {
            self.composer.focused
        } else {
            self.master_feed.is_sheet_reply_focused()
        }
    }

    /// Clears focus and any pending auto-focus flags across Hub's composer and Slide-Over Sheet
    /// composers so keyboard triage (`j`/`k`/`[`/`]`/`e`/`s`/`r`/`Esc`) stays active without
    /// getting re-trapped in a text input.
    pub(crate) fn blur_master_composers(&mut self) {
        self.master.input.focused = false;
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        for layer in &mut self.master_feed.sheet_stack {
            layer.reply_input.focused = false;
        }
        if self.active_modal == ActiveModal::None
            || matches!(
                self.pending_focus_key.as_deref(),
                Some(super::MASTER_INPUT_KEY | "composer-input" | "master-sheet-reply-input")
            )
        {
            self.pending_focus_key = None;
        }
        // Sync `was_chat_composer_visible` so `apply_pending_layout_effects` never treats a
        // remote/diff/custom -> local thread transition as a freshly mounted composer to focus.
        self.resume_workspace_focus();
    }

    /// Blurs Hub and Slide-Over Sheet composers both in state and in the active Rune window.
    pub(crate) fn blur_master_composers_in_window(&mut self, tx: &mut rune::Tx) {
        self.blur_master_composers();
        tx.blur();
        self.apply_pending_layout_effects(tx);
    }

    /// Focuses the active composer chatbox for the current HQ surface:
    /// - Focused-server thread Slide-Over Sheet (Chat view): native `"composer-input"`.
    /// - Remote-server thread Slide-Over Sheet (Chat view): `"master-sheet-reply-input"`.
    /// - Base HQ canvas (no Slide-Over Sheet open): `MASTER_INPUT_KEY` (`"master-chatbox-input"`).
    /// - Diff / Recap sheets (no composer mounted): blurs composers cleanly.
    pub fn focus_active_master_composer(&mut self) {
        if self.is_master_new_work_active() {
            self.composer.focused = false;
            self.pending_focus_composer = false;
            self.pending_focus_composer_passes = 0;
            self.master.input.focused = false;
            for layer in &mut self.master_feed.sheet_stack {
                layer.reply_input.focused = false;
            }
            self.master_feed.new_work.input.focused = true;
            if !self.needs_connection() {
                self.pending_focus_key = Some(super::MASTER_NEW_WORK_INPUT_KEY.to_owned());
            }
            return;
        }
        if !self.is_master_page_active() {
            return;
        }
        let focused_env = norm_env_id(&self.environment.environment_id);
        match self.master_feed.sheet_stack.last() {
            Some(layer) => match &layer.kind {
                MasterSheetKind::Thread {
                    env_id,
                    thread_id,
                    show_diff: false,
                } => {
                    let is_native_chat = norm_env_id(env_id) == focused_env
                        && self.selected_thread.as_deref() == Some(thread_id.as_str());
                    self.master.input.focused = false;
                    if is_native_chat {
                        if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                            top.reply_input.focused = false;
                        }
                        self.pending_focus_key = None;
                        self.request_focus_composer();
                    } else {
                        self.composer.focused = false;
                        self.pending_focus_composer = false;
                        self.pending_focus_composer_passes = 0;
                        if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                            top.reply_input.focused = true;
                        }
                        self.pending_focus_key = Some("master-sheet-reply-input".to_owned());
                    }
                }
                MasterSheetKind::Thread {
                    show_diff: true, ..
                }
                | MasterSheetKind::PullRequest { .. }
                | MasterSheetKind::Recap
                | MasterSheetKind::CustomEvent { .. } => {
                    self.master.input.focused = false;
                    self.composer.focused = false;
                    self.pending_focus_composer = false;
                    self.pending_focus_composer_passes = 0;
                    if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                        top.reply_input.focused = false;
                    }
                    if matches!(
                        self.pending_focus_key.as_deref(),
                        Some(super::MASTER_INPUT_KEY | "composer-input" | "master-sheet-reply-input")
                    ) {
                        self.pending_focus_key = None;
                    }
                }
            },
            None => {
                self.composer.focused = false;
                self.pending_focus_composer = false;
                self.pending_focus_composer_passes = 0;
                if self.master_feed.focused_row_key.is_some() {
                    // Preserve `j`/`k` keyboard triage mode across sheet dismissal: keep the Hub
                    // composer unfocused so subsequent `j`/`k`/`Enter`/`e`/`r` keys continue
                    // driving triage instead of typing into the input box.
                    self.master.input.focused = false;
                    if matches!(
                        self.pending_focus_key.as_deref(),
                        Some(super::MASTER_INPUT_KEY | "composer-input" | "master-sheet-reply-input")
                    ) {
                        self.pending_focus_key = None;
                    }
                } else {
                    self.master.input.focused = true;
                    self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
                }
            }
        }
    }

    /// Focuses the active Hub / Slide-Over Sheet composer immediately on `tx`, while respecting
    /// active `j`/`k` triage mode when returning to the base Hub stream.
    pub fn focus_active_master_composer_in_window(&mut self, tx: &mut rune::Tx) {
        self.focus_active_master_composer();
        let keep_unfocused = !self.is_master_new_work_active()
            && ((self.master_feed.sheet_stack.is_empty()
                && self.master_feed.focused_row_key.is_some())
                || matches!(
                    self.master_feed.sheet_stack.last().map(|l| &l.kind),
                    Some(
                        MasterSheetKind::PullRequest { .. }
                            | MasterSheetKind::Recap
                            | MasterSheetKind::CustomEvent { .. }
                            | MasterSheetKind::Thread { show_diff: true, .. }
                    )
                ));
        if keep_unfocused {
            tx.blur();
        }
        self.apply_pending_layout_effects(tx);
    }

    /// Latest Hub `Decide` alert timestamp (PR alert flip, failed run, or ready plan) for
    /// `(env_id, thread_id)`, so viewing the thread or its PR advances `last_visited_at` past the
    /// alert even when the thread's own run finished earlier.
    pub(crate) fn latest_hub_decide_event_ms(&self, env_id: &str, thread_id: &str) -> Option<i64> {
        let env = norm_env_id(env_id);
        let mut latest = self
            .master_feed
            .entries
            .iter()
            .filter(|e| e.is_active() && norm_env_id(&e.env_id) == env && e.thread_id == thread_id)
            .filter(|e| match &e.kind {
                MasterFeedKind::PrChanged { change, .. } => {
                    matches!(
                        change,
                        PrFlipKind::ChecksFailed
                            | PrFlipKind::Conflicting
                            | PrFlipKind::ChangesRequested
                    ) && !self.is_pr_entry_stale(e)
                }
                MasterFeedKind::Failed { .. } | MasterFeedKind::PlanReady { .. } => true,
                _ => false,
            })
            .map(|e| e.happened_ms)
            .max();
        if let Some(thr) = self.thread_in_env(&env, thread_id)
            && ((thr.needs_attention() && !thr.is_waiting_on_user()) || thr.has_actionable_plan())
            && let Some(ms) = thr
                .latest_result_completed_at()
                .or(thr.latest_run_completed_at.as_deref())
                .and_then(parse_iso8601_utc_ms)
                .or_else(|| parse_iso8601_utc_ms(&thr.updated_at))
        {
            latest = Some(latest.map_or(ms, |prev| prev.max(ms)));
        }
        latest
    }

    /// Marks `(env_id, thread_id)` and any folded PR events on its Hub row as viewed/read,
    /// advancing the thread's visit timestamp past any pending Hub Decide alert.
    pub(crate) fn mark_hub_thread_viewed(&mut self, env_id: &str, thread_id: &str) {
        let env = norm_env_id(env_id);
        self.mark_folded_hub_events_read(&env, thread_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused && self.thread_by_id(thread_id).is_some() {
            let min_seen_ms = self.latest_hub_decide_event_ms(&env, thread_id);
            self.mark_thread_visited_through(thread_id, min_seen_ms);
        } else if !is_focused {
            self.mark_thread_visited_elsewhere(&env, thread_id);
        }
    }

    fn hydrate_master_sheet_target(
        &mut self,
        env: &str,
        thread_id: &str,
        show_diff: bool,
        focus_composer: bool,
    ) {
        if self.has_active_hub_thread_entry(env, thread_id)
            && self
                .thread_in_env(env, thread_id)
                .is_some_and(|t| !t.is_settled() && !t.is_archived())
        {
            self.revive_dismissed_hub_thread(env, thread_id);
        }
        self.preserve_hub_thread_before_visit(env, thread_id);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused && self.thread_by_id(thread_id).is_some() {
            // Load the real native r3 thread (`selected_thread`, `timelines`, `composer`, diffs)
            // directly into the Slide-Over Sheet while staying on `WorkspaceTab::Master`.
            self.load_thread_for_master_sheet(thread_id.to_owned());
        }
        self.mark_hub_thread_viewed(env, thread_id);
        if show_diff
            && is_focused
            && !self.thread_diffs.contains_key(thread_id)
        {
            let cwd = self.thread_by_id(thread_id).and_then(|t| {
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
                thread_id: thread_id.to_owned(),
                scope: crate::protocol::DiffScope::default(),
                cwd,
                last_turn: 0,
            });
        }
        if !is_focused && self.timeline_slice_in_env(env, thread_id).is_empty() {
            self.enqueue_master_waiting_prefetch(env, thread_id);
        }
        if focus_composer {
            self.focus_active_master_composer();
        } else {
            self.blur_master_composers();
        }
    }

    fn hydrate_master_sheet_pr(
        &mut self,
        env: &str,
        thread_id: Option<String>,
        pr: &crate::protocol::ResolvedThreadPr,
    ) {
        let env = norm_env_id(env);
        if let Some(ref tid) = thread_id
            && self.thread_in_env(&env, tid).is_some()
        {
            if self.has_active_hub_thread_entry(&env, tid)
                && self
                    .thread_in_env(&env, tid)
                    .is_some_and(|t| !t.is_settled() && !t.is_archived())
            {
                self.revive_dismissed_hub_thread(&env, tid);
            }
            self.preserve_hub_thread_before_visit(&env, tid);
            self.mark_hub_thread_viewed(&env, tid);
        }
        let target_env = (norm_env_id(&self.environment.environment_id) != env).then_some(env);
        self.ensure_pr_view_loaded_in_env(thread_id, target_env, pr.clone());
        self.focus_active_master_composer();
    }

    pub(crate) fn sync_top_master_sheet_native_thread(&mut self) {
        self.sync_top_master_sheet_native_thread_inner(true);
    }

    fn sync_top_master_sheet_native_thread_inner(&mut self, focus_composer: bool) {
        enum TopSync {
            Thread(String, String, bool),
            PullRequest(String, Option<String>, Box<crate::protocol::ResolvedThreadPr>),
            Other,
        }
        let next = match self.master_feed.sheet_stack.last() {
            Some(layer) => match &layer.kind {
                MasterSheetKind::Thread {
                    env_id,
                    thread_id,
                    show_diff,
                } => TopSync::Thread(env_id.clone(), thread_id.clone(), *show_diff),
                MasterSheetKind::PullRequest {
                    env_id, thread_id, ..
                } => {
                    if let Some(pr) = layer.pr.clone() {
                        TopSync::PullRequest(env_id.clone(), thread_id.clone(), pr)
                    } else {
                        TopSync::Other
                    }
                }
                MasterSheetKind::Recap | MasterSheetKind::CustomEvent { .. } => TopSync::Other,
            },
            None => TopSync::Other,
        };
        match next {
            TopSync::Thread(env, tid, show_diff) => {
                self.hydrate_master_sheet_target(&env, &tid, show_diff, focus_composer);
            }
            TopSync::PullRequest(env, thread_id, pr) => {
                self.hydrate_master_sheet_pr(&env, thread_id, &pr);
                if !focus_composer {
                    self.blur_master_composers();
                }
            }
            TopSync::Other => {
                if focus_composer {
                    self.focus_active_master_composer();
                } else {
                    self.blur_master_composers();
                }
            }
        }
    }

    /// Snapshot of the current Hub Slide-Over Sheet stack identities for navigation history.
    pub(crate) fn current_master_sheet_kinds(&self) -> Vec<MasterSheetKind> {
        self.master_feed
            .sheet_stack
            .iter()
            .map(|layer| layer.kind.clone())
            .collect()
    }

    pub(super) fn is_master_sheet_kind_valid(&self, kind: &MasterSheetKind) -> bool {
        match kind {
            MasterSheetKind::Thread {
                env_id, thread_id, ..
            } => self
                .thread_in_env(env_id, thread_id)
                .is_some_and(|t| t.deleted_at.is_none()),
            MasterSheetKind::PullRequest { env_id, .. } => {
                let env = norm_env_id(env_id);
                norm_env_id(&self.environment.environment_id) == env
                    || self
                        .other_servers
                        .list()
                        .iter()
                        .any(|o| norm_env_id(&o.id) == env)
            }
            MasterSheetKind::Recap => true,
            MasterSheetKind::CustomEvent { event_id } => {
                self.custom_hub_event(event_id).is_some_and(HubCustomEvent::is_active)
            }
        }
    }

    /// Rebuilds `master_feed.sheet_stack` to match `kinds` (used by `Cmd+[` / `Cmd+]` navigation),
    /// reusing any already-open matching layer's unsent reply draft & metadata where possible.
    pub(super) fn restore_master_sheet_stack(&mut self, kinds: &[MasterSheetKind]) {
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        self.master_feed.snooze_menu_target = None;
        self.master_feed.context_menu_target = None;
        self.master_feed.close_pr_picker();

        let existing_layers = std::mem::take(&mut self.master_feed.sheet_stack);
        // Pure depth-1 lateral navigation (e.g. Cmd+[ / Cmd+] between two single-sheet threads)
        // keeps the anchored sheet shell in place instead of flying off-screen and back on.
        let lateral_single_id = (existing_layers.len() == 1 && kinds.len() == 1)
            .then(|| existing_layers[0].id);
        let mut used_ids: Vec<u64> = Vec::with_capacity(kinds.len());
        let mut restored = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let layer = match kind {
                MasterSheetKind::Thread {
                    env_id,
                    thread_id,
                    show_diff,
                } => {
                    let env = norm_env_id(env_id);
                    if let Some(mut existing) = existing_layers
                        .iter()
                        .find(|l| l.matches_thread(&env, thread_id) && !used_ids.contains(&l.id))
                        .cloned()
                    {
                        if let MasterSheetKind::Thread {
                            show_diff: ref mut existing_diff,
                            ..
                        } = existing.kind
                        {
                            *existing_diff = *show_diff;
                        }
                        used_ids.push(existing.id);
                        existing
                    } else {
                        let id = lateral_single_id
                            .filter(|id| !used_ids.contains(id))
                            .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
                        used_ids.push(id);
                        MasterSheetLayer::thread(id, env, thread_id.clone(), *show_diff)
                    }
                }
                MasterSheetKind::PullRequest {
                    env_id,
                    thread_id,
                    pr_key,
                    repository,
                    number,
                    source_event_id,
                } => {
                    let env = norm_env_id(env_id);
                    let existing_match = existing_layers
                        .iter()
                        .find(|l| l.matches_pr(&env, pr_key) && !used_ids.contains(&l.id));
                    let pr = if let Some(entry) = self.live_pr_entry(&env, repository, *number) {
                        crate::ui::prs_issues_view::make_resolved_pr_link(entry)
                    } else if let Some(cached) = self
                        .master_feed
                        .sheet_pr_cache
                        .get(&(env.clone(), pr_key.to_ascii_lowercase()))
                        .cloned()
                    {
                        cached
                    } else if let Some(existing_pr) =
                        existing_match.and_then(|l| l.pr.as_deref()).cloned()
                    {
                        existing_pr
                    } else {
                        self.resolve_master_pr_link(&env, repository, *number, thread_id.as_deref())
                    };
                    self.master_feed.cache_sheet_pr(&env, &pr);
                    let id = existing_match
                        .map(|l| l.id)
                        .or_else(|| lateral_single_id.filter(|id| !used_ids.contains(id)))
                        .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
                    used_ids.push(id);
                    MasterSheetLayer::pull_request(
                        id,
                        env,
                        thread_id.clone(),
                        pr,
                        source_event_id.clone(),
                    )
                }
                MasterSheetKind::Recap => {
                    let id = existing_layers
                        .iter()
                        .find(|l| {
                            matches!(l.kind, MasterSheetKind::Recap) && !used_ids.contains(&l.id)
                        })
                        .map(|l| l.id)
                        .or_else(|| lateral_single_id.filter(|id| !used_ids.contains(id)))
                        .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
                    used_ids.push(id);
                    MasterSheetLayer::recap(id)
                }
                MasterSheetKind::CustomEvent { event_id } => {
                    let id = existing_layers
                        .iter()
                        .find(|l| l.matches_custom_event(event_id) && !used_ids.contains(&l.id))
                        .map(|l| l.id)
                        .or_else(|| lateral_single_id.filter(|id| !used_ids.contains(id)))
                        .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
                    used_ids.push(id);
                    MasterSheetLayer::custom_event(id, event_id.clone())
                }
            };
            restored.push(layer);
        }
        self.master_feed.sheet_stack = restored;
    }

    fn record_master_sheet_nav_transition(
        &mut self,
        prev_nav: Option<super::NavEntry>,
        prev_kinds: Vec<MasterSheetKind>,
    ) {
        let next_kinds = self.current_master_sheet_kinds();
        if prev_kinds == next_kinds {
            return;
        }
        if self.is_master_page_active() {
            self.record_nav_transition(prev_nav, super::NavEntry::Master(next_kinds));
        }
    }

    /// Opens a thread as the primary Slide-Over Sheet on top of Master (Layer 1).
    pub fn master_peek_thread(&mut self, env_id: String, thread_id: String) {
        self.master_peek_thread_inner(env_id, thread_id, true);
    }

    fn master_peek_thread_inner(
        &mut self,
        env_id: String,
        thread_id: String,
        focus_composer: bool,
    ) {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        let env = norm_env_id(&env_id);
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        self.master_feed.pr_picker = None;
        if self.master_feed.focused_row_key.is_some() {
            self.master_feed.focused_row_key = Some((env.clone(), thread_id.clone()));
        }
        if let Some(top) = self.master_feed.sheet_stack.last_mut()
            && top.matches_thread(&env, &thread_id)
        {
            if let MasterSheetKind::Thread {
                ref mut show_diff, ..
            } = top.kind
            {
                *show_diff = false;
            }
        } else {
            // Keep Layer 0's shell identity when stepping/switching laterally while a sheet is
            // already open; allocate a fresh ID when opening from base Hub so it slides in cleanly.
            let id = self
                .master_feed
                .sheet_stack
                .first()
                .map(|l| l.id)
                .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
            self.master_feed.sheet_stack.clear();
            self.master_feed.sheet_stack.push(MasterSheetLayer::thread(
                id,
                env.clone(),
                thread_id.clone(),
                false,
            ));
        }
        self.hydrate_master_sheet_target(&env, &thread_id, false, focus_composer);
        self.queue_scroll_into_view(format!("master-row/{env}/{thread_id}"));
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    /// Pushes a thread as the NEXT stacked Slide-Over Sheet layer on top of any already-open sheet
    /// (up to 4 layers deep; clicking an already-stacked thread brings it cleanly to the top).
    pub fn push_master_sheet_thread(&mut self, env_id: String, thread_id: String) {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        let env = norm_env_id(&env_id);
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        if let Some(pos) = self
            .master_feed
            .sheet_stack
            .iter()
            .position(|layer| layer.matches_thread(&env, &thread_id))
        {
            let mut existing = self.master_feed.sheet_stack.remove(pos);
            if let MasterSheetKind::Thread {
                ref mut show_diff, ..
            } = existing.kind
            {
                *show_diff = false;
            }
            self.master_feed.sheet_stack.push(existing);
        } else {
            if self.master_feed.sheet_stack.len() >= 4 {
                self.master_feed.sheet_stack.remove(0);
            }
            let id = self.master_feed.alloc_sheet_id();
            self.master_feed.sheet_stack.push(MasterSheetLayer::thread(
                id,
                env.clone(),
                thread_id.clone(),
                false,
            ));
        }
        self.hydrate_master_sheet_target(&env, &thread_id, false, true);
        self.queue_scroll_into_view(format!("master-row/{env}/{thread_id}"));
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    /// Pushes a Pull Request detail view as the next stacked Slide-Over Sheet layer on top of any
    /// open thread sheet (pushing the thread sheet further to the left with a clickable peeking
    /// edge). Switching between PRs of the same owning thread while a PR sheet is already on top
    /// replaces the PR layer in place so `← <Thread>` / `Esc` still returns straight to the thread.
    pub fn push_master_sheet_pr(
        &mut self,
        env_id: String,
        thread_id: Option<String>,
        pr: crate::protocol::ResolvedThreadPr,
    ) {
        self.push_master_sheet_pr_with_event(env_id, thread_id, pr, None);
    }

    pub fn push_master_sheet_pr_with_event(
        &mut self,
        env_id: String,
        thread_id: Option<String>,
        pr: crate::protocol::ResolvedThreadPr,
        source_event_id: Option<String>,
    ) {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        let env = norm_env_id(&env_id);
        let pr_key = pr.key();
        self.master_feed.cache_sheet_pr(&env, &pr);
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        self.master_feed.snooze_menu_target = None;
        self.master_feed.context_menu_target = None;
        self.master_feed.close_pr_picker();

        if let Some(pos) = self
            .master_feed
            .sheet_stack
            .iter()
            .position(|layer| layer.matches_pr(&env, &pr_key))
        {
            self.master_feed.sheet_stack.truncate(pos + 1);
            if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                top.pr = Some(Box::new(pr.clone()));
                if let MasterSheetKind::PullRequest {
                    thread_id: ref mut top_tid,
                    source_event_id: ref mut top_ev,
                    ..
                } = top.kind
                {
                    *top_tid = thread_id.clone();
                    *top_ev = source_event_id.clone();
                }
            }
        } else if matches!(
            self.master_feed.sheet_stack.last().map(|l| &l.kind),
            Some(MasterSheetKind::PullRequest {
                env_id: top_env,
                thread_id: top_tid,
                source_event_id: top_ev,
                ..
            }) if norm_env_id(top_env) == env
                && ((top_tid == &thread_id && top_ev == &source_event_id)
                    || (top_ev.is_some() && source_event_id.is_some()))
        ) {
            if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                let keep_id = top.id;
                *top = MasterSheetLayer::pull_request(
                    keep_id,
                    env.clone(),
                    thread_id.clone(),
                    pr.clone(),
                    source_event_id.clone(),
                );
            }
        } else {
            if self.master_feed.sheet_stack.len() >= 4 {
                self.master_feed.sheet_stack.remove(0);
            }
            let id = self.master_feed.alloc_sheet_id();
            self.master_feed
                .sheet_stack
                .push(MasterSheetLayer::pull_request(
                    id,
                    env.clone(),
                    thread_id.clone(),
                    pr.clone(),
                    source_event_id.clone(),
                ));
        }
        self.hydrate_master_sheet_pr(&env, thread_id.clone(), &pr);
        if let Some(ref ev_id) = source_event_id {
            self.queue_scroll_into_view(format!("master-custom-row/{ev_id}"));
        }
        if let Some(ref tid) = thread_id {
            self.queue_scroll_into_view(format!("master-row/{env}/{tid}"));
        }
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    /// Opens a thread's Diff view in a Slide-Over Sheet (or switches the current sheet to Diff).
    pub fn master_peek_diff(&mut self, env_id: String, thread_id: String) {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        let env = norm_env_id(&env_id);
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        if self.master_feed.focused_row_key.is_some() {
            self.master_feed.focused_row_key = Some((env.clone(), thread_id.clone()));
        }
        if let Some(top) = self.master_feed.sheet_stack.last_mut()
            && top.matches_thread(&env, &thread_id)
        {
            if let MasterSheetKind::Thread {
                ref mut show_diff, ..
            } = top.kind
            {
                *show_diff = true;
            }
        } else {
            let id = self
                .master_feed
                .sheet_stack
                .first()
                .map(|l| l.id)
                .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
            self.master_feed.sheet_stack.clear();
            self.master_feed.sheet_stack.push(MasterSheetLayer::thread(
                id,
                env.clone(),
                thread_id.clone(),
                true,
            ));
        }
        self.hydrate_master_sheet_target(&env, &thread_id, true, false);
        self.queue_scroll_into_view(format!("master-row/{env}/{thread_id}"));
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    /// Opens Morning Recap in a Slide-Over Sheet on top of Master.
    pub fn master_peek_recap(&mut self) {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        let id = self
            .master_feed
            .sheet_stack
            .first()
            .map(|l| l.id)
            .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
        self.master_feed.sheet_stack.clear();
        self.master_feed.sheet_stack.push(MasterSheetLayer::recap(id));
        self.focus_active_master_composer();
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    pub fn custom_hub_event(&self, event_id: &str) -> Option<&HubCustomEvent> {
        self.master_feed.custom_events.iter().find(|e| e.id == event_id)
    }

    /// Opens what a custom event says in a Slide-Over Sheet on top of Hub.
    pub fn master_peek_custom_event(&mut self, event_id: &str) {
        if self.custom_hub_event(event_id).is_none() {
            return;
        }
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        self.mark_custom_hub_event_read(event_id);
        self.master_feed.clear_needs_you_hover_freeze();
        self.master_feed.working_popover_open = false;
        self.master_feed.pr_picker = None;
        if self.master_feed.focused_row_key.is_some() {
            self.master_feed.focused_row_key =
                Some((CUSTOM_EVENT_ROW_ENV.to_owned(), event_id.to_owned()));
        }
        let id = self
            .master_feed
            .sheet_stack
            .first()
            .map(|l| l.id)
            .unwrap_or_else(|| self.master_feed.alloc_sheet_id());
        self.master_feed.sheet_stack = vec![MasterSheetLayer::custom_event(id, event_id.to_owned())];
        self.queue_scroll_into_view(format!("master-custom-row/{event_id}"));
        self.focus_active_master_composer();
        self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
        self.master_feed.bump();
    }

    /// Closes the sheet about `event_id`, once it is settled there.
    pub fn leave_custom_event_sheet(&mut self, event_id: &str) {
        if self.master_feed.sheet_stack.last().is_some_and(|l| l.matches_custom_event(event_id)) {
            self.pop_master_sheet();
        }
    }

    /// The sources of the custom events in Hub, with their number, by name.
    pub fn hub_sources(&self) -> Vec<(String, usize)> {
        let mut counts: std::collections::BTreeMap<String, usize> = Default::default();
        for ev in self.master_feed.custom_events.iter().filter(|e| e.is_active()) {
            *counts.entry(ev.source.trim().to_ascii_lowercase()).or_default() += 1;
        }
        counts.into_iter().collect()
    }

    /// Whose rows the stream shows now. A source without events left counts as everything.
    pub fn hub_from(&self) -> HubFrom {
        match &self.master_feed.from {
            HubFrom::Source(source)
                if !self
                    .master_feed
                    .custom_events
                    .iter()
                    .any(|e| e.is_active() && e.source.trim().eq_ignore_ascii_case(source)) =>
            {
                HubFrom::Everything
            }
            from => from.clone(),
        }
    }

    pub fn set_hub_from(&mut self, from: HubFrom) {
        self.master_feed.from = from;
        self.master_feed.focused_row_key = None;
        self.master_feed.bump();
    }

    /// The user's own rule for a source, if they made one.
    pub fn hub_source_route(&self, source: &str) -> Option<HubRoute> {
        self.persisted
            .hub_source_routes
            .iter()
            .find(|r| r.source.eq_ignore_ascii_case(source.trim()))
            .map(|r| r.route)
    }

    /// From now on, events of `source` land in `route`. `None` lets each event say it itself.
    pub fn set_hub_source_route(&mut self, source: &str, route: Option<HubRoute>) {
        let source = source.trim().to_ascii_lowercase();
        self.persisted.hub_source_routes.retain(|r| r.source != source);
        if let Some(route) = route {
            self.persisted.hub_source_routes.push(crate::storage::HubSourceRoute { source, route });
        }
        self.save_persisted();
        self.master_feed.bump();
    }

    /// The choice on an event's sheet: a rule for its source, which this event follows too.
    pub fn route_custom_hub_event(&mut self, event_id: &str, route: HubRoute) {
        let Some(source) = self.custom_hub_event(event_id).map(|ev| ev.source.clone()) else {
            return;
        };
        self.set_hub_source_route(&source, Some(route));
        if let Some(level) = route.level()
            && let Some(ev) = self.master_feed.custom_events.iter_mut().find(|e| e.id == event_id)
            && (ev.level != level || ev.resolved)
        {
            ev.level = level;
            ev.resolved = level == CustomEventLevel::Receipt;
            ev.disclosed_to_master = false;
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_custom_dirty();
        }
    }

    pub fn toggle_hub_fold(&mut self, env_id: &str, thread_id: &str) {
        let key = (norm_env_id(env_id), thread_id.to_owned());
        if !self.master_feed.expanded_folds.remove(&key) {
            self.master_feed.expanded_folds.insert(key);
        }
        self.master_feed.bump();
    }

    /// Whoever opens a thread has seen the news that its row carried.
    pub(super) fn mark_folded_hub_events_read(&mut self, env_id: &str, thread_id: &str) {
        for id in self.folded_hub_event_ids(env_id, thread_id) {
            self.mark_custom_hub_event_read(&id);
        }
    }

    /// The events on the row of a thread, which have no row of their own.
    fn folded_hub_event_ids(&self, env_id: &str, thread_id: &str) -> Vec<String> {
        let has_any = self
            .master_feed
            .custom_events
            .iter()
            .any(|e| e.is_active() && !e.is_receipt() && e.pr.is_some());
        if !has_any {
            return Vec::new();
        }
        let env = norm_env_id(env_id);
        self.project_hq_stream()
            .bands
            .into_iter()
            .flat_map(|band| band.rows)
            .find(|row| row.env_id == env && row.thread_id == thread_id)
            .map(|row| row.folded.into_iter().map(|ev| ev.id).collect())
            .unwrap_or_default()
    }

    /// Settles a thread from its row or sheet. The news on the row is done with too, or it would
    /// come back as rows of its own.
    pub fn settle_with_folded_events(&mut self, env_id: &str, thread_id: &str) {
        for id in self.folded_hub_event_ids(env_id, thread_id) {
            self.resolve_custom_hub_event(&id);
        }
        self.settle_from_master(env_id, thread_id);
    }

    /// Default width of the docked Hub stream beside an open sheet for a given `stage_w`.
    pub fn default_docked_hub_width(stage_w: f32) -> f32 {
        (stage_w * 0.34).clamp(420.0, 440.0).round()
    }

    /// Maximum width of the docked Hub stream that still keeps `HUB_DOCK_MIN_SHEET_W` for the sheet.
    pub fn max_docked_hub_width(stage_w: f32) -> f32 {
        (stage_w - HUB_DOCK_MIN_SHEET_W - 1.0)
            .max(HUB_DOCK_MIN_W)
            .round()
    }

    /// Clamps a candidate docked Hub stream width inside `[HUB_DOCK_MIN_W, max_docked_hub_width(stage_w)]`.
    pub fn clamp_docked_hub_width(width: f32, stage_w: f32) -> f32 {
        let max_w = Self::max_docked_hub_width(stage_w);
        width.clamp(HUB_DOCK_MIN_W, max_w).round()
    }

    /// Effective drawn width of the docked Hub stream beside an open sheet, fitting any saved width
    /// to `stage_w` without clobbering the user's preferred width when the window narrows.
    pub fn docked_hub_width_for(&self, stage_w: f32) -> f32 {
        match self.persisted.hub_dock_width {
            Some(saved) if saved.is_finite() => Self::clamp_docked_hub_width(saved, stage_w),
            _ => Self::default_docked_hub_width(stage_w),
        }
    }

    /// Resizes the docked Hub stream to `width` clamped for `stage_w`. Returns `true` when the
    /// visible width changed.
    pub fn resize_hub_dock(&mut self, width: f32, stage_w: f32) -> bool {
        if !width.is_finite() {
            return false;
        }
        let before = self.docked_hub_width_for(stage_w);
        let next = Self::clamp_docked_hub_width(width, stage_w);
        if (next - before).abs() < 0.5 {
            return false;
        }
        self.persisted.hub_dock_width = Some(next);
        true
    }

    /// Resets the docked Hub stream width back to its responsive default.
    pub fn reset_hub_dock_width(&mut self) {
        self.master_feed.hub_dock_resizing = false;
        self.master_feed.hub_dock_drag_prev = None;
        if self.persisted.hub_dock_width.take().is_some() {
            self.save_persisted();
        }
    }

    /// Pops the topmost Slide-Over Sheet off the stack (returns `true` if a sheet was popped).
    pub fn pop_master_sheet(&mut self) -> bool {
        self.pop_master_sheet_inner(true)
    }

    /// Pops the topmost Slide-Over Sheet without auto-focusing the newly revealed sheet or Hub
    /// composer (used for keyboard `Esc` and unfocused triage dismissal).
    pub(crate) fn pop_master_sheet_unfocused(&mut self) -> bool {
        self.pop_master_sheet_inner(false)
    }

    fn pop_master_sheet_inner(&mut self, focus_composer: bool) -> bool {
        let prev_nav = self.current_nav_entry();
        let prev_kinds = self.current_master_sheet_kinds();
        if self.master_feed.sheet_stack.pop().is_some() {
            if self.master_feed.sheet_stack.is_empty() {
                self.master_feed.hub_dock_resizing = false;
                self.master_feed.hub_dock_drag_prev = None;
            }
            self.sync_top_master_sheet_native_thread_inner(focus_composer);
            self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
            self.master_feed.bump();
            true
        } else {
            false
        }
    }

    /// Pops stacked sheets down to `keep_len` layers (`0` returns straight to base Master).
    pub fn pop_master_sheet_to(&mut self, keep_len: usize) {
        if self.master_feed.sheet_stack.len() > keep_len {
            let prev_nav = self.current_nav_entry();
            let prev_kinds = self.current_master_sheet_kinds();
            self.master_feed.sheet_stack.truncate(keep_len);
            if self.master_feed.sheet_stack.is_empty() {
                self.master_feed.hub_dock_resizing = false;
                self.master_feed.hub_dock_drag_prev = None;
            }
            self.sync_top_master_sheet_native_thread();
            self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
            self.master_feed.bump();
        }
    }

    /// Dismisses all stacked Slide-Over Sheets and returns cleanly to Master Control Center,
    /// re-focusing the HQ composer when staying on HQ.
    pub fn close_all_master_sheets(&mut self) {
        self.close_all_master_sheets_inner(true);
    }

    fn close_all_master_sheets_inner(&mut self, focus_composer: bool) {
        if !self.master_feed.sheet_stack.is_empty() {
            let prev_nav = self.current_nav_entry();
            let prev_kinds = self.current_master_sheet_kinds();
            self.master_feed.sheet_stack.clear();
            self.master_feed.hub_dock_resizing = false;
            self.master_feed.hub_dock_drag_prev = None;
            if focus_composer {
                self.focus_active_master_composer();
            } else {
                self.blur_master_composers();
            }
            self.record_master_sheet_nav_transition(prev_nav, prev_kinds);
            self.master_feed.bump();
        }
    }

    /// Clears stacked Slide-Over Sheets silently when navigating away from HQ (e.g. opening a
    /// full thread or PR in another tab) without queueing HQ composer focus.
    pub(crate) fn clear_master_sheets_without_focus(&mut self) {
        if !self.master_feed.sheet_stack.is_empty() {
            self.master_feed.sheet_stack.clear();
            self.master_feed.hub_dock_resizing = false;
            self.master_feed.hub_dock_drag_prev = None;
            if !self.on_threads_page() {
                self.composer.focused = false;
            }
            self.master_feed.bump();
        }
    }

    /// Submits the topmost Slide-Over Sheet's dedicated direct reply composer to that thread at
    /// 0 Master tokens without altering Master's own composer or leaving the sheet.
    pub fn submit_master_sheet_reply(&mut self) -> bool {
        let Some((env_id, thread_id, raw_text, steer)) = self.master_feed.sheet_stack.last().and_then(
            |layer| match &layer.kind {
                MasterSheetKind::Thread {
                    env_id, thread_id, ..
                } => Some((
                    env_id.clone(),
                    thread_id.clone(),
                    crate::composer_md::to_markdown(&layer.reply_input)
                        .trim()
                        .to_owned(),
                    layer.steer,
                )),
                MasterSheetKind::PullRequest { .. }
                | MasterSheetKind::Recap
                | MasterSheetKind::CustomEvent { .. } => None,
            },
        ) else {
            return false;
        };
        if raw_text.is_empty() {
            return false;
        }
        let active_run_id = self
            .thread_in_env(&env_id, &thread_id)
            .and_then(|t| t.active_run_id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let ok = self.send_master_direct_reply_inner(
            &env_id,
            &thread_id,
            raw_text,
            Vec::new(),
            Vec::new(),
            active_run_id.as_deref(),
            steer,
            false,
        );
        if ok && let Some(top) = self.master_feed.sheet_stack.last_mut() {
            top.reply_input = crate::composer_md::new_edit("");
            top.reply_input.focused = true;
            self.master_feed.bump();
        }
        ok
    }

    /// Settles the thread shown in the topmost Slide-Over Sheet and smoothly advances Layer 1 to
    /// the next stream card (or pops back to Master if no cards remain).
    pub fn settle_and_advance_master_sheet(&mut self) {
        self.settle_and_advance_master_sheet_inner(true);
    }

    fn settle_and_advance_master_sheet_inner(&mut self, focus_composer: bool) {
        let Some((env, tid)) = self
            .master_top_sheet_thread()
            .map(|(e, t)| (e.to_owned(), t.to_owned()))
        else {
            return;
        };
        let targets = self.master_triage_targets();
        let cur_env = norm_env_id(&env);
        let next_target = targets
            .iter()
            .position(|(e, t, _)| e == &cur_env && t == &tid)
            .and_then(|idx| {
                targets
                    .get(idx + 1)
                    .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
            })
            .map(|(e, t, key)| (e.clone(), t.clone(), key.clone()));
        self.settle_with_folded_events(&env, &tid);
        if self.master_feed.sheet_stack.len() > 1 {
            let _ = self.pop_master_sheet_inner(focus_composer);
            if !focus_composer || self.master_feed.focused_row_key.is_some() {
                if let Some((top_env, top_tid)) = self.master_top_sheet_thread() {
                    self.master_feed.focused_row_key =
                        Some((norm_env_id(top_env), top_tid.to_owned()));
                } else if let Some(MasterSheetKind::CustomEvent { event_id }) =
                    self.master_feed.sheet_stack.last().map(|l| &l.kind)
                {
                    self.master_feed.focused_row_key =
                        Some((CUSTOM_EVENT_ROW_ENV.to_owned(), event_id.clone()));
                }
            }
        } else if let Some((ne, nt, row_key)) = next_target {
            if !focus_composer || self.master_feed.focused_row_key.is_some() {
                self.master_feed.focused_row_key = Some((ne.clone(), nt.clone()));
            }
            if ne == CUSTOM_EVENT_ROW_ENV {
                self.master_peek_custom_event(&nt);
                if !focus_composer {
                    self.blur_master_composers();
                }
            } else {
                self.master_peek_thread_inner(ne, nt, focus_composer);
            }
            if !focus_composer {
                self.pending_scroll_into_view.push(row_key);
            }
        } else {
            self.master_feed.focused_row_key = None;
            self.close_all_master_sheets_inner(focus_composer);
        }
    }

    /// Snoozes the thread shown in the topmost Slide-Over Sheet and smoothly advances Layer 1 to
    /// the next stream card (or pops back to Hub if no cards remain).
    pub fn snooze_and_advance_master_sheet(
        &mut self,
        env_id: &str,
        thread_id: &str,
        snoozed_until: String,
        label: &str,
    ) -> bool {
        self.snooze_and_advance_master_sheet_inner(env_id, thread_id, snoozed_until, label, true)
    }

    fn snooze_and_advance_master_sheet_inner(
        &mut self,
        env_id: &str,
        thread_id: &str,
        snoozed_until: String,
        label: &str,
        focus_composer: bool,
    ) -> bool {
        let env = norm_env_id(env_id);
        let top_matches = self
            .master_top_sheet_thread()
            .is_some_and(|(e, t)| norm_env_id(e) == env && t == thread_id);
        let targets = if top_matches {
            self.master_triage_targets()
        } else {
            Vec::new()
        };
        let next_target = if top_matches {
            targets
                .iter()
                .position(|(e, t, _)| e == &env && t == thread_id)
                .and_then(|idx| {
                    targets
                        .get(idx + 1)
                        .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
                })
                .map(|(e, t, key)| (e.clone(), t.clone(), key.clone()))
        } else {
            None
        };
        let ok = self.snooze_from_master(&env, thread_id, snoozed_until, label);
        if !ok || !top_matches {
            return ok;
        }
        if self.master_feed.sheet_stack.len() > 1 {
            let _ = self.pop_master_sheet_inner(focus_composer);
            if !focus_composer || self.master_feed.focused_row_key.is_some() {
                if let Some((top_env, top_tid)) = self.master_top_sheet_thread() {
                    self.master_feed.focused_row_key =
                        Some((norm_env_id(top_env), top_tid.to_owned()));
                } else if let Some(MasterSheetKind::CustomEvent { event_id }) =
                    self.master_feed.sheet_stack.last().map(|l| &l.kind)
                {
                    self.master_feed.focused_row_key =
                        Some((CUSTOM_EVENT_ROW_ENV.to_owned(), event_id.clone()));
                }
            }
        } else if let Some((ne, nt, row_key)) = next_target {
            if !focus_composer || self.master_feed.focused_row_key.is_some() {
                self.master_feed.focused_row_key = Some((ne.clone(), nt.clone()));
            }
            if ne == CUSTOM_EVENT_ROW_ENV {
                self.master_peek_custom_event(&nt);
                if !focus_composer {
                    self.blur_master_composers();
                }
            } else {
                self.master_peek_thread_inner(ne, nt, focus_composer);
            }
            if !focus_composer {
                self.pending_scroll_into_view.push(row_key);
            }
        } else {
            self.master_feed.focused_row_key = None;
            self.close_all_master_sheets_inner(focus_composer);
        }
        true
    }

    pub(crate) fn snooze_preset_and_advance_master_sheet(
        &mut self,
        env_id: &str,
        thread_id: &str,
        preset: &str,
        focus_composer: bool,
    ) -> bool {
        let (until, label) = Self::resolve_snooze_preset(preset);
        self.snooze_and_advance_master_sheet_inner(env_id, thread_id, until, label, focus_composer)
    }

    /// Restores focus cleanly to whatever surface sits behind the `+ New work` popup (Hub page,
    /// open Hub Slide-Over Sheet, floating Hub chatbox, or Chat composer) without changing tabs.
    pub fn restore_focus_after_master_new_work(&mut self, tx: &mut rune::Tx) {
        if self.is_master_page_active() {
            self.focus_active_master_composer_in_window(tx);
            return;
        }
        if self.is_master_chatbox_visible() {
            self.master.input.focused = true;
            self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
            self.apply_pending_layout_effects(tx);
            return;
        }
        if self.is_chat_composer_on_screen() {
            self.request_focus_composer();
            self.apply_pending_layout_effects(tx);
            return;
        }
        self.apply_pending_layout_effects(tx);
    }

    pub fn can_open_master_new_work(&self) -> bool {
        !self.needs_connection()
            && (self.can("orchestration:operate")
                || self
                    .other_servers
                    .list()
                    .iter()
                    .any(super::OtherServer::can_organize))
    }

    fn env_has_new_work_target(&self, env_id: &str) -> bool {
        self.default_project_in_env(env_id).is_some()
    }

    fn has_any_new_work_target(&self) -> bool {
        let focused = norm_env_id(&self.environment.environment_id);
        if self.can_operate_in_env(&focused) && self.env_has_new_work_target(&focused) {
            return true;
        }
        self.other_servers
            .list()
            .iter()
            .any(|srv| srv.can_organize() && self.env_has_new_work_target(&srv.id))
    }

    /// Enters the global draft-hero-style `+ New work` popup mode (0 Master tokens), floating over
    /// any active tab or Hub Slide-Over Sheet in the main window.
    pub fn enter_master_new_work_mode(&mut self) {
        if !self.can_open_master_new_work() {
            if self.connection.is_live() {
                self.set_notice_banner(
                    "This session is read-only. You need write access to start a thread.",
                );
            } else {
                self.open_modal(ActiveModal::Connect);
            }
            return;
        }
        if !self.has_any_new_work_target() {
            if self.can("orchestration:operate") {
                self.open_modal(ActiveModal::AddProject);
            }
            return;
        }
        self.clear_active_tooltip();
        self.master_feed.focused_row_key = None;
        self.master_feed.working_popover_open = false;
        self.master_feed.snooze_menu_target = None;
        self.master_feed.context_menu_target = None;
        self.master_feed.close_pr_picker();
        self.master.switch_menu_open = false;
        self.master.mention_open = false;
        self.model_picker_open = false;
        self.model_picker_search.focused = false;
        self.model_picker_permissions_open = false;
        self.side_chat_model_picker_thread = None;
        self.composer_stash_menu_open = false;
        self.project_scope_menu_open = false;
        self.pr_project_menu_open = false;
        self.pr_sort_menu_open = false;
        self.close_pr_merge_menu();
        self.right_panel_add_menu_open = false;
        self.sidebar_group_menu = None;
        self.sidebar_thread_menu = None;
        self.sidebar_snooze_menu_thread = None;
        self.draft_hero_project_menu_open = false;
        self.draft_hero_base_menu_open = false;
        self.draft_hero_env_menu_open = false;
        self.thread_card_menu = None;
        self.new_task.close_menus();
        self.dismiss_pr_hover_card();
        self.dismiss_pr_link_hover_card();
        self.end_rename_thread();
        self.end_rename_group();
        self.search_history_open = false;
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.master.input.focused = false;
        for layer in &mut self.master_feed.sheet_stack {
            layer.reply_input.focused = false;
        }
        for edit in self.side_chat_composers.values_mut() {
            edit.focused = false;
        }
        self.search.focused = false;
        self.pr_search_query.focused = false;
        self.pr_reply.focused = false;
        self.pr_comment.focused = false;
        self.issue_comment.focused = false;
        self.terminal_focused = false;
        self.master_feed.new_work.close_submenus();

        let on_hub_surface = self.is_master_page_active() || self.is_master_chatbox_visible();
        let tagged = if on_hub_surface {
            self.master.attached_projects.first().cloned()
        } else {
            None
        };
        let focused_env = norm_env_id(&self.environment.environment_id);
        let preferred_env = tagged
            .as_ref()
            .map(|(e, _, _)| norm_env_id(e))
            .unwrap_or_else(|| {
                if on_hub_surface {
                    self.home_master_env_id()
                } else {
                    focused_env.clone()
                }
            });
        let env_id = if self.can_operate_in_env(&preferred_env)
            && self.env_has_new_work_target(&preferred_env)
        {
            preferred_env
        } else if self.can_operate_in_env(&focused_env)
            && self.env_has_new_work_target(&focused_env)
        {
            focused_env
        } else if let Some(other_env) = self
            .other_servers
            .list()
            .iter()
            .find(|srv| srv.can_organize() && self.env_has_new_work_target(&srv.id))
            .map(|srv| norm_env_id(&srv.id))
        {
            other_env
        } else {
            preferred_env
        };
        let default_proj = tagged
            .filter(|(e, _, _)| norm_env_id(e) == env_id)
            .map(|(_, pid, _)| pid)
            .or_else(|| self.default_project_in_env(&env_id).map(|p| p.id));
        let no_project =
            default_proj.is_none() && self.scratch_workspace_root_in_env(&env_id).is_some();
        let proj_obj = default_proj.as_deref().and_then(|pid| {
            self.projects_in_env(&env_id)
                .into_iter()
                .find(|p| p.id == pid && p.archived_at.is_none())
        });
        let default_model = self.preferred_new_thread_model_in_env(&env_id, proj_obj.as_ref());

        let draft = match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(existing) => existing.clone(),
            _ => MasterLaunchDraft {
                env_id: Some(env_id),
                project_id: default_proj,
                no_project,
                use_worktree: !no_project && self.new_thread_worktree,
                base_ref: None,
                model_selection: Some(default_model),
                runtime_mode: Some(self.new_thread_runtime_mode.clone()),
                interaction_mode: Some("default".to_owned()),
                batch_models: Vec::new(),
            },
        };
        self.master_feed.composer_mode = MasterComposerMode::NewWork(draft);
        self.master_feed.new_work.input.focused = true;
        self.master_feed.new_work.reset_menu_state();
        self.resume_workspace_focus();
        self.pending_focus_key = Some(super::MASTER_NEW_WORK_INPUT_KEY.to_owned());
        self.ensure_master_new_work_vcs_refs();
        self.ensure_master_new_work_workspace_snapshot(false);
        if self
            .detect_master_new_work_trigger()
            .is_some_and(|t| t.kind == ComposerTriggerKind::Path)
        {
            self.ensure_master_new_work_file_index();
        }
        self.master_feed.bump();
    }

    /// The choice in the composer's recipient menu: Hub, or a new thread in a project of Hub's
    /// server. What is written goes along.
    pub fn address_hub_message(&mut self, project_id: Option<String>, tx: &mut rune::Tx) {
        self.master_feed.to_menu_open = false;
        let written = self.master.input.text.trim_start().to_owned();
        let words = match self.hub_recipient() {
            super::HubRecipient::Hub => written.as_str(),
            // Without the command that named the recipient.
            _ => written.split_once(char::is_whitespace).map_or("", |(_, rest)| rest.trim_start()),
        };
        let Some(project_id) = project_id else {
            if words != self.master.input.text {
                self.master.input = crate::composer_md::new_edit(words);
            }
            self.reset_master_composer_mode();
            self.focus_active_master_composer_in_window(tx);
            self.master_feed.bump();
            return;
        };
        let words = words.to_owned();
        self.enter_master_new_work_mode();
        let home = self.home_master_env_id();
        if let MasterComposerMode::NewWork(draft) = &mut self.master_feed.composer_mode {
            draft.env_id = Some(home);
        }
        self.set_master_new_work_project(Some(project_id));
        if !words.is_empty() {
            self.master_feed.new_work.input = crate::composer_md::new_edit(&words);
            self.master_feed.new_work.input.focused = true;
            self.master.input = crate::composer_md::new_edit("");
            for att in self.master_feed.new_work.attachments.drain(..) {
                self.master_feed.attachment_envs.remove(&att.local_id);
            }
        }
        self.focus_active_master_composer_in_window(tx);
        self.master_feed.bump();
    }

    pub fn is_master_new_work_active(&self) -> bool {
        matches!(self.master_feed.composer_mode, MasterComposerMode::NewWork(_))
    }

    pub fn is_master_new_work_popup_visible(&self) -> bool {
        self.is_master_new_work_active() && !self.needs_connection()
    }

    pub fn is_master_new_work_model_picker_open(&self) -> bool {
        self.side_chat_model_picker_thread.as_deref() == Some(super::MASTER_NEW_WORK_MODEL_TARGET)
    }

    pub fn scratch_workspace_root_in_env(&self, env_id: &str) -> Option<&str> {
        let env = norm_env_id(env_id);
        if norm_env_id(&self.environment.environment_id) == env {
            self.scratch_workspace_root.as_deref()
        } else {
            self.other_servers
                .get(&env)
                .and_then(|o| o.live.scratch_workspace_root.as_deref())
        }
    }

    pub fn is_project_scratch_in_env(&self, env_id: &str, project: &ProjectShell) -> bool {
        self.scratch_workspace_root_in_env(env_id).is_some_and(|root| {
            let root = root.trim_end_matches(['/', '\\']);
            !root.is_empty() && root == project.workspace_root.trim_end_matches(['/', '\\'])
        })
    }

    pub fn master_new_work_env_id(&self) -> String {
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => draft
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| self.home_master_env_id()),
            _ => self.home_master_env_id(),
        }
    }

    pub fn master_new_work_project(&self) -> Option<ProjectShell> {
        let env = self.master_new_work_env_id();
        let projects = self.projects_in_env(&env);
        let MasterComposerMode::NewWork(draft) = &self.master_feed.composer_mode else {
            return None;
        };
        if draft.no_project {
            return draft
                .project_id
                .as_deref()
                .and_then(|pid| projects.iter().find(|p| p.id == pid && p.archived_at.is_none()))
                .or_else(|| {
                    projects
                        .iter()
                        .find(|p| p.archived_at.is_none() && self.is_project_scratch_in_env(&env, p))
                })
                .cloned();
        }
        draft
            .project_id
            .as_deref()
            .and_then(|pid| projects.iter().find(|p| p.id == pid && p.archived_at.is_none()))
            .cloned()
            .or_else(|| self.default_project_in_env(&env))
    }

    pub fn master_new_work_is_no_project(&self) -> bool {
        let env = self.master_new_work_env_id();
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => {
                draft.no_project
                    || self
                        .master_new_work_project()
                        .is_some_and(|p| self.is_project_scratch_in_env(&env, &p))
            }
            _ => false,
        }
    }

    pub fn master_new_work_uses_worktree(&self) -> bool {
        if self.master_new_work_is_no_project() {
            return false;
        }
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => draft.use_worktree,
            _ => self.new_thread_worktree,
        }
    }

    pub fn preferred_new_thread_model_in_env(
        &self,
        env_id: &str,
        project: Option<&ProjectShell>,
    ) -> ModelSelection {
        let providers = self.providers_for_env(env_id);
        let offers = |sel: &ModelSelection| {
            if providers.is_empty() {
                return true;
            }
            let prov = sel.provider_label();
            providers.iter().any(|p| {
                p.is_usable()
                    && (p.instance_id == prov || p.driver == prov)
                    && p.models.iter().any(|m| m.slug == sel.model)
            })
        };
        let first_env_model = || {
            let mut usable: Vec<_> = providers.iter().filter(|p| p.is_usable()).collect();
            usable.sort_by_key(|p| p.health().cannot_run());
            usable
                .into_iter()
                .flat_map(|p| {
                    p.models
                        .iter()
                        .map(|m| ModelSelection::new(&p.instance_id, &m.slug))
                })
                .next()
        };
        let base = self
            .persisted
            .last_model_selection
            .clone()
            .filter(|m| !m.model.trim().is_empty() && offers(m))
            .or_else(|| {
                project
                    .and_then(|p| p.default_model_selection.as_deref().cloned())
                    .filter(|m| !m.model.trim().is_empty() && offers(m))
            })
            .or_else(first_env_model)
            .or_else(|| {
                self.persisted
                    .last_model_selection
                    .clone()
                    .filter(|m| !m.model.trim().is_empty())
            })
            .or_else(|| {
                self.active_thread()
                    .map(|t| (*t.model_selection).clone())
                    .filter(|m| !m.model.trim().is_empty())
            })
            .unwrap_or_else(|| ModelSelection::new("claude-code", "claude-sonnet-4-6"));
        self.resolve_sticky_model_selection(base, None)
    }

    pub fn master_new_work_model_selection(&self) -> ModelSelection {
        if let MasterComposerMode::NewWork(draft) = &self.master_feed.composer_mode
            && let Some(sel) = draft
                .model_selection
                .as_ref()
                .filter(|m| !m.model.trim().is_empty())
        {
            return sel.clone();
        }
        let env = self.master_new_work_env_id();
        let proj = self.master_new_work_project();
        self.preferred_new_thread_model_in_env(&env, proj.as_ref())
    }

    pub fn master_new_work_interaction_mode(&self) -> &str {
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => draft.interaction_mode.as_deref().unwrap_or("default"),
            _ => "default",
        }
    }

    pub fn master_new_work_runtime_mode(&self) -> &str {
        match &self.master_feed.composer_mode {
            MasterComposerMode::NewWork(draft) => draft
                .runtime_mode
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or(self.new_thread_runtime_mode.as_str()),
            _ => self.new_thread_runtime_mode.as_str(),
        }
    }

    pub fn master_new_work_synthetic_shell(&self) -> ThreadShell {
        ThreadShell {
            id: super::MASTER_NEW_WORK_MODEL_TARGET.to_owned(),
            title: "New thread".to_owned(),
            model_selection: Box::new(self.master_new_work_model_selection()),
            runtime_mode: self.master_new_work_runtime_mode().to_owned(),
            interaction_mode: self.master_new_work_interaction_mode().to_owned(),
            ..ThreadShell::default()
        }
    }

    pub fn record_vcs_refs_for_env(&mut self, env_id: &str, cwd: &str, refs: &[VcsRef]) {
        let env = norm_env_id(env_id);
        let cwd_clean = cwd.trim();
        if cwd_clean.is_empty() {
            return;
        }
        self.master_feed
            .new_work
            .vcs_refs
            .insert((env.clone(), cwd_clean.to_owned()), refs.to_vec());
        if let Some(def) = refs
            .iter()
            .find(|r| r.is_default && !r.name.trim().is_empty())
            .or_else(|| {
                ["main", "master", "origin/main", "origin/master"]
                    .into_iter()
                    .find_map(|pref| refs.iter().find(|r| r.name == pref))
            })
        {
            let name = def.name.trim().to_owned();
            if norm_env_id(&self.environment.environment_id) != env
                && let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(pid) = other
                    .projects
                    .iter()
                    .find(|p| p.workspace_root == cwd_clean)
                    .map(|p| p.id.clone())
            {
                other.live.project_default_branches.insert(pid, name);
            }
        }
        if self.is_master_new_work_active() {
            self.master_feed.bump();
        }
    }

    pub fn master_new_work_vcs_refs(&self) -> &[VcsRef] {
        let env = self.master_new_work_env_id();
        let Some(proj) = self.master_new_work_project() else {
            return &[];
        };
        if let Some(refs) = self
            .master_feed
            .new_work
            .vcs_refs
            .get(&(env.clone(), proj.workspace_root.clone()))
            && !refs.is_empty()
        {
            return refs.as_slice();
        }
        if norm_env_id(&self.environment.environment_id) == env {
            if self.active_workspace_cwd().as_deref() == Some(proj.workspace_root.as_str())
                && !self.vcs_refs.is_empty()
            {
                return self.vcs_refs.as_slice();
            }
        } else if let Some(other) = self.other_servers.get(&env)
            && other
                .live
                .shown_workspace
                .cwd
                .as_deref()
                == Some(proj.workspace_root.as_str())
            && !other.live.vcs_refs.is_empty()
        {
            return other.live.vcs_refs.as_slice();
        }
        &[]
    }

    pub fn ensure_master_new_work_vcs_refs(&mut self) {
        if self.master_new_work_is_no_project() {
            return;
        }
        let env = self.master_new_work_env_id();
        let Some(proj) = self.master_new_work_project() else {
            return;
        };
        let cwd = proj.workspace_root.trim().to_owned();
        if cwd.is_empty() || !self.master_new_work_vcs_refs().is_empty() {
            return;
        }
        let _ = self.send_to_env(&env, ClientCommand::ListVcsRefs { cwd });
    }

    pub fn master_new_work_resolved_base_ref(&self) -> String {
        if let MasterComposerMode::NewWork(draft) = &self.master_feed.composer_mode
            && let Some(explicit) = draft.base_ref.as_deref().map(str::trim)
            && !explicit.is_empty()
        {
            return explicit.to_owned();
        }
        let env = self.master_new_work_env_id();
        let Some(proj) = self.master_new_work_project() else {
            return "HEAD".to_owned();
        };
        let refs = self.master_new_work_vcs_refs();
        if !refs.is_empty() {
            if let Some(def) = refs.iter().find(|r| r.is_default && !r.name.trim().is_empty()) {
                return def.name.trim().to_owned();
            }
            for preferred in ["main", "master", "origin/main", "origin/master"] {
                if let Some(r) = refs.iter().find(|r| r.name == preferred) {
                    return r.name.clone();
                }
            }
        }
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused {
            return self.resolve_worktree_base_ref(&proj.id, None, None);
        }
        if let Some(other) = self.other_servers.get(&env) {
            if let Some(cached) = other
                .live
                .project_default_branches
                .get(&proj.id)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return cached.to_owned();
            }
            if let Some(base) = other
                .live
                .pull_requests
                .iter()
                .find(|p| p.project_id == proj.id && !p.base_branch.trim().is_empty())
                .map(|p| p.base_branch.trim().to_owned())
            {
                return base;
            }
        }
        if let Some(cur) = refs.iter().find(|r| r.current && !r.name.trim().is_empty()) {
            return cur.name.trim().to_owned();
        }
        "HEAD".to_owned()
    }

    pub fn master_new_work_base_ref_candidates(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_unique = |val: &str| {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        };
        let cur = self.master_new_work_resolved_base_ref();
        push_unique(&cur);
        let refs = self.master_new_work_vcs_refs();
        for r in refs {
            if r.is_default {
                push_unique(&r.name);
            }
        }
        for r in refs {
            push_unique(&r.name);
        }
        let env = self.master_new_work_env_id();
        if let Some(proj) = self.master_new_work_project() {
            let prs: &[PullRequestEntry] = if norm_env_id(&self.environment.environment_id) == env {
                self.pull_requests.as_slice()
            } else {
                self.other_servers
                    .get(&env)
                    .map(|o| o.live.pull_requests.as_slice())
                    .unwrap_or(&[])
            };
            for pr in prs {
                if pr.project_id == proj.id {
                    push_unique(&pr.base_branch);
                }
            }
        }
        push_unique("main");
        out
    }

    pub fn master_new_work_base_pr_matches(
        &self,
        query: &str,
    ) -> Vec<(u64, String, String, String, String, bool)> {
        let env = self.master_new_work_env_id();
        let Some(proj) = self.master_new_work_project() else {
            return Vec::new();
        };
        let q_raw = query.trim().to_ascii_lowercase();
        let q_num = q_raw
            .strip_prefix("pr")
            .map(str::trim)
            .unwrap_or(&q_raw)
            .trim_start_matches('#')
            .trim();
        let num_query_digits = !q_num.is_empty() && q_num.bytes().all(|b| b.is_ascii_digit());
        let refs = self.master_new_work_vcs_refs();
        let resolve_head = |head: &str| {
            let head = head.trim();
            if refs.iter().any(|r| r.name == head) {
                return head.to_owned();
            }
            let remote = format!("origin/{head}");
            if refs.iter().any(|r| r.name == remote) {
                return remote;
            }
            head.to_owned()
        };

        let mut seen = HashSet::new();
        let mut matches: Vec<(u8, u64, String, String, String, String, bool)> = Vec::new();
        let mut consider = |number: u64,
                            title: &str,
                            head_branch: &str,
                            state: &str,
                            is_draft: bool| {
            let head = head_branch.trim();
            if number == 0 || head.is_empty() || !seen.insert(number) {
                return;
            }
            let num_s = number.to_string();
            let rank = if q_raw.is_empty() {
                if state.eq_ignore_ascii_case("open") && !is_draft {
                    1
                } else if state.eq_ignore_ascii_case("open") {
                    2
                } else {
                    return;
                }
            } else if num_query_digits && num_s == q_num {
                0
            } else if num_query_digits && num_s.starts_with(q_num) {
                1
            } else if num_query_digits && num_s.contains(q_num) {
                2
            } else if head.to_ascii_lowercase().contains(&q_raw)
                || title.to_ascii_lowercase().contains(&q_raw)
                || format!("#{num_s}").contains(&q_raw)
            {
                3
            } else {
                return;
            };
            let base_ref = resolve_head(head);
            matches.push((
                rank,
                number,
                title.trim().to_owned(),
                head.to_owned(),
                base_ref,
                state.to_owned(),
                is_draft,
            ));
        };

        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let prs: &[PullRequestEntry] = if is_focused {
            self.pull_requests.as_slice()
        } else {
            self.other_servers
                .get(&env)
                .map(|o| o.live.pull_requests.as_slice())
                .unwrap_or(&[])
        };
        for pr in prs {
            if pr.project_id == proj.id {
                consider(pr.number, &pr.title, &pr.head_branch, &pr.state, pr.is_draft);
            }
        }
        let threads: &[ThreadShell] = if is_focused {
            self.threads.as_slice()
        } else {
            self.other_servers
                .get(&env)
                .map(|o| o.threads.as_slice())
                .unwrap_or(&[])
        };
        for thr in threads {
            if thr.project_id != proj.id {
                continue;
            }
            for pr in thr.active_pull_requests() {
                if let Some(head) = pr.head_branch.as_deref() {
                    consider(
                        pr.number,
                        pr.title.as_deref().unwrap_or(""),
                        head,
                        pr.state.as_deref().unwrap_or("open"),
                        pr.is_draft,
                    );
                }
            }
        }

        matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        if q_raw.is_empty() && matches.len() > 8 {
            matches.truncate(8);
        } else if matches.len() > 16 {
            matches.truncate(16);
        }
        matches
            .into_iter()
            .map(|(_, num, title, head, base_ref, state, is_draft)| {
                (num, title, head, base_ref, state, is_draft)
            })
            .collect()
    }

    pub fn request_focus_master_new_work_input(&mut self) {
        self.master_feed.new_work.input.focused = true;
        self.pending_focus_key = Some(super::MASTER_NEW_WORK_INPUT_KEY.to_owned());
    }

    pub fn close_master_new_work_submenus(&mut self) {
        self.master_feed.new_work.close_submenus();
        if self.is_master_new_work_model_picker_open() {
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            self.model_picker_permissions_open = false;
        }
    }

    /// Changing the destination leaves staged uploads on their original server until Send.
    pub fn set_master_new_work_env(&mut self, env_id: &str) {
        self.master_feed.new_work.env_menu_open = false;
        self.master_feed.new_work.base_menu_open = false;
        self.master_feed.new_work.project_menu_open = false;
        if self.is_master_new_work_model_picker_open() {
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            self.model_picker_permissions_open = false;
        }
        let target = norm_env_id(env_id);
        let current = self.master_new_work_env_id();
        if target == current {
            self.request_focus_master_new_work_input();
            self.master_feed.bump();
            return;
        }
        if !self.can_operate_in_env(&target) {
            self.set_error_banner(format!(
                "You don’t have permission to start new threads on {}.",
                self.env_label_for(&target)
            ));
            return;
        }
        let next_proj = self.default_project_in_env(&target);
        let no_project =
            next_proj.is_none() && self.scratch_workspace_root_in_env(&target).is_some();
        let current_model = self.master_new_work_model_selection();
        let next_providers = self.providers_for_env(&target);
        let keep_model = next_providers.is_empty()
            || next_providers.iter().any(|p| {
                p.is_usable()
                    && (p.instance_id == current_model.provider_label()
                        || p.driver == current_model.provider_label())
                    && p.models.iter().any(|m| m.slug == current_model.model)
            });
        let next_model = if keep_model {
            current_model
        } else {
            self.preferred_new_thread_model_in_env(&target, next_proj.as_ref())
        };
        if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
            d.env_id = Some(target.clone());
            d.project_id = next_proj.map(|p| p.id);
            d.no_project = no_project;
            d.use_worktree = !no_project && self.new_thread_worktree;
            d.base_ref = None;
            d.model_selection = Some(next_model);
        }
        self.master_feed.new_work.pending_scratch_req = None;
        self.master_feed.new_work.reset_menu_state();
        self.ensure_master_new_work_vcs_refs();
        self.ensure_master_new_work_workspace_snapshot(false);
        if self
            .detect_master_new_work_trigger()
            .is_some_and(|t| t.kind == ComposerTriggerKind::Path)
        {
            self.ensure_master_new_work_file_index();
        }
        self.request_focus_master_new_work_input();
        self.master_feed.bump();
    }

    /// Only a send action may copy staged files to a different server. A launch needs
    /// the new server's attachment IDs, so leave the draft intact while uploads finish.
    fn prepare_master_new_work_attachments(&mut self, target: &str) -> bool {
        let mut transfers = Vec::new();
        for (index, att) in self.master_feed.new_work.attachments.iter().enumerate() {
            let Some(owner) = self.master_feed.attachment_envs.get(&att.local_id) else {
                self.set_error_banner(super::ATTACHMENT_REATTACH_ON_ENV);
                return false;
            };
            if owner == target {
                continue;
            }
            let Some(bytes) = att.raw_bytes.clone().or_else(|| {
                self.draft_keeper.files.read_file(&att.local_id).map(Arc::from)
            }) else {
                self.set_error_banner(super::ATTACHMENT_REATTACH_ON_ENV);
                return false;
            };
            transfers.push((index, owner.clone(), bytes));
        }
        if transfers.is_empty() {
            return true;
        }
        if !self.can_operate_in_env(target)
            || (target == norm_env_id(&self.environment.environment_id)
                && (!self.connection.is_live() || self.connection.is_offline_or_reconnecting()))
            || self.master_new_work_project().is_none()
        {
            self.set_error_banner("Choose an available project and server before sending files.");
            return false;
        }
        for (index, owner, bytes) in transfers {
            let old_local_id = self.master_feed.new_work.attachments[index].local_id.clone();
            // Rotate `local_id` when retargeting so a late upload completion from the previous
            // server can never collide with or mark this new destination's upload as Ready.
            let new_local_id = Uuid::new_v4().to_string();
            let att = &self.master_feed.new_work.attachments[index];
            let upload = ClientCommand::UploadAttachment {
                local_id: new_local_id.clone(),
                kind: att.kind.clone(),
                name: att.name.clone(),
                mime_type: att.mime_type.clone(),
                bytes: Arc::clone(&bytes),
            };
            if !self.send_to_env(target, upload) {
                self.set_error_banner(format!(
                    "Couldn’t upload files to {}.",
                    self.env_label_for(target)
                ));
                return false;
            }
            if let ComposerAttachmentStatus::Ready(server_id) = &att.status {
                let _ = self.send_to_env(
                    &owner,
                    ClientCommand::DeletePendingAttachment(server_id.clone()),
                );
            }
            self.master_feed.attachment_envs.remove(&old_local_id);
            self.master_feed.attachment_envs.insert(new_local_id.clone(), target.to_owned());
            self.keep_attached_file(&new_local_id, Arc::clone(&bytes));
            if let Some(img) = self.attachment_previews.get(&old_local_id).cloned() {
                self.cache_attachment_preview(new_local_id.clone(), img);
            }
            if let Some(raw) = self.attachment_raw_bytes.get(&old_local_id).cloned() {
                self.cache_attachment_raw_bytes(new_local_id.clone(), raw);
            }
            let att = &mut self.master_feed.new_work.attachments[index];
            att.local_id = new_local_id;
            att.raw_bytes = Some(bytes);
            att.status = ComposerAttachmentStatus::Uploading;
        }
        self.set_notice_banner(format!(
            "Uploading files to {}. Send again when the upload finishes.",
            self.env_label_for(target)
        ));
        false
    }

    pub fn set_master_new_work_project(&mut self, project_id: Option<String>) {
        self.master_feed.new_work.project_menu_open = false;
        self.master_feed.new_work.base_menu_open = false;
        let env = self.master_new_work_env_id();
        let projects = self.projects_in_env(&env);
        match project_id {
            None => {
                if self.scratch_workspace_root_in_env(&env).is_none() {
                    self.set_notice_banner(
                        "This server doesn’t offer a scratch folder. Choose a project instead.",
                    );
                    return;
                }
                let existing_scratch = projects
                    .iter()
                    .find(|p| p.archived_at.is_none() && self.is_project_scratch_in_env(&env, p))
                    .map(|p| p.id.clone());
                if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                    d.no_project = true;
                    d.project_id = existing_scratch.clone();
                    d.use_worktree = false;
                    d.base_ref = None;
                }
                if existing_scratch.is_none() {
                    let request_id = Uuid::new_v4().to_string();
                    self.master_feed.new_work.pending_scratch_req =
                        Some((env.clone(), request_id.clone()));
                    let _ =
                        self.send_to_env(&env, ClientCommand::EnsureScratchProject { request_id });
                } else {
                    self.master_feed.new_work.pending_scratch_req = None;
                }
            }
            Some(pid) => {
                let Some(proj) = projects
                    .iter()
                    .find(|p| p.id == pid && p.archived_at.is_none())
                else {
                    return;
                };
                let proj_id = proj.id.clone();
                let is_scratch = self.is_project_scratch_in_env(&env, proj);
                if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                    d.project_id = Some(proj_id.clone());
                    d.no_project = is_scratch;
                    d.use_worktree = !is_scratch && self.new_thread_worktree;
                    d.base_ref = None;
                }
                if !is_scratch {
                    self.remember_last_project(&env, &proj_id);
                }
                self.master_feed.new_work.pending_scratch_req = None;
                self.ensure_master_new_work_vcs_refs();
            }
        }
        self.master_feed.new_work.reset_menu_state();
        self.ensure_master_new_work_workspace_snapshot(false);
        if self
            .detect_master_new_work_trigger()
            .is_some_and(|t| t.kind == ComposerTriggerKind::Path)
        {
            self.ensure_master_new_work_file_index();
        }
        self.request_focus_master_new_work_input();
        self.master_feed.bump();
    }

    pub fn handle_master_new_work_scratch_resolved(
        &mut self,
        env_id: &str,
        request_id: &str,
        result: Result<&str, &str>,
    ) -> bool {
        let env = norm_env_id(env_id);
        let matches = self
            .master_feed
            .new_work
            .pending_scratch_req
            .as_ref()
            .is_some_and(|(e, rid)| e == &env && rid == request_id);
        if !matches {
            return false;
        }
        self.master_feed.new_work.pending_scratch_req = None;
        match result {
            Ok(pid) => {
                let home_env = self.home_master_env_id();
                if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode
                    && d.no_project
                    && d.env_id
                        .as_deref()
                        .map(norm_env_id)
                        .unwrap_or(home_env)
                        == env
                {
                    d.project_id = Some(pid.to_owned());
                }
                self.master_feed.bump();
            }
            Err(why) => {
                self.set_error_banner(why.to_owned());
            }
        }
        true
    }

    pub fn set_master_new_work_worktree(&mut self, use_worktree: bool) {
        self.master_feed.new_work.base_menu_open = false;
        if self.master_new_work_is_no_project() {
            return;
        }
        self.set_new_thread_worktree(use_worktree);
        if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
            d.use_worktree = use_worktree;
        }
        if use_worktree {
            self.ensure_master_new_work_vcs_refs();
        }
        self.request_focus_master_new_work_input();
        self.master_feed.bump();
    }

    pub fn toggle_master_new_work_worktree(&mut self) {
        let next = !self.master_new_work_uses_worktree();
        self.set_master_new_work_worktree(next);
    }

    pub fn toggle_master_new_work_base_menu(&mut self, tx: &mut rune::Tx) {
        if !self.master_new_work_uses_worktree() {
            return;
        }
        self.master_feed.new_work.project_menu_open = false;
        self.master_feed.new_work.env_menu_open = false;
        if self.is_master_new_work_model_picker_open() {
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            self.model_picker_permissions_open = false;
        }
        let next = !self.master_feed.new_work.base_menu_open;
        self.master_feed.new_work.base_menu_open = next;
        self.master_feed.new_work.base_search = rune::TextEdit::new("");
        self.master_feed.new_work.base_cursor = 0;
        if next {
            self.ensure_master_new_work_vcs_refs();
            self.master_feed.new_work.base_search.focused = true;
            self.pending_focus_key = Some("master-launch-base-search".to_owned());
            self.apply_pending_layout_effects(tx);
        } else {
            self.master_feed.new_work.base_search.focused = false;
            self.request_focus_master_new_work_input();
            self.apply_pending_layout_effects(tx);
        }
        self.master_feed.bump();
    }

    pub fn set_master_new_work_base_ref(&mut self, base_ref: String) {
        self.master_feed.new_work.base_menu_open = false;
        self.master_feed.new_work.base_search = rune::TextEdit::new("");
        self.master_feed.new_work.base_cursor = 0;
        let cleaned = base_ref.trim().to_owned();
        if !cleaned.is_empty()
            && let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode
        {
            d.base_ref = Some(cleaned);
        }
        self.request_focus_master_new_work_input();
        self.master_feed.bump();
    }

    pub fn toggle_master_new_work_env_menu(&mut self) {
        self.master_feed.new_work.project_menu_open = false;
        self.master_feed.new_work.base_menu_open = false;
        if self.is_master_new_work_model_picker_open() {
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            self.model_picker_permissions_open = false;
        }
        self.master_feed.new_work.env_menu_open = !self.master_feed.new_work.env_menu_open;
        self.master_feed.bump();
    }

    pub fn toggle_master_new_work_runtime_mode(&mut self) {
        let next = if self.master_new_work_runtime_mode() == "full-access" {
            "approval-required"
        } else {
            "full-access"
        };
        self.set_new_thread_supervised(next == "approval-required");
        if let MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
            d.runtime_mode = Some(next.to_owned());
        }
        self.request_focus_master_new_work_input();
        self.master_feed.bump();
    }

    pub fn master_new_work_cwd(&self) -> Option<String> {
        if let Some(proj) = self.master_new_work_project() {
            let root = proj.workspace_root.trim();
            if !root.is_empty() {
                return Some(root.to_owned());
            }
        }
        if self.master_new_work_is_no_project() {
            let env = self.master_new_work_env_id();
            if let Some(root) = self.scratch_workspace_root_in_env(&env) {
                let root = root.trim();
                if !root.is_empty() {
                    return Some(root.to_owned());
                }
            }
        }
        None
    }

    pub fn master_new_work_provider(&self) -> Option<&ServerProvider> {
        let env = self.master_new_work_env_id();
        let sel = self.master_new_work_model_selection();
        let providers = self.providers_for_env(&env);
        let label = sel.provider_label();
        providers
            .iter()
            .find(|p| p.instance_id == label)
            .or_else(|| providers.iter().find(|p| p.driver == label))
            .or_else(|| providers.iter().find(|p| p.is_usable()))
    }

    pub fn master_new_work_file_entries(&self) -> Option<&[ProjectEntry]> {
        let env = self.master_new_work_env_id();
        let cwd = self.master_new_work_cwd()?;
        if let Some(cached) = self.master_feed.new_work.file_entries.get(&(env.clone(), cwd.clone()))
        {
            return Some(cached.as_slice());
        }
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        if is_focused
            && (self.bridge.is_none() || self.file_entries_cwd.as_deref() == Some(cwd.as_str()))
        {
            return Some(self.file_entries.as_slice());
        }
        None
    }

    pub fn has_master_new_work_file_index(&self) -> bool {
        self.master_new_work_file_entries().is_some()
    }

    pub fn is_master_new_work_file_index_loading(&self) -> bool {
        let env = self.master_new_work_env_id();
        let Some(cwd) = self.master_new_work_cwd() else {
            return false;
        };
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        self.master_feed
            .new_work
            .file_index_requested
            .contains(&(env, cwd.clone()))
            || (is_focused && self.file_index_requested.as_deref() == Some(cwd.as_str()))
    }

    pub fn ensure_master_new_work_file_index(&mut self) {
        if self.has_master_new_work_file_index() || self.is_master_new_work_file_index_loading() {
            return;
        }
        let env = self.master_new_work_env_id();
        let Some(cwd) = self.master_new_work_cwd() else {
            return;
        };
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let live = if is_focused {
            self.connection.is_live() && self.bridge.is_some()
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(|o| o.reach == Reach::Live && o.bridge.is_some())
        };
        if !live {
            return;
        }
        if self.send_to_env(
            &env,
            ClientCommand::ListProjectEntries {
                cwd: cwd.clone(),
                directory_path: None,
            },
        ) {
            self.master_feed
                .new_work
                .file_index_requested
                .insert((env, cwd));
            self.master_feed.bump();
        }
    }

    pub fn record_new_work_file_entries_for_env(
        &mut self,
        env_id: &str,
        cwd: &str,
        entries: Vec<ProjectEntry>,
    ) {
        let env = norm_env_id(env_id);
        let cwd_clean = cwd.trim();
        if cwd_clean.is_empty() {
            return;
        }
        let key = (env.clone(), cwd_clean.to_owned());
        let was_requested = self.master_feed.new_work.file_index_requested.remove(&key);
        let is_active_target = self.is_master_new_work_active()
            && self.master_new_work_env_id() == env
            && self.master_new_work_cwd().as_deref() == Some(cwd_clean);
        if !was_requested && !is_active_target {
            return;
        }
        const MAX_NEW_WORK_FILE_INDEX_CACHES: usize = 8;
        if self.master_feed.new_work.file_entries.len() >= MAX_NEW_WORK_FILE_INDEX_CACHES
            && !self.master_feed.new_work.file_entries.contains_key(&key)
        {
            self.master_feed.new_work.file_entries.clear();
        }
        self.master_feed.new_work.file_entries.insert(key, entries);
        self.master_feed.bump();
    }

    pub fn handle_new_work_file_index_failed_for_env(&mut self, env_id: &str, cwd: &str) {
        let key = (norm_env_id(env_id), cwd.trim().to_owned());
        if self.master_feed.new_work.file_index_requested.remove(&key)
            && self.is_master_new_work_active()
        {
            self.master_feed.bump();
        }
    }

    /// Detects an active composer trigger token (`/`, `$`, `:`, `#`, `@`) at the current caret
    /// position in the New Work popup composer.
    pub fn detect_master_new_work_trigger(&self) -> Option<ComposerTrigger> {
        super::composer_state::detect_trigger_in_edit(
            &self.master_feed.new_work.input,
            self.master_feed.new_work.menu_dismissed_text.as_deref(),
        )
    }

    pub fn dismiss_master_new_work_menu(&mut self) {
        self.master_feed.new_work.menu_dismissed_text =
            Some(self.master_feed.new_work.input.text.clone());
        self.master_feed.bump();
    }

    pub fn after_master_new_work_text_edit(&mut self, tx: &mut rune::Tx) {
        if self.master_feed.new_work.menu_dismissed_text.as_deref()
            != Some(self.master_feed.new_work.input.text.as_str())
        {
            self.master_feed.new_work.menu_dismissed_text = None;
        }
        self.master_feed.new_work.menu_index = 0;
        self.ensure_master_new_work_workspace_snapshot(false);
        if let Some(trigger) = self.detect_master_new_work_trigger() {
            tx.scroll_to_y(super::MASTER_NEW_WORK_COMMAND_LIST_KEY, 0.0);
            match trigger.kind {
                ComposerTriggerKind::Path => {
                    self.ensure_master_new_work_file_index();
                }
                ComposerTriggerKind::PullRequest => {
                    let env = self.master_new_work_env_id();
                    let is_focused = norm_env_id(&self.environment.environment_id) == env;
                    let prs_loaded = if is_focused {
                        self.prs_loaded_once
                    } else {
                        self.other_servers
                            .get(&env)
                            .is_some_and(|o| o.live.prs_loaded_once)
                    };
                    if !prs_loaded {
                        self.refresh_open_pull_requests_for_env(Some(&env));
                    }
                }
                ComposerTriggerKind::SlashCommand | ComposerTriggerKind::Skill => {}
            }
        }
        self.master_feed.bump();
    }

    pub fn master_new_work_menu_items(&self) -> Option<(ComposerTrigger, Vec<ComposerMenuItem>)> {
        let trigger = self.detect_master_new_work_trigger()?;
        let q = trigger.query.trim().to_ascii_lowercase();
        let env = self.master_new_work_env_id();
        let active_provider = self.master_new_work_provider();
        let active_cwd = self.master_new_work_cwd().unwrap_or_default();

        let mut items: Vec<ComposerMenuItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        match trigger.kind {
            ComposerTriggerKind::SlashCommand => {
                let core_builtins: &[(&str, &str)] =
                    &[("model", "Switch response model for this thread")];
                for &(name, desc) in core_builtins {
                    if q.is_empty()
                        || name.contains(&q)
                        || desc.to_ascii_lowercase().contains(&q)
                    {
                        items.push(ComposerMenuItem {
                            id: format!("builtin/{name}"),
                            label: format!("/{name}"),
                            description: desc.to_owned(),
                            badge: None,
                            action: ComposerMenuAction::Builtin(name.to_owned()),
                        });
                    }
                }

                if let Some(prov) = active_provider {
                    let prov_label = prov.label().to_owned();
                    for cmd in prov.slash_commands_for_cwd(&active_cwd) {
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
                        prov.skills_for_cwd(&active_cwd),
                        &q,
                        true,
                        &mut seen,
                        &mut items,
                    );
                }

                let app_shortcuts: &[(&str, &str)] = &[
                    ("plan", "Switch new thread to Plan mode"),
                    ("build", "Switch new thread to Build mode"),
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
                        prov.skills_for_cwd(&active_cwd),
                        &q,
                        false,
                        &mut seen,
                        &mut items,
                    );
                } else {
                    for prov in self.providers_for_env(&env) {
                        super::composer_state::push_matching_skill_items(
                            prov.skills_for_cwd(&active_cwd),
                            &q,
                            false,
                            &mut seen,
                            &mut items,
                        );
                    }
                }
            }
            ComposerTriggerKind::PullRequest => {
                let is_focused = norm_env_id(&self.environment.environment_id) == env;
                let selected_pid = self.master_new_work_project().map(|p| p.id);
                let prs: &[PullRequestEntry] = if is_focused {
                    self.pull_requests.as_slice()
                } else {
                    self.other_servers
                        .get(&env)
                        .map(|o| o.live.pull_requests.as_slice())
                        .unwrap_or(&[])
                };
                let threads: &[ThreadShell] = if is_focused {
                    self.threads.as_slice()
                } else {
                    self.other_servers
                        .get(&env)
                        .map(|o| o.threads.as_slice())
                        .unwrap_or(&[])
                };

                let push_entry = |entry: &PullRequestEntry,
                                  seen: &mut HashSet<String>,
                                  items: &mut Vec<ComposerMenuItem>| {
                    let key = format!("{}#{}", entry.repository, entry.number);
                    if !seen.insert(key) {
                        return;
                    }
                    let num_str = entry.number.to_string();
                    if q.is_empty()
                        || num_str.contains(&q)
                        || entry.title.to_ascii_lowercase().contains(&q)
                    {
                        let resolved = crate::ui::prs_issues_view::make_resolved_pr_link(entry);
                        let id = if entry.repository.is_empty() {
                            format!("pr/{}", entry.number)
                        } else {
                            format!("pr/{}/{}", entry.repository, entry.number)
                        };
                        items.push(ComposerMenuItem {
                            id,
                            label: format!("#{}", entry.number),
                            description: entry.title.clone(),
                            badge: Some(entry.state.clone()),
                            action: ComposerMenuAction::InsertPr(Box::new(resolved)),
                        });
                    }
                };

                if let Some(pid) = selected_pid.as_deref() {
                    for entry in prs.iter().filter(|e| e.project_id == pid) {
                        push_entry(entry, &mut seen, &mut items);
                    }
                    for thr in threads.iter().filter(|t| t.project_id == pid) {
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
                                let id = if pr.repository.is_empty() {
                                    format!("pr/{}", pr.number)
                                } else {
                                    format!("pr/{}/{}", pr.repository, pr.number)
                                };
                                items.push(ComposerMenuItem {
                                    id,
                                    label: format!("#{}", pr.number),
                                    description: title,
                                    badge: pr.state.clone(),
                                    action: ComposerMenuAction::InsertPr(Box::new(pr)),
                                });
                            }
                        }
                    }
                }
                for entry in prs {
                    push_entry(entry, &mut seen, &mut items);
                }
            }
            ComposerTriggerKind::Path => {
                let entries: &[ProjectEntry] = self.master_new_work_file_entries().unwrap_or(&[]);
                for entry in super::composer_state::matching_paths(entries, &q) {
                    items.push(ComposerMenuItem {
                        id: format!("path/{}", entry.path),
                        label: format!("@{}", entry.path),
                        description: if entry.kind == "directory" {
                            "Folder".to_owned()
                        } else {
                            "File".to_owned()
                        },
                        badge: None,
                        action: ComposerMenuAction::InsertText(format!("@{} ", entry.path)),
                    });
                }
            }
        }

        if !q.is_empty() && trigger.kind != ComposerTriggerKind::Path {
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

    fn master_new_work_provider_offers_command(&self, name: &str) -> bool {
        let Some(provider) = self.master_new_work_provider() else {
            return false;
        };
        let cwd = self.master_new_work_cwd().unwrap_or_default();
        provider
            .slash_commands_for_cwd(&cwd)
            .iter()
            .any(|c| c.name.trim().trim_start_matches('/').eq_ignore_ascii_case(name))
    }

    fn is_master_new_work_app_command(&self, name: &str) -> bool {
        if name == "model" {
            return true;
        }
        match &self.master_feed.new_work.picked_command {
            Some((picked, from_app)) if picked == name => *from_app,
            _ => !self.master_new_work_provider_offers_command(name),
        }
    }

    fn execute_master_new_work_builtin(&mut self, name: &str, tx: &mut rune::Tx) -> bool {
        match name {
            "model" => {
                self.toggle_master_new_work_model_picker();
                self.apply_pending_layout_effects(tx);
                self.master_feed.bump();
                return true;
            }
            "plan" => {
                self.set_thread_interaction_mode(super::MASTER_NEW_WORK_MODEL_TARGET, "plan");
            }
            "build" => {
                self.set_thread_interaction_mode(super::MASTER_NEW_WORK_MODEL_TARGET, "default");
            }
            _ => return false,
        }
        self.master_feed.new_work.reset_menu_state();
        self.request_focus_master_new_work_input();
        self.apply_pending_layout_effects(tx);
        self.master_feed.bump();
        true
    }

    fn replace_master_new_work_trigger(&mut self, trigger: &ComposerTrigger, replacement: &str) {
        self.master_feed
            .new_work
            .input
            .set_selection(trigger.range_start, trigger.range_end);
        self.master_feed.new_work.input.insert(replacement);
        self.master_feed.new_work.input.focused = true;
        self.master_feed.new_work.menu_index = 0;
        self.master_feed.new_work.menu_dismissed_text = None;
    }

    pub fn master_new_work_menu_accept(&mut self, idx: usize, tx: &mut rune::Tx) -> bool {
        let Some((trigger, items)) = self.master_new_work_menu_items() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let item = &items[idx.min(items.len() - 1)];
        match &item.action {
            ComposerMenuAction::Builtin(name) => {
                let name = name.clone();
                self.replace_master_new_work_trigger(&trigger, "");
                self.execute_master_new_work_builtin(&name, tx)
            }
            ComposerMenuAction::InsertText(replacement) => {
                if trigger.kind == ComposerTriggerKind::SlashCommand {
                    let name = replacement.trim().trim_start_matches('/').to_ascii_lowercase();
                    self.master_feed.new_work.picked_command =
                        Some((name, item.id.starts_with("builtin/")));
                }
                self.replace_master_new_work_trigger(&trigger, replacement);
                tx.focus(super::MASTER_NEW_WORK_INPUT_KEY, false);
                self.master_feed.bump();
                true
            }
            ComposerMenuAction::InsertPr(pr) => {
                let replacement = if !pr.url.is_empty() {
                    format!("{} ", pr.url)
                } else {
                    format!("#{} ", pr.number)
                };
                self.replace_master_new_work_trigger(&trigger, &replacement);
                tx.focus(super::MASTER_NEW_WORK_INPUT_KEY, false);
                self.master_feed.bump();
                true
            }
        }
    }

    pub fn toggle_master_new_work_model_picker(&mut self) {
        self.master_feed.new_work.close_submenus();
        self.toggle_side_chat_model_picker(super::MASTER_NEW_WORK_MODEL_TARGET);
    }

    pub fn toggle_master_new_work_interaction_mode(&mut self) {
        self.toggle_thread_interaction_mode(super::MASTER_NEW_WORK_MODEL_TARGET);
    }

    fn new_work_attachment_is_for(&self, local_id: &str, target_env: &str) -> bool {
        self.master_feed
            .attachment_envs
            .get(local_id)
            .is_none_or(|owner| owner == target_env)
    }

    pub fn has_uploading_master_new_work_attachments(&self) -> bool {
        let env = self.master_new_work_env_id();
        self.master_feed.new_work.attachments.iter().any(|a| {
            self.new_work_attachment_is_for(&a.local_id, &env)
                && matches!(
                    a.status,
                    ComposerAttachmentStatus::Uploading | ComposerAttachmentStatus::Waiting
                )
        })
    }

    pub fn has_failed_master_new_work_attachments(&self) -> bool {
        let env = self.master_new_work_env_id();
        self.master_feed.new_work.attachments.iter().any(|a| {
            self.new_work_attachment_is_for(&a.local_id, &env)
                && matches!(a.status, ComposerAttachmentStatus::Failed(_))
        })
    }

    pub fn has_ready_master_new_work_attachments(&self) -> bool {
        let env = self.master_new_work_env_id();
        self.master_feed.new_work.attachments.iter().any(|a| {
            matches!(a.status, ComposerAttachmentStatus::Ready(_))
                || !self.new_work_attachment_is_for(&a.local_id, &env)
        })
    }

    pub fn can_send_master_new_work(&self) -> bool {
        let env = self.master_new_work_env_id();
        if !self.can_operate_in_env(&env) {
            return false;
        }
        if self.has_uploading_master_new_work_attachments()
            || self.has_failed_master_new_work_attachments()
        {
            return false;
        }
        !self.master_feed.new_work.input.text.trim().is_empty()
            || self.has_ready_master_new_work_attachments()
    }

    pub fn submit_master_new_work_popup(&mut self, open_after: bool, tx: &mut rune::Tx) -> bool {
        let MasterComposerMode::NewWork(draft) = self.master_feed.composer_mode.clone() else {
            return false;
        };
        if self.has_uploading_master_new_work_attachments() {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return false;
        }
        if self.has_failed_master_new_work_attachments() {
            self.set_error_banner("Retry or remove failed attachments before sending.");
            return false;
        }
        if self.dictating_master_new_work() {
            self.stop_dictation();
        }
        let target_env = draft
            .env_id
            .as_deref()
            .map(norm_env_id)
            .unwrap_or_else(|| self.home_master_env_id());
        let prompt = crate::composer_md::to_markdown(&self.master_feed.new_work.input)
            .trim()
            .to_owned();
        if let Some(cmd) = prompt.strip_prefix('/').map(str::to_ascii_lowercase)
            && !cmd.contains(char::is_whitespace)
            && self.is_master_new_work_app_command(&cmd)
        {
            let typed = std::mem::replace(
                &mut self.master_feed.new_work.input,
                crate::composer_md::new_edit(""),
            );
            if self.execute_master_new_work_builtin(&cmd, tx) {
                return false;
            }
            self.master_feed.new_work.input = typed;
        }
        if !self.prepare_master_new_work_attachments(&target_env) {
            return false;
        }
        let ready_attachments: Vec<ChatAttachmentSummary> = self
            .master_feed
            .new_work
            .attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        if prompt.is_empty() && ready_attachments.is_empty() {
            return false;
        }
        let ok = self.launch_work_from_master(
            draft,
            prompt,
            ready_attachments,
            Vec::new(),
            open_after,
            tx,
        );
        if ok {
            for att in self.master_feed.new_work.attachments.drain(..) {
                self.master_feed.attachment_envs.remove(&att.local_id);
            }
            self.master_feed.new_work.input = crate::composer_md::new_edit("");
            self.master_feed.new_work.input.focused = false;
            self.master_feed.new_work.close_submenus();
            self.master_feed.new_work.reset_menu_state();
            self.master_feed.new_work.file_entries.clear();
            self.master_feed.new_work.file_index_requested.clear();
            self.master_feed.new_work.pending_scratch_req = None;
            if self.is_master_new_work_model_picker_open() {
                self.side_chat_model_picker_thread = None;
                self.model_picker_search.focused = false;
                self.model_picker_permissions_open = false;
            }
            if !open_after {
                self.restore_focus_after_master_new_work(tx);
            }
        }
        ok
    }

    /// Ordered `(env_id, thread_id, element_key)` list of visible stream cards matching exact
    /// top-to-bottom visual order in `master_virtual_stream`.
    pub fn master_triage_targets(&self) -> Vec<(String, String, String)> {
        crate::ui::master_home::visible_master_triage_targets(self)
    }

    /// Steps the topmost Slide-Over Sheet to the previous (`-1`) or next (`+1`) visible stream card
    /// in exact top-to-bottom visual order, clamping cleanly at the edges without wrapping.
    pub fn step_master_peek(&mut self, delta: isize) -> Option<String> {
        self.step_master_peek_inner(delta, true)
    }

    fn step_master_peek_inner(&mut self, delta: isize, focus_composer: bool) -> Option<String> {
        let targets = self.master_triage_targets();
        if targets.is_empty() {
            return None;
        }
        let shown = match self.master_feed.sheet_stack.last().map(|layer| &layer.kind) {
            Some(MasterSheetKind::Thread { env_id, thread_id, .. }) => {
                Some((norm_env_id(env_id), thread_id.clone()))
            }
            Some(MasterSheetKind::CustomEvent { event_id }) => {
                Some((CUSTOM_EVENT_ROW_ENV.to_owned(), event_id.clone()))
            }
            Some(MasterSheetKind::PullRequest {
                env_id,
                thread_id,
                source_event_id,
                ..
            }) => {
                if let Some(ev_id) = source_event_id {
                    Some((CUSTOM_EVENT_ROW_ENV.to_owned(), ev_id.clone()))
                } else {
                    thread_id
                        .as_ref()
                        .map(|tid| (norm_env_id(env_id), tid.clone()))
                }
            }
            _ => None,
        };
        let current = shown
            .and_then(|(env, id)| targets.iter().position(|(e, t, _)| *e == env && *t == id));
        let next_idx = match current {
            Some(idx) => {
                let candidate = idx.checked_add_signed(delta)?;
                if candidate >= targets.len() {
                    return None;
                }
                candidate
            }
            None => {
                if self.master_feed.group_by_repo && self.master.away_from_newest && delta >= 0 {
                    0
                } else {
                    targets.len() - 1
                }
            }
        };
        let (env, tid, row_key) = targets[next_idx].clone();
        if !focus_composer || self.master_feed.focused_row_key.is_some() {
            self.master_feed.focused_row_key = Some((env.clone(), tid.clone()));
        }
        if env == CUSTOM_EVENT_ROW_ENV {
            self.master_peek_custom_event(&tid);
        } else {
            self.master_peek_thread_inner(env, tid, focus_composer);
        }
        if !focus_composer {
            self.blur_master_composers();
        }
        self.queue_scroll_into_view(row_key.clone());
        Some(row_key)
    }

    /// Handles keyboard triage on HQ both when a Slide-Over Sheet is open (`j`/`k`/`[`/`]` step
    /// sheets, `r` focuses reply, `u` toggles unread/read, `e` Settle & Next, `s` Snooze, `Enter`
    /// opens full-screen) AND directly on the base HQ stream (`j`/`k`/`Down`/`Up` move focus
    /// across projected rows, `Enter` peeks, `r` replies, `a` asks HQ, `u` toggles unread/read,
    /// `e` settles, `s` snoozes, `x` hides from HQ, `z` undoes Clear read).
    pub fn handle_master_triage_key(&mut self, ev: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
        if !self.is_master_page_active()
            || self.is_any_text_input_focused()
            || self.is_terminal_focused()
            || self.is_master_new_work_active()
            || self.master_feed.working_popover_open
            || self.master_feed.to_menu_open
            || self.nav_server_menu_open
            || self.usage_bar.popover_open
            || self.host_pressure_popover_open
            || self.master_feed.snooze_menu_target.is_some()
            || self.master_feed.context_menu_target.is_some()
            || self.master_feed.pr_picker.is_some()
            || self.master.switch_menu_open
            || self.is_master_model_picker_open()
            || ev.mods.cmd
            || ev.mods.ctrl
            || ev.mods.alt
        {
            return false;
        }
        if !self.master_feed.sheet_stack.is_empty() {
            let top_pair = self
                .master_top_sheet_thread()
                .map(|(e, t)| (e.to_owned(), t.to_owned()));
            return match ev.key {
                rune::Key::Text(ref ch) if !ev.mods.shift && (ch == "j" || ch == "]") => {
                    if self.step_master_peek_inner(1, false).is_some() {
                        self.blur_master_composers_in_window(tx);
                    }
                    true
                }
                rune::Key::Text(ref ch) if !ev.mods.shift && (ch == "k" || ch == "[") => {
                    if self.step_master_peek_inner(-1, false).is_some() {
                        self.blur_master_composers_in_window(tx);
                    }
                    true
                }
                rune::Key::Text(ref ch) if !ev.mods.shift && ch == "r" => {
                    if self.is_master_focused_thread_chat_sheet_open() {
                        self.focus_active_master_composer_in_window(tx);
                        return true;
                    }
                    if top_pair.is_some() && !self.is_master_focused_thread_sheet_open() {
                        self.composer.focused = false;
                        self.pending_focus_composer = false;
                        self.pending_focus_composer_passes = 0;
                        if let Some(top) = self.master_feed.sheet_stack.last_mut() {
                            top.reply_input.focused = true;
                        }
                        self.pending_focus_key = Some("master-sheet-reply-input".to_owned());
                        self.apply_pending_layout_effects(tx);
                        return true;
                    }
                    false
                }
                rune::Key::Text(ref ch) if !ev.mods.shift && ch == "u" => {
                    if let Some((env, tid)) = top_pair {
                        if !tx.key_repeat() {
                            return self.toggle_hub_thread_unread(&env, &tid);
                        }
                        return true;
                    }
                    if let Some(MasterSheetKind::CustomEvent { event_id }) =
                        self.master_feed.sheet_stack.last().map(|layer| layer.kind.clone())
                    {
                        if !tx.key_repeat() {
                            return self.toggle_custom_hub_event_unread(&event_id);
                        }
                        return true;
                    }
                    false
                }
                rune::Key::Text(ref ch) if !ev.mods.shift && ch == "e" => {
                    if top_pair.is_some() {
                        self.settle_and_advance_master_sheet_inner(false);
                        self.blur_master_composers_in_window(tx);
                        return true;
                    }
                    if let Some(MasterSheetKind::CustomEvent { event_id }) =
                        self.master_feed.sheet_stack.last().map(|layer| layer.kind.clone())
                    {
                        let targets = self.master_triage_targets();
                        let next_focus = targets
                            .iter()
                            .position(|(e, t, _)| e == CUSTOM_EVENT_ROW_ENV && t == &event_id)
                            .and_then(|idx| {
                                targets
                                    .get(idx + 1)
                                    .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
                            })
                            .map(|(e, t, _)| (e.clone(), t.clone()));
                        self.resolve_custom_hub_event(&event_id);
                        self.master_feed.focused_row_key = next_focus;
                        if self
                            .master_feed
                            .sheet_stack
                            .last()
                            .is_some_and(|l| l.matches_custom_event(&event_id))
                        {
                            let _ = self.pop_master_sheet_unfocused();
                        }
                        self.blur_master_composers_in_window(tx);
                        return true;
                    }
                    false
                }
                rune::Key::Text(ref ch) if !ev.mods.shift && ch == "s" => {
                    if let Some((env, tid)) = top_pair
                        && self
                            .thread_in_env(&env, &tid)
                            .is_some_and(|t| self.can_snooze_thread_in_env(&env, t))
                    {
                        crate::ui::native_menus::open_master_snooze_menu(
                            self,
                            env,
                            tid,
                            "master-sheet-snooze".to_owned(),
                            true,
                            false,
                            tx,
                        );
                        return true;
                    }
                    false
                }
                rune::Key::Enter if !ev.mods.shift => {
                    if let Some((env, tid)) = top_pair {
                        if !tx.key_repeat() {
                            self.open_thread_from_master(&env, &tid, tx);
                        }
                        return true;
                    }
                    false
                }
                _ => false,
            };
        }

        // Base-stream keyboard triage (no sheet open, no text input focused).
        let targets = self.master_triage_targets();
        let step_focus = |this: &mut Self, delta: isize, tx: &mut rune::Tx| -> bool {
            if targets.is_empty() {
                return false;
            }
            let cur_idx = this.master_feed.focused_row_key.as_ref().and_then(|(ce, ct)| {
                targets.iter().position(|(e, t, _)| e == ce && t == ct)
            });
            let next_idx = match cur_idx {
                Some(idx) => {
                    let next = idx as isize + delta;
                    next.clamp(0, targets.len().saturating_sub(1) as isize) as usize
                }
                None => {
                    // Hub's chronological Feed is bottom-anchored (newest items right above the
                    // composer), so initial j/k/Down/Up selection starts at the bottom (newest)
                    // row instead of yanking the viewport up to the oldest row at index 0.
                    // In `By repo` mode when scrolled up away from the bottom, `j`/`Down` starts
                    // at the top so top-down repo scanning stays natural.
                    if this.master_feed.group_by_repo && this.master.away_from_newest && delta >= 0
                    {
                        0
                    } else {
                        targets.len().saturating_sub(1)
                    }
                }
            };
            let (env, tid, row_key) = targets[next_idx].clone();
            this.master_feed.focused_row_key = Some((env, tid));
            this.master_feed.bump();
            this.pending_scroll_into_view.push(row_key);
            this.apply_pending_layout_effects(tx);
            true
        };

        let focused_pair = self.master_feed.focused_row_key.clone().filter(|(ce, ct)| {
            targets.iter().any(|(e, t, _)| e == ce && t == ct)
        });

        match ev.key {
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "j" => step_focus(self, 1, tx),
            rune::Key::Down if !ev.mods.shift => step_focus(self, 1, tx),
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "k" => step_focus(self, -1, tx),
            rune::Key::Up if !ev.mods.shift => step_focus(self, -1, tx),
            rune::Key::Enter if !ev.mods.shift => {
                if let Some((env, tid)) = focused_pair {
                    if !tx.key_repeat() {
                        if env == CUSTOM_EVENT_ROW_ENV {
                            self.activate_custom_hub_event(&tid, tx);
                        } else {
                            self.master_peek_thread(env, tid);
                            self.apply_pending_layout_effects(tx);
                        }
                    }
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "r" => {
                if let Some((env, tid)) = focused_pair {
                    if env == CUSTOM_EVENT_ROW_ENV {
                        self.launch_work_from_custom_hub_event(&tid, tx);
                    } else {
                        self.enter_master_reply_mode(env, tid);
                        self.apply_pending_layout_effects(tx);
                    }
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "a" => {
                if let Some((env, tid)) = focused_pair {
                    if env == CUSTOM_EVENT_ROW_ENV {
                        self.ask_master_about_custom_hub_event(&tid, tx);
                    } else {
                        let title = self
                            .thread_in_env(&env, &tid)
                            .map(|t| single_line_title(&t.title))
                            .filter(|t| !t.is_empty())
                            .unwrap_or_else(|| "Thread".to_owned());
                        self.ask_master_about_thread(&env, &tid, title);
                        self.apply_pending_layout_effects(tx);
                    }
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "u" => {
                if let Some((env, tid)) = focused_pair {
                    if !tx.key_repeat() {
                        if env == CUSTOM_EVENT_ROW_ENV {
                            return self.toggle_custom_hub_event_unread(&tid);
                        }
                        return self.toggle_hub_thread_unread(&env, &tid);
                    }
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "e" => {
                if let Some((env, tid)) = focused_pair {
                    let next_focus = targets
                        .iter()
                        .position(|(e, t, _)| e == &env && t == &tid)
                        .and_then(|idx| {
                            targets
                                .get(idx + 1)
                                .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
                        })
                        .map(|(e, t, _)| (e.clone(), t.clone()));
                    if env == CUSTOM_EVENT_ROW_ENV {
                        self.resolve_custom_hub_event(&tid);
                    } else {
                        self.settle_with_folded_events(&env, &tid);
                    }
                    self.master_feed.focused_row_key = next_focus;
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "s" => {
                if let Some((env, tid)) = focused_pair
                    && env != CUSTOM_EVENT_ROW_ENV
                    && self
                        .thread_in_env(&env, &tid)
                        .is_some_and(|t| self.can_snooze_thread_in_env(&env, t))
                {
                    let anchor = format!("master-row-snooze/{env}/{tid}");
                    crate::ui::native_menus::open_master_snooze_menu(
                        self, env, tid, anchor, false, false, tx,
                    );
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "x" => {
                if let Some((env, tid)) = focused_pair {
                    let next_focus = targets
                        .iter()
                        .position(|(e, t, _)| e == &env && t == &tid)
                        .and_then(|idx| {
                            targets
                                .get(idx + 1)
                                .or_else(|| idx.checked_sub(1).and_then(|p| targets.get(p)))
                        })
                        .map(|(e, t, _)| (e.clone(), t.clone()));
                    if env == CUSTOM_EVENT_ROW_ENV {
                        self.dismiss_custom_hub_event(&tid);
                    } else {
                        let proj = self.project_hq_stream();
                        if let Some(entry_ids) = proj.bands.into_iter().flat_map(|b| b.rows).find_map(
                            |r| (r.env_id == env && r.thread_id == tid).then_some(r.entry_ids),
                        ) {
                            self.dismiss_master_entries(&entry_ids);
                        }
                    }
                    self.master_feed.focused_row_key = next_focus;
                    true
                } else {
                    false
                }
            }
            rune::Key::Text(ref ch) if !ev.mods.shift && ch == "z" => {
                self.undo_clear_read_master_entries()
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
        self.master_feed.focused_row_key = None;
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
        let was_new_work = self.is_master_new_work_active();
        if !matches!(self.master_feed.composer_mode, MasterComposerMode::Master) {
            self.master_feed.composer_mode = MasterComposerMode::Master;
            if was_new_work {
                if self.dictating_master_new_work() {
                    self.stop_dictation();
                }
                self.master_feed.new_work.close_submenus();
                self.master_feed.new_work.reset_menu_state();
                self.master_feed.new_work.file_entries.clear();
                self.master_feed.new_work.file_index_requested.clear();
                self.master_feed.new_work.input.focused = false;
                self.master_feed.new_work.drop_hover = false;
                self.master_feed.new_work.pending_scratch_req = None;
                if self.is_master_new_work_model_picker_open() {
                    self.side_chat_model_picker_thread = None;
                    self.model_picker_search.focused = false;
                    self.model_picker_permissions_open = false;
                }
            }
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
                .map(|o| o.projects.clone())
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
    /// detached HUD and hiding the companion chatbox. Returning to Hub closes any open sheets so
    /// clicking `Hub` from a thread or sheet always lands cleanly on the Hub feed.
    pub fn open_master_home(&mut self, tx: &mut rune::Tx) {
        if self.needs_connection() {
            self.open_modal(ActiveModal::Connect);
            return;
        }
        self.clear_active_tooltip();
        if self.active_tab == WorkspaceTab::Master {
            if !self.master_feed.sheet_stack.is_empty() {
                self.close_all_master_sheets();
            }
            self.master_feed.focused_row_key = None;
            self.focus_active_master_composer_in_window(tx);
            return;
        }
        if !self.master_feed.sheet_stack.is_empty() {
            self.close_all_master_sheets();
        }
        self.switch_tab(WorkspaceTab::Master);
        self.apply_pending_layout_effects(tx);
    }

    /// Drains any spooled CLI events (`r3 hub push/resolve/dismiss`) written into `hub-inbox/`,
    /// and performs debounced background flushes so UI/remote-server custom event updates persist
    /// cleanly even without focused-server bridge traffic.
    pub fn poll_hub_inbox(&mut self) -> bool {
        if self.offer_github_onboarding() {
            return true;
        }
        let incoming = self
            .master_feed
            .hub_inbox_watcher
            .as_mut()
            .map(HubInboxWatcher::take_incoming)
            .unwrap_or_default();
        if incoming.is_empty() {
            self.master_feed.flush(false);
            return false;
        }
        let applied = self.push_hub_custom_events(incoming, None);
        if applied > 0 {
            self.master_feed.flush(true);
            true
        } else {
            self.master_feed.flush(false);
            false
        }
    }

    /// Ingests validated custom Hub events from either a thread reply (`origin = Some(...)`) or
    /// the local CLI spool (`origin = None`), handling keyed upserts, resolves, dismisses,
    /// source-thread row suppression, and optional `Decide` desktop alerts.
    pub fn push_hub_custom_events(
        &mut self,
        inputs: Vec<CustomEventInput>,
        origin: Option<HubEventOrigin>,
    ) -> usize {
        if inputs.is_empty() {
            return 0;
        }
        let anchor = self.latest_master_turn_anchor();
        let default_now_ms = now_epoch_ms();
        let mut applied = 0usize;
        let mut to_alert: Vec<HubCustomEvent> = Vec::new();
        let allow_alert = origin.as_ref().is_none_or(|o| o.allow_alert);

        for mut input in inputs {
            let source_route = self.hub_source_route(&source_of(&input));
            if input.action == CustomEventAction::Upsert
                && let Some(route) = source_route
            {
                let Some(level) = route.level() else {
                    continue;
                };
                input.level = level;
            }
            if input.action == CustomEventAction::Resolve
                && source_route == Some(crate::hub_events::HubRoute::Off)
            {
                continue;
            }
            // Only the scanner can identify a reply's server, thread and message time.
            let timestamp = input.happened_ms.unwrap_or(default_now_ms);
            let (provenance, env_id, thread_id, happened_ms) = match &origin {
                Some(o) => (
                    HubEventProvenance::Thread,
                    Some(norm_env_id(&o.env_id)),
                    Some(o.thread_id.clone()),
                    timestamp.min(default_now_ms),
                ),
                None => (
                    HubEventProvenance::Local,
                    input.env_id.as_deref().map(norm_env_id),
                    input.thread_id.clone(),
                    timestamp,
                ),
            };
            let same_scope = |ev: &HubCustomEvent| {
                ev.provenance == provenance && ev.env_id == env_id && ev.key == input.key
            };
            let source_msg_id = origin.as_ref().and_then(|o| o.message_id.clone());
            let source_run_id = origin.as_ref().and_then(|o| o.run_id.clone());
            let suppress_thread_row = origin
                .as_ref()
                .is_some_and(|o| o.default_suppress_thread_row)
                && input.keep_thread_row != Some(true);

            match input.action {
                CustomEventAction::Dismiss => {
                    if input.key.is_none() {
                        continue;
                    }
                    let mut changed = false;
                    for ev in self.master_feed.custom_events.iter_mut() {
                        if same_scope(ev)
                            && !ev.dismissed
                            && (origin.is_none() || happened_ms >= ev.happened_ms)
                        {
                            ev.dismissed = true;
                            ev.disclosed_to_master = false;
                            changed = true;
                        }
                    }
                    if suppress_thread_row
                        && let Some(ref o) = origin
                    {
                        self.master_feed.record_suppressed_run(
                            &o.env_id,
                            &o.thread_id,
                            o.run_id.clone(),
                            happened_ms,
                        );
                        changed = true;
                    }
                    if changed {
                        applied += 1;
                    }
                }
                CustomEventAction::Resolve => {
                    let Some(ref key) = input.key else {
                        continue;
                    };
                    let mut matched = false;
                    for ev in self.master_feed.custom_events.iter_mut() {
                        if same_scope(ev) {
                            if origin.is_some() && happened_ms < ev.happened_ms {
                                matched = true;
                                continue;
                            }
                            if ev.dismissed {
                                matched = true;
                                continue;
                            }
                            ev.resolved = true;
                            ev.read = true;
                            ev.happened_ms = happened_ms.max(ev.happened_ms);
                            ev.after_master_msg_id = anchor.clone();
                            ev.disclosed_to_master = false;
                            if let Some(ref t) = input.title {
                                ev.title = t.clone();
                            }
                            if input.summary.is_some() {
                                ev.summary = input.summary.clone();
                            }
                            if input.badge.is_some() {
                                ev.badge = input.badge.clone();
                            }
                            matched = true;
                        }
                    }
                    if !matched && let Some(title) = input.title.clone() {
                        let source = source_of(&input);
                        let fp = content_fingerprint(&input);
                        self.master_feed.custom_events.push(HubCustomEvent {
                            id: format!("custom-{}", Uuid::new_v4()),
                            provenance,
                            key: Some(key.clone()),
                            source,
                            title,
                            summary: input.summary.clone(),
                            badge: input.badge.clone(),
                            repo: input.repo.clone(),
                            pr: input.pr,
                            url: input.url.clone(),
                            prompt: input.prompt.clone(),
                            level: CustomEventLevel::Receipt,
                            env_id: env_id.clone(),
                            thread_id: thread_id.clone(),
                            source_msg_id: source_msg_id.clone(),
                            source_run_id: source_run_id.clone(),
                            suppress_thread_row,
                            happened_ms,
                            after_master_msg_id: anchor.clone(),
                            read: true,
                            resolved: true,
                            dismissed: false,
                            disclosed_to_master: false,
                            fingerprint: Some(fp),
                        });
                        matched = true;
                    }
                    if suppress_thread_row
                        && let Some(ref o) = origin
                    {
                        self.master_feed.record_suppressed_run(
                            &o.env_id,
                            &o.thread_id,
                            o.run_id.clone(),
                            happened_ms,
                        );
                        matched = true;
                    }
                    if matched {
                        applied += 1;
                    }
                }
                CustomEventAction::Upsert => {
                    let Some(title) = input.title.clone() else {
                        continue;
                    };
                    let source = source_of(&input);
                    let fp = content_fingerprint(&input);
                    let is_receipt = input.level == CustomEventLevel::Receipt;

                    if input.key.is_some()
                        && let Some(existing) = self
                            .master_feed
                            .custom_events
                            .iter_mut()
                            .rev()
                            .find(|e| same_scope(e))
                    {
                        let same_scan = existing.fingerprint == Some(fp)
                            && ((source_msg_id.is_some()
                                && existing.source_msg_id == source_msg_id)
                                || (existing.thread_id == thread_id
                                    && ((source_run_id.is_some()
                                        && existing.source_run_id == source_run_id)
                                        || happened_ms.abs_diff(existing.happened_ms) <= 60_000)));
                        let stale_from_history =
                            origin.is_some() && happened_ms < existing.happened_ms;
                        if same_scan || stale_from_history {
                            if same_scan && existing.source_msg_id.is_none() && source_msg_id.is_some() {
                                existing.source_msg_id = source_msg_id.clone();
                            }
                            if suppress_thread_row
                                && let Some(ref o) = origin
                            {
                                self.master_feed.record_suppressed_run(
                                    &o.env_id,
                                    &o.thread_id,
                                    o.run_id.clone(),
                                    happened_ms,
                                );
                            }
                            continue;
                        }
                        let escalated_to_decide = input.level == CustomEventLevel::Decide
                            && (existing.level != CustomEventLevel::Decide
                                || existing.resolved
                                || existing.dismissed
                                || existing.title != title
                                || existing.summary != input.summary);
                        let content_changed = existing.title != title
                            || existing.summary != input.summary
                            || existing.badge != input.badge
                            || existing.level != input.level
                            || existing.resolved != is_receipt
                            || existing.dismissed;
                        existing.source = source;
                        existing.title = title;
                        existing.summary = input.summary.clone();
                        existing.badge = input.badge.clone();
                        existing.repo = input.repo.clone().or(existing.repo.clone());
                        existing.pr = input.pr.or(existing.pr);
                        existing.url = input.url.clone().or(existing.url.clone());
                        existing.prompt = input.prompt.clone().or(existing.prompt.clone());
                        existing.level = input.level;
                        if thread_id.is_some() {
                            existing.thread_id = thread_id.clone();
                        }
                        existing.source_msg_id = source_msg_id;
                        existing.source_run_id = source_run_id;
                        existing.suppress_thread_row |= suppress_thread_row;
                        existing.happened_ms = happened_ms.max(existing.happened_ms);
                        existing.after_master_msg_id = anchor.clone();
                        existing.resolved = is_receipt;
                        existing.dismissed = false;
                        if is_receipt {
                            existing.read = true;
                        } else if content_changed {
                            existing.read = false;
                        }
                        existing.disclosed_to_master = false;
                        existing.fingerprint = Some(fp);
                        if allow_alert
                            && escalated_to_decide
                            && input.notify != Some(false)
                        {
                            to_alert.push(existing.clone());
                        }
                        if suppress_thread_row
                            && let Some(ref o) = origin
                        {
                            self.master_feed.record_suppressed_run(
                                &o.env_id,
                                &o.thread_id,
                                o.run_id.clone(),
                                happened_ms,
                            );
                        }
                        applied += 1;
                        continue;
                    }

                    // Deduplicate unkeyed events emitted by the same thread run (e.g. preview scan
                    // followed by full timeline hydration).
                    if input.key.is_none()
                        && let Some(ref tid) = thread_id
                        && self.master_feed.custom_events.iter().any(|e| {
                            same_scope(e)
                                && e.fingerprint == Some(fp)
                                && e.thread_id.as_deref() == Some(tid.as_str())
                                && ((source_run_id.is_some() && e.source_run_id == source_run_id)
                                    || happened_ms.abs_diff(e.happened_ms) <= 60_000)
                        })
                    {
                        if suppress_thread_row
                            && let Some(ref o) = origin
                        {
                            self.master_feed.record_suppressed_run(
                                &o.env_id,
                                &o.thread_id,
                                o.run_id.clone(),
                                happened_ms,
                            );
                        }
                        continue;
                    }

                    let ev = HubCustomEvent {
                        id: format!("custom-{}", Uuid::new_v4()),
                        provenance,
                        key: input.key.clone(),
                        source,
                        title,
                        summary: input.summary.clone(),
                        badge: input.badge.clone(),
                        repo: input.repo.clone(),
                        pr: input.pr,
                        url: input.url.clone(),
                        prompt: input.prompt.clone(),
                        level: input.level,
                        env_id,
                        thread_id,
                        source_msg_id,
                        source_run_id,
                        suppress_thread_row,
                        happened_ms,
                        after_master_msg_id: anchor.clone(),
                        read: is_receipt,
                        resolved: is_receipt,
                        dismissed: false,
                        disclosed_to_master: false,
                        fingerprint: Some(fp),
                    };
                    if allow_alert
                        && ev.level == CustomEventLevel::Decide
                        && input.notify != Some(false)
                    {
                        to_alert.push(ev.clone());
                    }
                    self.master_feed.custom_events.push(ev);
                    if suppress_thread_row
                        && let Some(ref o) = origin
                    {
                        self.master_feed.record_suppressed_run(
                            &o.env_id,
                            &o.thread_id,
                            o.run_id.clone(),
                            happened_ms,
                        );
                    }
                    applied += 1;
                }
            }
        }

        if applied > 0 {
            self.master_feed.prune(now_epoch_ms());
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_custom_dirty();
        }
        for ev in to_alert {
            self.alert_custom_hub_event(&ev);
        }
        applied
    }

    /// Scans completed assistant messages in `items` for `` ```r3-hub `` fenced blocks and
    /// auto-ingests them into Hub's stream, tracking processed message IDs so they are never
    /// re-ingested on reconnect or revisit.
    pub(crate) fn scan_thread_hub_events_in_slice(
        &mut self,
        env_id: &str,
        thread_id: &str,
        items: &[TimelineItem],
        allow_alert: bool,
    ) -> usize {
        let env = norm_env_id(env_id);
        if self.is_master_on(&env, thread_id) {
            return 0;
        }
        if let Some(thr) = self.thread_in_env(&env, thread_id)
            && (thr.deleted_at.is_some() || thr.is_archived())
        {
            return 0;
        }
        let thread_busy = self
            .thread_in_env(&env, thread_id)
            .is_some_and(ThreadShell::is_busy);
        let latest_run_id = self
            .thread_in_env(&env, thread_id)
            .and_then(|t| t.latest_run_id.as_deref())
            .map(str::to_owned);
        let is_focused = norm_env_id(&self.environment.environment_id) == env;
        let run_map: Option<&HashMap<String, String>> = if is_focused {
            self.timeline_run_ids.get(thread_id)
        } else {
            self.other_servers
                .get(&env)
                .and_then(|o| o.live.timeline_run_ids.get(thread_id))
        };
        let last_assistant_idx = items.iter().rposition(|it| {
            matches!(
                it,
                TimelineItem::AssistantMessage {
                    streaming: false,
                    ..
                }
            )
        });
        let now_ms = now_epoch_ms();
        let cutoff = now_ms.saturating_sub(FEED_RETENTION_MS);

        struct Candidate {
            msg_key: String,
            message_id: String,
            run_id: Option<String>,
            is_latest_assistant: bool,
            events: Vec<CustomEventInput>,
            mark_done: bool,
        }

        let mut candidates: Vec<Candidate> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let TimelineItem::AssistantMessage {
                id: item_id,
                message_id,
                text,
                streaming: false,
                timestamp,
                ..
            } = item
            else {
                continue;
            };
            if !mentions_hub_event(text) {
                continue;
            }
            let msg_key = format!("{env}/{thread_id}/{message_id}");
            if self.master_feed.is_message_hub_processed(&msg_key) {
                continue;
            }
            let msg_ts = parse_iso8601_utc_ms(timestamp);
            if msg_ts.is_some_and(|ts| ts < cutoff) {
                candidates.push(Candidate {
                    msg_key,
                    message_id: message_id.clone(),
                    run_id: None,
                    is_latest_assistant: false,
                    events: Vec::new(),
                    mark_done: true,
                });
                continue;
            }
            let blocks = find_hub_event_blocks(text);
            if blocks.is_empty() {
                candidates.push(Candidate {
                    msg_key,
                    message_id: message_id.clone(),
                    run_id: None,
                    is_latest_assistant: false,
                    events: Vec::new(),
                    mark_done: true,
                });
                continue;
            }
            let all_closed = blocks.iter().all(|b| b.closed);
            if !all_closed && thread_busy {
                continue;
            }
            let happened_ms = msg_ts.unwrap_or(now_ms);
            let mut events = Vec::new();
            for block in blocks {
                if block.closed
                    && let Ok(mut parsed) = block.events
                {
                    for ev in &mut parsed {
                        ev.happened_ms = Some(happened_ms);
                    }
                    events.extend(parsed);
                }
            }
            let is_latest_assistant = last_assistant_idx == Some(idx);
            let item_run_id = run_map
                .and_then(|m| m.get(item_id).cloned())
                .or_else(|| is_latest_assistant.then(|| latest_run_id.clone()).flatten());
            candidates.push(Candidate {
                msg_key,
                message_id: message_id.clone(),
                run_id: item_run_id,
                is_latest_assistant,
                events,
                mark_done: true,
            });
        }

        let mut total = 0usize;
        let mut marked_any = false;
        for cand in candidates {
            if cand.mark_done && self.master_feed.mark_message_hub_processed_inner(cand.msg_key) {
                marked_any = true;
            }
            if !cand.events.is_empty() {
                let origin = HubEventOrigin {
                    env_id: env.clone(),
                    thread_id: thread_id.to_owned(),
                    message_id: Some(cand.message_id),
                    run_id: cand.run_id,
                    default_suppress_thread_row: cand.is_latest_assistant,
                    allow_alert: allow_alert && cand.is_latest_assistant,
                };
                total += self.push_hub_custom_events(cand.events, Some(origin));
            }
        }
        if marked_any && total == 0 {
            self.master_feed.mark_custom_dirty();
        }
        total
    }

    /// Scans the currently loaded timeline slice for `(env_id, thread_id)` (zero allocation when
    /// no unprocessed `r3-hub` blocks exist).
    pub(crate) fn scan_thread_hub_events_in_env(
        &mut self,
        env_id: &str,
        thread_id: &str,
        allow_alert: bool,
    ) -> usize {
        let env = norm_env_id(env_id);
        if self.is_master_on(&env, thread_id) {
            return 0;
        }
        let has_candidate = self.timeline_slice_in_env(&env, thread_id).iter().any(|item| {
            matches!(
                item,
                TimelineItem::AssistantMessage {
                    message_id,
                    text,
                    streaming: false,
                    ..
                } if mentions_hub_event(text)
                    && !self
                        .master_feed
                        .is_message_hub_processed(&format!("{env}/{thread_id}/{message_id}"))
            )
        });
        if !has_candidate {
            return 0;
        }
        let items = self.timeline_slice_in_env(&env, thread_id).to_vec();
        self.scan_thread_hub_events_in_slice(&env, thread_id, &items, allow_alert)
    }

    /// Inspects a finished thread's loaded timeline or `latest_visible_message` for `` ```r3-hub ``
    /// blocks, triggering a single bounded snapshot prefetch when a long reply may have truncated
    /// a block past the 512-char shell preview cap.
    pub(crate) fn scan_thread_preview_or_prefetch_hub_events(
        &mut self,
        env_id: &str,
        thread_id: &str,
        allow_alert: bool,
        fetch_if_truncated: bool,
    ) {
        let env = norm_env_id(env_id);
        if self.is_master_on(&env, thread_id) {
            return;
        }
        let is_stale_remote = norm_env_id(&self.environment.environment_id) != env
            && self
                .other_servers
                .get(&env)
                .is_some_and(|o| o.live.stale_timeline_threads.contains(thread_id));
        if !is_stale_remote {
            let _ = self.scan_thread_hub_events_in_env(&env, thread_id, allow_alert);
        }

        let Some(thr) = self.thread_in_env(&env, thread_id).cloned() else {
            return;
        };
        if thr.deleted_at.is_some() || thr.is_archived() {
            return;
        }
        let Some(preview) = thr.latest_visible_message.as_deref() else {
            return;
        };
        if !preview.role.is_empty() && !preview.role.eq_ignore_ascii_case("assistant") {
            return;
        }
        let run_id = thr.latest_run_id.as_deref().map(str::to_owned);
        let stamp = run_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(thr.latest_run_completed_at.as_deref())
            .or((!preview.updated_at.is_empty()).then_some(preview.updated_at.as_str()))
            .unwrap_or(thr.updated_at.as_str())
            .to_owned();
        let text = &preview.text;
        let char_len = text.chars().count();
        let mentions = mentions_hub_event(text);

        if mentions && char_len < 500 {
            let prev_key = format!("preview/{env}/{thread_id}/{stamp}");
            if !self.master_feed.is_message_hub_processed(&prev_key) {
                let blocks = find_hub_event_blocks(text);
                let all_closed = !blocks.is_empty() && blocks.iter().all(|b| b.closed);
                if all_closed {
                    let happened_ms = parse_iso8601_utc_ms(&preview.updated_at)
                        .or_else(|| {
                            thr.latest_run_completed_at
                                .as_deref()
                                .and_then(parse_iso8601_utc_ms)
                        })
                        .unwrap_or_else(now_epoch_ms);
                    let mut events = Vec::new();
                    for block in blocks {
                        if let Ok(mut parsed) = block.events {
                            for ev in &mut parsed {
                                ev.happened_ms = Some(happened_ms);
                            }
                            events.extend(parsed);
                        }
                    }
                    self.master_feed.mark_message_hub_processed_inner(prev_key);
                    if !events.is_empty() {
                        let origin = HubEventOrigin {
                            env_id: env,
                            thread_id: thread_id.to_owned(),
                            message_id: None,
                            run_id,
                            default_suppress_thread_row: true,
                            allow_alert,
                        };
                        let _ = self.push_hub_custom_events(events, Some(origin));
                    } else {
                        self.master_feed.mark_custom_dirty();
                    }
                    return;
                }
            } else {
                return;
            }
        }

        // If the preview either mentions `r3-hub` near/at the 512-char cap or is a long reply
        // that may contain an `r3-hub` block past char 512, fetch its bounded snapshot once for
        // this run stamp so the full assistant message gets scanned automatically.
        let needs_full_fetch = mentions || (fetch_if_truncated && char_len >= 500);
        if needs_full_fetch {
            let dedup = (env.clone(), thread_id.to_owned(), stamp);
            if self.master_feed.custom_scan_prefetched.insert(dedup) {
                self.enqueue_master_waiting_prefetch(&env, thread_id);
            }
        }
    }

    pub fn mark_custom_hub_event_read(&mut self, event_id: &str) {
        if let Some(ev) = self
            .master_feed
            .custom_events
            .iter_mut()
            .find(|e| e.id == event_id)
            && !ev.read
        {
            ev.read = true;
            self.master_feed.mark_custom_dirty();
        }
    }

    pub fn can_toggle_custom_hub_event_unread(&self, ev: &HubCustomEvent) -> bool {
        ev.is_active() && !ev.is_receipt()
    }

    pub fn mark_custom_hub_event_unread(&mut self, event_id: &str) -> bool {
        let Some(ev) = self
            .master_feed
            .custom_events
            .iter_mut()
            .find(|e| e.id == event_id)
            .filter(|e| e.is_active() && !e.is_receipt())
        else {
            return false;
        };
        if !ev.read {
            return false;
        }
        ev.read = false;
        self.master_feed.mark_custom_dirty();
        self.sync_dock_badge();
        self.set_notice_banner("Marked event unread");
        true
    }

    pub fn toggle_custom_hub_event_unread(&mut self, event_id: &str) -> bool {
        let Some(is_read) = self
            .master_feed
            .custom_events
            .iter()
            .find(|e| e.id == event_id)
            .filter(|e| e.is_active() && !e.is_receipt())
            .map(|e| e.read)
        else {
            return false;
        };
        if is_read {
            self.mark_custom_hub_event_unread(event_id)
        } else {
            self.mark_custom_hub_event_read(event_id);
            self.sync_dock_badge();
            self.set_notice_banner("Marked event read");
            true
        }
    }

    /// The Hub feed item or open sheet currently targeted by `⇧⌘U` and Command Palette's
    /// Mark unread/read command while on Hub.
    pub fn hub_unread_target(&self) -> Option<HubUnreadTarget> {
        if !self.is_master_page_active() {
            return None;
        }
        if let Some(top) = self.master_feed.sheet_stack.last() {
            return match &top.kind {
                MasterSheetKind::Thread {
                    env_id, thread_id, ..
                } => Some(HubUnreadTarget::Thread {
                    env_id: norm_env_id(env_id),
                    thread_id: thread_id.clone(),
                }),
                MasterSheetKind::CustomEvent { event_id } => Some(HubUnreadTarget::CustomEvent {
                    event_id: event_id.clone(),
                }),
                MasterSheetKind::PullRequest { .. } | MasterSheetKind::Recap => None,
            };
        }
        let target_pair = |env: &str, id: &str| -> Option<HubUnreadTarget> {
            if env == CUSTOM_EVENT_ROW_ENV {
                self.custom_hub_event(id)
                    .filter(|ev| self.can_toggle_custom_hub_event_unread(ev))
                    .map(|_| HubUnreadTarget::CustomEvent {
                        event_id: id.to_owned(),
                    })
            } else {
                let norm = norm_env_id(env);
                self.thread_in_env(&norm, id)
                    .map(|_| HubUnreadTarget::Thread {
                        env_id: norm,
                        thread_id: id.to_owned(),
                    })
            }
        };
        if let Some((ref env, ref id)) = self.master_feed.focused_row_key
            && let Some(target) = target_pair(env, id)
        {
            return Some(target);
        }
        if let Some((ref env, ref id)) = self.master_feed.hovered_row_key
            && let Some(target) = target_pair(env, id)
        {
            return Some(target);
        }
        None
    }

    pub fn is_hub_unread_target_unread(&self, target: &HubUnreadTarget) -> bool {
        match target {
            HubUnreadTarget::Thread { env_id, thread_id } => self
                .thread_in_env(env_id, thread_id)
                .is_some_and(|t| self.is_hub_thread_unread(env_id, t)),
            HubUnreadTarget::CustomEvent { event_id } => self
                .custom_hub_event(event_id)
                .is_some_and(|ev| ev.is_active() && !ev.is_receipt() && !ev.read),
        }
    }

    pub fn can_toggle_hub_unread_target(&self, target: &HubUnreadTarget) -> bool {
        match target {
            HubUnreadTarget::Thread { env_id, thread_id } => self
                .thread_in_env(env_id, thread_id)
                .is_some_and(|t| self.can_toggle_hub_thread_unread(env_id, t)),
            HubUnreadTarget::CustomEvent { event_id } => self
                .custom_hub_event(event_id)
                .is_some_and(|ev| self.can_toggle_custom_hub_event_unread(ev)),
        }
    }

    pub fn hub_unread_shortcut_matches_thread(&self, env_id: &str, thread_id: &str) -> bool {
        let env = norm_env_id(env_id);
        matches!(
            self.hub_unread_target(),
            Some(HubUnreadTarget::Thread {
                env_id: ref e,
                thread_id: ref t,
            }) if e == &env && t == thread_id
        )
    }

    pub fn hub_unread_shortcut_matches_custom_event(&self, event_id: &str) -> bool {
        matches!(
            self.hub_unread_target(),
            Some(HubUnreadTarget::CustomEvent { event_id: ref id }) if id == event_id
        )
    }

    pub fn toggle_active_hub_unread(&mut self) -> bool {
        let Some(target) = self.hub_unread_target() else {
            return false;
        };
        match target {
            HubUnreadTarget::Thread { env_id, thread_id } => {
                self.toggle_hub_thread_unread(&env_id, &thread_id)
            }
            HubUnreadTarget::CustomEvent { event_id } => {
                self.toggle_custom_hub_event_unread(&event_id)
            }
        }
    }

    pub fn resolve_custom_hub_event(&mut self, event_id: &str) {
        if let Some(ev) = self
            .master_feed
            .custom_events
            .iter_mut()
            .find(|e| e.id == event_id)
            && !ev.resolved
        {
            ev.resolved = true;
            ev.read = true;
            ev.dismissed = false;
            ev.disclosed_to_master = false;
            if self
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(e, t)| e == CUSTOM_EVENT_ROW_ENV && t == event_id)
            {
                self.master_feed.hovered_row_key = None;
            }
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_custom_dirty();
        }
    }

    pub fn reopen_custom_hub_event(&mut self, event_id: &str) {
        if let Some(ev) = self
            .master_feed
            .custom_events
            .iter_mut()
            .find(|e| e.id == event_id)
            && ev.resolved
            && ev.level != CustomEventLevel::Receipt
        {
            ev.resolved = false;
            ev.dismissed = false;
            ev.disclosed_to_master = false;
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_custom_dirty();
        }
    }

    pub fn dismiss_custom_hub_event(&mut self, event_id: &str) {
        if let Some(ev) = self
            .master_feed
            .custom_events
            .iter_mut()
            .find(|e| e.id == event_id)
            && !ev.dismissed
        {
            ev.dismissed = true;
            if self
                .master_feed
                .hovered_row_key
                .as_ref()
                .is_some_and(|(e, t)| e == CUSTOM_EVENT_ROW_ENV && t == event_id)
            {
                self.master_feed.hovered_row_key = None;
            }
            self.master_feed.frozen_visible_refs = None;
            self.master_feed.mark_custom_dirty();
        }
    }

    /// Primary click / Enter handler for a custom Hub event row: marks it read, then opens the
    /// native PR sheet (when `repo` + `pr` are set) or the sheet with all the event says.
    pub fn activate_custom_hub_event(&mut self, event_id: &str, tx: &mut rune::Tx) {
        let Some(ev) = self
            .master_feed
            .custom_events
            .iter()
            .find(|e| e.id == event_id)
            .cloned()
        else {
            return;
        };
        self.mark_custom_hub_event_read(event_id);
        if ev.has_pr_target()
            && let (Some(repo), Some(num)) = (ev.repo.as_deref(), ev.pr)
        {
            let env = ev
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| self.home_master_env_id());
            self.open_pr_from_master_event(&env, repo, num, ev.thread_id.as_deref(), event_id, tx);
            return;
        }
        self.master_peek_custom_event(event_id);
        self.focus_active_master_composer_in_window(tx);
    }

    pub fn open_custom_hub_event_url(&mut self, event_id: &str, tx: &mut rune::Tx) {
        let Some(url) = self
            .master_feed
            .custom_events
            .iter()
            .find(|e| e.id == event_id)
            .and_then(|e| e.url.as_deref())
            .and_then(validate_http_url)
        else {
            return;
        };
        self.mark_custom_hub_event_read(event_id);
        if let Err(why) = tx.open_url(&url) {
            self.set_error_banner(format!("Couldn't open {url}: {why}"));
        }
    }

    /// Enters Hub's deterministic `+ New work` popup mode prefilled from a custom event's
    /// `prompt` (or a clean starter prompt referencing its title/PR/URL) and matching its repo.
    pub fn launch_work_from_custom_hub_event(&mut self, event_id: &str, tx: &mut rune::Tx) {
        let Some(ev) = self
            .master_feed
            .custom_events
            .iter()
            .find(|e| e.id == event_id)
            .cloned()
        else {
            return;
        };
        self.mark_custom_hub_event_read(event_id);
        self.enter_master_new_work_mode();
        if !self.is_master_new_work_active() {
            return;
        }
        let target_env = ev
            .env_id
            .as_deref()
            .map(norm_env_id)
            .filter(|e| self.can_operate_in_env(e))
            .unwrap_or_else(|| self.home_master_env_id());
        let matched_project = ev.repo.as_deref().and_then(|repo| {
            let repo_l = repo.to_ascii_lowercase();
            let short = repo_l.rsplit('/').next().unwrap_or(&repo_l);
            self.projects_in_env(&target_env)
                .into_iter()
                .find(|p| {
                    p.archived_at.is_none()
                        && (Self::canonical_repo_name_for_project(p)
                            .is_some_and(|c| c == repo_l)
                            || p.title.eq_ignore_ascii_case(repo)
                            || p.title.eq_ignore_ascii_case(short))
                })
                .map(|p| p.id)
        });
        if let MasterComposerMode::NewWork(ref mut draft) = self.master_feed.composer_mode {
            let env_changed = draft.env_id.as_deref() != Some(target_env.as_str());
            draft.env_id = Some(target_env);
            if let Some(pid) = matched_project {
                let proj_changed =
                    env_changed || draft.project_id.as_deref() != Some(pid.as_str());
                draft.project_id = Some(pid);
                draft.no_project = false;
                draft.use_worktree = self.new_thread_worktree;
                if proj_changed {
                    draft.base_ref = None;
                }
            }
        }
        let starter = ev.prompt.clone().unwrap_or_else(|| {
            let mut parts = vec![ev.title.clone()];
            if let (Some(repo), Some(pr)) = (ev.repo.as_deref(), ev.pr) {
                parts.push(format!("({repo}#{pr})"));
            }
            if let Some(ref url) = ev.url {
                parts.push(url.clone());
            }
            if let Some(ref summary) = ev.summary {
                parts.push(format!("— {summary}"));
            }
            parts.join(" ")
        });
        self.master_feed.new_work.input = crate::composer_md::new_edit(&starter);
        self.master_feed.new_work.input.focused = true;
        self.ensure_master_new_work_vcs_refs();
        self.focus_active_master_composer_in_window(tx);
        self.master_feed.bump();
    }

    /// Focuses the Hub composer with context from a custom event (and attaches its source thread
    /// when live and peer-linked to Home Hub).
    pub fn ask_master_about_custom_hub_event(&mut self, event_id: &str, tx: &mut rune::Tx) {
        let Some(ev) = self
            .master_feed
            .custom_events
            .iter()
            .find(|e| e.id == event_id)
            .cloned()
        else {
            return;
        };
        self.mark_custom_hub_event_read(event_id);
        if let Some(tid) = ev.thread_id.as_deref() {
            let env = ev
                .env_id
                .as_deref()
                .map(norm_env_id)
                .unwrap_or_else(|| self.home_master_env_id());
            if let Some(thr) = self.thread_in_env(&env, tid)
                && self.is_env_peer_linked_to_home(&env)
            {
                let t_title = single_line_title(&thr.title);
                let t_title = if t_title.is_empty() {
                    "Thread".to_owned()
                } else {
                    t_title
                };
                self.ask_master_about_thread(&env, tid, t_title);
            }
        }
        self.master_feed.focused_row_key = None;
        self.master_feed.composer_mode = MasterComposerMode::Master;
        let ref_line = if self.may_disclose_hub_event(&ev) {
            let safe_source = crate::protocol::redact_sensitive_text(&ev.source);
            let safe_title = crate::protocol::redact_sensitive_text(&ev.title);
            let mut line = format!("Regarding [{safe_source}] {safe_title}");
            if let (Some(repo), Some(pr)) = (ev.repo.as_deref(), ev.pr) {
                let safe_repo = crate::protocol::redact_sensitive_text(repo);
                line.push_str(&format!(" ({safe_repo}#{pr})"));
            }
            if let Some(link) = ev
                .url
                .as_deref()
                .and_then(super::master_thread::minimize_hub_event_url)
            {
                line.push_str(&format!(" {link}"));
            }
            line.push_str(": ");
            line
        } else {
            "Regarding this Hub event: ".to_owned()
        };
        if self.master.input.text.trim().is_empty() {
            self.prefill_master_prompt(&ref_line, false, tx);
        } else {
            self.master.input.focused = true;
            self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
            self.apply_pending_layout_effects(tx);
        }
        self.master_feed.bump();
    }
}

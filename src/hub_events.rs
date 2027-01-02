#![forbid(unsafe_code)]

//! Custom Hub events: schema, validation, `` ```r3-hub `` fenced reply-block parser,
//! atomic file-spool inbox watcher, and `r3 hub` CLI for local scripts, automations,
//! and agents.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rune::Waker;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::protocol::{is_unsafe_display_char, truncate_title_seed};
use crate::storage::{app_file_path, load_json_from, write_private_atomic};
use crate::ui::timeline::{MarkdownSegment, split_markdown_fences};

pub const HUB_EVENTS_FILE: &str = "hub-events.json";
pub const HUB_INBOX_DIR: &str = "hub-inbox";
pub const MAX_EVENTS_PER_PAYLOAD: usize = 32;
pub const MAX_SPOOL_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_SPOOL_FILES_PER_DRAIN: usize = 64;

const MAX_TITLE_CHARS: usize = 200;
const MAX_SUMMARY_CHARS: usize = 400;
const MAX_BADGE_CHARS: usize = 32;
const MAX_SOURCE_CHARS: usize = 32;
const MAX_REPO_CHARS: usize = 120;
const MAX_KEY_CHARS: usize = 160;
const MAX_URL_CHARS: usize = 1024;
const MAX_PROMPT_CHARS: usize = 2000;
const MAX_ID_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomEventLevel {
    Decide,
    #[default]
    Unread,
    Receipt,
}

impl CustomEventLevel {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "decide" | "urgent" | "alert" | "error" | "warning" | "warn" | "action" => {
                Ok(Self::Decide)
            }
            "" | "unread" | "info" | "normal" | "notice" => Ok(Self::Unread),
            "receipt" | "done" | "resolved" | "quiet" | "ok" | "success" => Ok(Self::Receipt),
            other => Err(format!(
                "invalid level \"{other}\" (expected decide, unread, or receipt)"
            )),
        }
    }
}

/// Where the user wants the events of one source to land, whatever level they come with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubRoute {
    Decide,
    Unread,
    Receipt,
    /// Not in Hub at all.
    Off,
}

impl HubRoute {
    pub const ALL: [Self; 4] = [Self::Decide, Self::Unread, Self::Receipt, Self::Off];

    /// The part of Hub it is, in the words Hub uses.
    pub fn label(self) -> &'static str {
        match self {
            Self::Decide => "Needs you",
            Self::Unread => "Stream",
            Self::Receipt => "Quiet",
            Self::Off => "Off",
        }
    }

    /// The name in `--level` and in element keys.
    pub fn name(self) -> &'static str {
        match self {
            Self::Decide => "decide",
            Self::Unread => "unread",
            Self::Receipt => "receipt",
            Self::Off => "off",
        }
    }

    pub fn level(self) -> Option<CustomEventLevel> {
        match self {
            Self::Decide => Some(CustomEventLevel::Decide),
            Self::Unread => Some(CustomEventLevel::Unread),
            Self::Receipt => Some(CustomEventLevel::Receipt),
            Self::Off => None,
        }
    }
}

impl CustomEventLevel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Decide => "decide",
            Self::Unread => "unread",
            Self::Receipt => "receipt",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomEventAction {
    #[default]
    Upsert,
    Resolve,
    Dismiss,
}

impl CustomEventAction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "upsert" | "push" | "emit" | "create" | "update" => Ok(Self::Upsert),
            "resolve" | "done" | "complete" | "receipt" => Ok(Self::Resolve),
            "dismiss" | "clear" | "remove" | "delete" | "hide" => Ok(Self::Dismiss),
            other => Err(format!(
                "invalid action \"{other}\" (expected upsert, resolve, or dismiss)"
            )),
        }
    }
}

/// Validated, normalized custom Hub event input (from `` ```r3-hub `` blocks, CLI flags,
/// stdin JSON/JSONL, or spooled inbox files).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomEventInput {
    #[serde(default)]
    pub action: CustomEventAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub level: CustomEventLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_thread_row: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub happened_ms: Option<i64>,
}

/// Assigned by the ingestion path, never by the JSON payload.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HubEventProvenance {
    #[default]
    Unverified,
    Local,
    Thread,
}

/// Persisted custom Hub event stored in `hub-events.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubCustomEvent {
    pub id: String,
    #[serde(default)]
    pub provenance: HubEventProvenance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default)]
    pub source: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub level: CustomEventLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_msg_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_run_id: Option<String>,
    #[serde(default)]
    pub suppress_thread_row: bool,
    pub happened_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_master_msg_id: Option<String>,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub dismissed: bool,
    #[serde(default)]
    pub disclosed_to_master: bool,
    /// Stable content fingerprint used to deduplicate preview-vs-full-timeline ingestion for
    /// unkeyed events emitted by the same thread run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<u64>,
}

impl HubCustomEvent {
    pub fn restore_metadata(&mut self, now_ms: i64) {
        // Old replies always had both IDs, but could forge either and previews sometimes
        // lacked source IDs. Keep those records visible without trusting their claimed scope.
        if self.provenance == HubEventProvenance::Unverified
            && (self.env_id.is_none() || self.thread_id.is_none())
            && self.source_msg_id.is_none()
            && self.source_run_id.is_none()
            && !self.suppress_thread_row
        {
            self.provenance = HubEventProvenance::Local;
        }
        if self.provenance != HubEventProvenance::Local {
            self.happened_ms = self.happened_ms.min(now_ms);
        }
    }

    pub fn is_active(&self) -> bool {
        !self.dismissed
    }

    pub fn is_receipt(&self) -> bool {
        self.resolved || self.level == CustomEventLevel::Receipt
    }

    pub fn has_pr_target(&self) -> bool {
        self.pr.is_some_and(|n| n > 0)
            && self
                .repo
                .as_deref()
                .is_some_and(|r| r.contains('/') && !r.trim().is_empty())
    }
}

/// Persisted container written atomically to `hub-events.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersistedHubEvents {
    #[serde(default)]
    pub events: Vec<HubCustomEvent>,
    /// Bounded chronological list of already-scanned `(env_id/thread_id/message_id)` keys so
    /// reconnecting or reopening an older thread never re-ingests dismissed events.
    #[serde(default)]
    pub processed_messages: Vec<String>,
    /// Latest suppressed run `(env_id, thread_id) -> (run_id, suppressed_ms)` for threads whose
    /// completion emitted Hub custom events with `keep_thread_row == false`.
    #[serde(default)]
    pub suppressed_runs: Vec<SuppressedThreadRun>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuppressedThreadRun {
    pub env_id: String,
    pub thread_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub happened_ms: i64,
}

/// One `` ```r3-hub `` fenced block found in a thread reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundHubEventBlock {
    pub closed: bool,
    pub events: Result<Vec<CustomEventInput>, String>,
}

/// Whether a fence's info string is for Hub events: `r3-hub` or `r3-hub json`.
pub fn is_hub_event_info(info: &str) -> bool {
    info.split_whitespace().next() == Some("r3-hub")
}

/// Cheap substring pre-check before splitting markdown fences.
pub fn mentions_hub_event(text: &str) -> bool {
    text.contains("r3-hub")
}

/// Extracts every `` ```r3-hub `` fenced block from `text` in order.
pub fn find_hub_event_blocks(text: &str) -> Vec<FoundHubEventBlock> {
    if !mentions_hub_event(text) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for seg in split_markdown_fences(text) {
        let MarkdownSegment::CodeBlock {
            info, code, closed, ..
        } = seg
        else {
            continue;
        };
        if !is_hub_event_info(&info) {
            continue;
        }
        let events = if closed {
            parse_json_events(&code)
        } else {
            Ok(Vec::new())
        };
        out.push(FoundHubEventBlock { closed, events });
    }
    out
}

fn clean_single_line(raw: &str, max_chars: usize) -> Option<String> {
    let visible: String = raw
        .chars()
        .filter(|&ch| ch.is_whitespace() || !is_unsafe_display_char(ch))
        .collect();
    let line = truncate_title_seed(&visible, max_chars);
    (!line.is_empty()).then_some(line)
}

fn clean_multiline(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    for ch in raw.chars() {
        if is_unsafe_display_char(ch) {
            continue;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= max_chars {
        Some(trimmed.to_owned())
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
}

/// The source an event counts as: the one it names, or else what it is about.
pub fn source_of(input: &CustomEventInput) -> String {
    input.source.clone().unwrap_or_else(|| {
        if input.pr.is_some() { "github".to_owned() } else { "custom".to_owned() }
    })
}

/// A source's name as Hub shows it.
pub fn source_label(source: &str) -> String {
    match source.trim().to_ascii_lowercase().as_str() {
        "" | "custom" => "Custom".to_owned(),
        "github" | "gh" => "GitHub".to_owned(),
        "gitlab" => "GitLab".to_owned(),
        "ci" => "CI".to_owned(),
        "you" => "You".to_owned(),
        _ => {
            let mut chars = source.trim().chars();
            chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// What the user wrote after `/hub`, as an event. It is pushed right here, without an agent.
pub fn local_event(title: &str) -> Option<CustomEventInput> {
    Some(CustomEventInput {
        source: Some("you".to_owned()),
        title: Some(clean_single_line(title, MAX_TITLE_CHARS)?),
        ..CustomEventInput::default()
    })
}

/// `word` as one word of a shell command.
pub fn shell_word(word: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@');
    if !word.is_empty() && word.bytes().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// The `r3 hub` command that pushes, resolves or dismisses `input`.
pub fn cli_command(input: &CustomEventInput) -> String {
    let mut words = vec!["r3".to_owned(), "hub".to_owned()];
    let mut flag = |name: &str, value: Option<&str>| {
        if let Some(value) = value {
            words.push(name.to_owned());
            words.push(shell_word(value));
        }
    };
    match input.action {
        CustomEventAction::Upsert => {
            flag("--key", input.key.as_deref());
            flag("--level", Some(input.level.name()));
            flag("--source", input.source.as_deref());
            flag("--badge", input.badge.as_deref());
            flag("--title", input.title.as_deref());
            flag("--summary", input.summary.as_deref());
            flag("--repo", input.repo.as_deref());
            flag("--pr", input.pr.map(|n| n.to_string()).as_deref());
            flag("--url", input.url.as_deref());
            flag("--prompt", input.prompt.as_deref());
            flag("--thread", input.thread_id.as_deref());
            flag("--env", input.env_id.as_deref());
            words.insert(2, "push".to_owned());
            if input.notify == Some(false) {
                words.push("--no-notify".to_owned());
            }
        }
        action => {
            flag("--env", input.env_id.as_deref());
            flag("--title", input.title.as_deref());
            flag("--summary", input.summary.as_deref());
            let verb = if action == CustomEventAction::Resolve { "resolve" } else { "dismiss" };
            words.insert(2, verb.to_owned());
            words.insert(3, shell_word(input.key.as_deref().unwrap_or_default()));
        }
    }
    words.join(" ")
}

/// Validates that `raw` is a clean `http://` or `https://` URL with a host.
pub fn validate_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_CHARS {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control() || is_unsafe_display_char(c)) {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    parsed.host_str().filter(|h| !h.is_empty())?;
    let encoded = parsed.to_string();
    if encoded.len() > MAX_URL_CHARS {
        return None;
    }
    Some(encoded)
}

/// Extracts `(owner/repo, pr_number)` from a GitHub/forge PR URL such as
/// `https://github.com/acme/api/pull/412`.
pub fn parse_github_pr_url(raw_url: &str) -> Option<(String, u64)> {
    let parsed = url::Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let segs: Vec<&str> = parsed.path_segments()?.collect();
    if segs.len() < 4 {
        return None;
    }
    let owner = segs[0].trim();
    let repo = segs[1].trim();
    let kind = segs[2].trim();
    let num_str = segs[3].trim();
    if owner.is_empty() || repo.is_empty() || !matches!(kind, "pull" | "pulls") {
        return None;
    }
    let num: u64 = num_str.parse().ok().filter(|&n| n > 0)?;
    Some((clean_single_line(&format!("{owner}/{repo}"), MAX_REPO_CHARS)?, num))
}

/// Parses `"412"`, `"#412"`, or `"acme/api#412"` into `(optional_repo, number)`.
pub fn parse_pr_spec(raw: &str) -> Option<(Option<String>, u64)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((repo, num)) = parse_github_pr_url(trimmed) {
        return Some((Some(repo), num));
    }
    if let Some((repo_part, num_part)) = trimmed.split_once('#') {
        let num = num_part.trim().parse::<u64>().ok().filter(|&n| n > 0)?;
        let repo = clean_single_line(repo_part, MAX_REPO_CHARS);
        return Some((repo, num));
    }
    let num = trimmed.parse::<u64>().ok().filter(|&n| n > 0)?;
    Some((None, num))
}

fn str_field<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
}

fn bool_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_bool))
}

fn parse_one_value(value: &Value) -> Result<CustomEventInput, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "each Hub event must be a JSON object".to_owned())?;

    let action = match str_field(obj, &["action"]) {
        Some(raw) => CustomEventAction::parse(raw)?,
        None => CustomEventAction::Upsert,
    };
    let level = match str_field(obj, &["level", "severity"]) {
        Some(raw) => CustomEventLevel::parse(raw)?,
        None => CustomEventLevel::Unread,
    };
    let key = str_field(obj, &["key", "dedup_key", "dedupKey", "id"])
        .and_then(|s| clean_single_line(s, MAX_KEY_CHARS));
    let source = str_field(obj, &["source", "from"])
        .and_then(|s| clean_single_line(s, MAX_SOURCE_CHARS));
    let title = str_field(obj, &["title", "headline"])
        .and_then(|s| clean_single_line(s, MAX_TITLE_CHARS));
    let summary = str_field(obj, &["summary", "body", "detail", "message"])
        .and_then(|s| clean_single_line(s, MAX_SUMMARY_CHARS));
    let badge = str_field(obj, &["badge", "tag", "status"])
        .and_then(|s| clean_single_line(s, MAX_BADGE_CHARS));
    let mut repo = str_field(obj, &["repo", "repository", "project"])
        .and_then(|s| clean_single_line(s, MAX_REPO_CHARS));

    let mut pr: Option<u64> = None;
    if let Some(pr_val) = obj.get("pr").or_else(|| obj.get("pr_number")).or_else(|| obj.get("prNumber")) {
        match pr_val {
            Value::Number(n) => {
                let num = n
                    .as_u64()
                    .filter(|&v| v > 0)
                    .ok_or_else(|| "pr must be a positive integer".to_owned())?;
                pr = Some(num);
            }
            Value::String(s) => {
                let (spec_repo, num) = parse_pr_spec(s)
                    .ok_or_else(|| format!("invalid pr \"{s}\" (expected number or owner/repo#N)"))?;
                pr = Some(num);
                if repo.is_none() {
                    repo = spec_repo;
                }
            }
            Value::Null => {}
            _ => return Err("pr must be a number or \"owner/repo#N\"".to_owned()),
        }
    }

    let url = match str_field(obj, &["url", "href", "link"]) {
        Some(raw) if !raw.trim().is_empty() => Some(
            validate_http_url(raw)
                .ok_or_else(|| format!("url must be a valid http:// or https:// address: \"{raw}\""))?,
        ),
        _ => None,
    };

    if let Some(ref valid_url) = url
        && (pr.is_none() || repo.is_none())
        && let Some((url_repo, url_pr)) = parse_github_pr_url(valid_url)
    {
        if repo.is_none() {
            repo = Some(url_repo);
        }
        if pr.is_none() {
            pr = Some(url_pr);
        }
    }

    let prompt = str_field(obj, &["prompt"]).and_then(|s| clean_multiline(s, MAX_PROMPT_CHARS));
    let env_id = str_field(obj, &["env_id", "envId", "env"])
        .and_then(|s| clean_single_line(s, MAX_ID_CHARS));
    let thread_id = str_field(obj, &["thread_id", "threadId", "thread"])
        .and_then(|s| clean_single_line(s, MAX_ID_CHARS));
    let keep_thread_row = bool_field(obj, &["keep_thread_row", "keepThreadRow"])
        .or_else(|| bool_field(obj, &["suppress_thread", "suppressThread"]).map(|s| !s));
    let notify = bool_field(obj, &["notify"]);
    let happened_ms = obj
        .get("happened_ms")
        .or_else(|| obj.get("happenedMs"))
        .or_else(|| obj.get("timestamp_ms"))
        .and_then(Value::as_i64)
        .filter(|&ms| ms > 0);

    let input = CustomEventInput {
        action,
        key,
        source,
        title,
        summary,
        badge,
        repo,
        pr,
        url,
        prompt,
        level,
        env_id,
        thread_id,
        keep_thread_row,
        notify,
        happened_ms,
    };
    validate_input(&input)?;
    Ok(input)
}

pub fn validate_input(input: &CustomEventInput) -> Result<(), String> {
    match input.action {
        CustomEventAction::Upsert => {
            if input.title.as_deref().is_none_or(|t| t.trim().is_empty()) {
                return Err("Hub event requires a non-empty \"title\"".to_owned());
            }
        }
        CustomEventAction::Resolve | CustomEventAction::Dismiss => {
            if input.key.as_deref().is_none_or(|k| k.trim().is_empty()) {
                return Err(format!(
                    "{:?} action requires a non-empty \"key\"",
                    input.action
                ));
            }
        }
    }
    Ok(())
}

/// Parses a JSON object, JSON array of objects, or newline-delimited JSON objects (JSONL).
pub fn parse_json_events(raw: &str) -> Result<Vec<CustomEventInput>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty Hub event payload".to_owned());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return match value {
            Value::Array(items) => {
                if items.is_empty() {
                    return Err("Hub event array is empty".to_owned());
                }
                if items.len() > MAX_EVENTS_PER_PAYLOAD {
                    return Err(format!(
                        "too many events in one payload (max {MAX_EVENTS_PER_PAYLOAD})"
                    ));
                }
                items.iter().map(parse_one_value).collect()
            }
            Value::Object(_) => Ok(vec![parse_one_value(&value)?]),
            _ => Err("Hub event payload must be a JSON object or array".to_owned()),
        };
    }

    // Fallback: JSONL (one JSON object per non-empty line).
    let mut events = Vec::new();
    for (idx, line) in trimmed.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if events.len() >= MAX_EVENTS_PER_PAYLOAD {
            return Err(format!(
                "too many events in one payload (max {MAX_EVENTS_PER_PAYLOAD})"
            ));
        }
        let val: Value = serde_json::from_str(line)
            .map_err(|e| format!("line {}: invalid JSON: {e}", idx + 1))?;
        events.push(parse_one_value(&val)?);
    }
    if events.is_empty() {
        return Err("no valid Hub events found in JSON payload".to_owned());
    }
    Ok(events)
}

/// Parses either raw JSON/JSONL or text containing `` ```r3-hub `` fenced blocks.
pub fn parse_payload(raw: &str) -> Result<Vec<CustomEventInput>, String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return parse_json_events(trimmed);
    }
    let blocks = find_hub_event_blocks(raw);
    if !blocks.is_empty() {
        let mut out = Vec::new();
        for block in blocks {
            if !block.closed {
                return Err("an ```r3-hub block was never closed".to_owned());
            }
            let evs = block.events?;
            if out.len() + evs.len() > MAX_EVENTS_PER_PAYLOAD {
                return Err(format!(
                    "too many events in one payload (max {MAX_EVENTS_PER_PAYLOAD})"
                ));
            }
            out.extend(evs);
        }
        return Ok(out);
    }
    parse_json_events(trimmed)
}

pub fn default_inbox_dir() -> Option<PathBuf> {
    app_file_path(HUB_INBOX_DIR)
}

pub fn default_events_file() -> Option<PathBuf> {
    app_file_path(HUB_EVENTS_FILE)
}

fn now_epoch_ms_and_sub_ms_ns() -> (u128, u32) {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_millis(), d.subsec_nanos() % 1_000_000))
        .unwrap_or((0, 0))
}

static SPOOL_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes one spool file into `inbox_dir` for the running (or next) `r3` instance.
pub fn enqueue_to_inbox(inbox_dir: &Path, inputs: &[CustomEventInput]) -> Result<PathBuf, String> {
    if inputs.is_empty() {
        return Err("no Hub events to enqueue".to_owned());
    }
    if inputs.len() > MAX_EVENTS_PER_PAYLOAD {
        return Err(format!(
            "too many events in one push (max {MAX_EVENTS_PER_PAYLOAD})"
        ));
    }
    for input in inputs {
        validate_input(input)?;
    }
    let (ts_ms, sub_ms_ns) = now_epoch_ms_and_sub_ms_ns();
    let seq = SPOOL_SEQ.fetch_add(1, Ordering::Relaxed);
    // Keep the 16-digit epoch-ms prefix for compatibility with existing spool files, and add
    // sub-millisecond nanoseconds + a monotonic counter so rapid back-to-back pushes drain FIFO.
    let file_name = format!("{ts_ms:016}-{sub_ms_ns:06}-{seq:08}-{}.json", Uuid::new_v4());
    let target = inbox_dir.join(file_name);
    let bytes = serde_json::to_vec(inputs).map_err(|e| format!("failed to encode events: {e}"))?;
    write_private_atomic(&target, &bytes)
        .map_err(|e| format!("failed to write {}: {e}", target.display()))?;
    Ok(target)
}

/// Lists sorted pending `.json` spool files in `inbox_dir` (ignoring hidden/temp files).
fn sorted_spool_files(inbox_dir: &Path) -> Vec<PathBuf> {
    if !fs::symlink_metadata(inbox_dir).is_ok_and(|m| m.file_type().is_dir()) {
        return Vec::new();
    }
    let Ok(rd) = fs::read_dir(inbox_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| !name.starts_with('.') && name.ends_with(".json"))
        })
        .collect();
    files.sort();
    files
}

/// Drains up to `MAX_SPOOL_FILES_PER_DRAIN` spooled files from `inbox_dir` in chronological order,
/// returning all valid `CustomEventInput` items and removing consumed (or corrupted) spool files.
pub fn drain_inbox(inbox_dir: &Path) -> Vec<CustomEventInput> {
    let files = sorted_spool_files(inbox_dir);
    let mut out = Vec::new();
    for path in files.into_iter().take(MAX_SPOOL_FILES_PER_DRAIN) {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        if meta.len() > MAX_SPOOL_FILE_BYTES {
            let _ = fs::remove_file(&path);
            continue;
        }
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Darwin open(2) flags in case the entry changed after the check.
            const O_NOFOLLOW: i32 = 0x100;
            const O_NONBLOCK: i32 = 0x4;
            options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
        }
        let Ok(file) = options.open(&path) else {
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if !file.metadata().is_ok_and(|m| (m.dev(), m.ino()) == (meta.dev(), meta.ino())) {
                continue;
            }
        }
        let mut raw = String::new();
        let read = file.take(MAX_SPOOL_FILE_BYTES + 1).read_to_string(&mut raw);
        let _ = fs::remove_file(&path);
        if read.is_ok()
            && raw.len() as u64 <= MAX_SPOOL_FILE_BYTES
            && let Ok(events) = parse_payload(&raw)
        {
            out.extend(events);
        }
    }
    out
}

/// Background directory watcher for `hub-inbox/` (mirrors `Custom::watch` without external crates).
pub struct HubInboxWatcher {
    inbox_dir: PathBuf,
    rx: Option<Receiver<()>>,
    initial_pending: bool,
}

impl HubInboxWatcher {
    pub fn new(inbox_dir: PathBuf) -> Self {
        Self {
            inbox_dir,
            rx: None,
            initial_pending: true,
        }
    }

    pub fn start(&mut self, waker: Waker) {
        if self.rx.is_some() {
            return;
        }
        let dir = self.inbox_dir.clone();
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let spawned = std::thread::Builder::new()
            .name("r3-hub-inbox-watch".to_owned())
            .spawn(move || {
                let mut last_seen: Vec<PathBuf> = Vec::new();
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    let now = sorted_spool_files(&dir);
                    if !now.is_empty() && now != last_seen {
                        last_seen = now;
                        if tx.send(()).is_err() {
                            return;
                        }
                        waker();
                    } else if now.is_empty() && !last_seen.is_empty() {
                        last_seen.clear();
                    }
                }
            });
        if let Err(e) = spawned {
            eprintln!("[r3] not watching Hub event inbox: {e}");
        }
    }

    /// Drains any newly arrived spool files if woken (or on the first poll after launch).
    pub fn take_incoming(&mut self) -> Vec<CustomEventInput> {
        let woken = self
            .rx
            .as_ref()
            .is_some_and(|rx| rx.try_iter().count() > 0);
        if !woken && !self.initial_pending {
            return Vec::new();
        }
        self.initial_pending = false;
        drain_inbox(&self.inbox_dir)
    }
}

/// Stable FNV-1a fingerprint of a custom event's semantic content for preview-vs-timeline dedup.
pub fn content_fingerprint(input: &CustomEventInput) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        *h ^= 0xff;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    feed(&mut h, &[input.action as u8, input.level as u8]);
    if let Some(k) = &input.key {
        feed(&mut h, k.as_bytes());
    }
    if let Some(s) = &input.source {
        feed(&mut h, s.as_bytes());
    }
    if let Some(t) = &input.title {
        feed(&mut h, t.as_bytes());
    }
    if let Some(s) = &input.summary {
        feed(&mut h, s.as_bytes());
    }
    if let Some(r) = &input.repo {
        feed(&mut h, r.as_bytes());
    }
    if let Some(pr) = input.pr {
        feed(&mut h, &pr.to_le_bytes());
    }
    if let Some(u) = &input.url {
        feed(&mut h, u.as_bytes());
    }
    h
}

pub mod cli {
    use super::*;

    const HELP: &str = "\
Usage: r3 hub <command>

  push [flags] [file|-]     Push one or more custom events to Hub (alias: emit)
  resolve <key> [flags]     Mark a keyed event as resolved (moves to Hub Receipts)
  dismiss <key> [--env id]  Hide/remove a keyed event from Hub (alias: clear)
  list [--json]             List active custom Hub events
  path                      Print the Hub inbox & store paths
  guide                     Show schema & examples for automations and agents

Flags for `push`:
  --title, -t <text>        Headline shown on the Hub row (required unless JSON input)
  --summary, -s <text>      Detail line shown beneath the headline
  --key, -k <key>           Stable dedup key (e.g. gh:acme/api#412) to update in place
  --level, -l <level>       decide | unread (default) | receipt
  --source <name>           Source tag (e.g. github, ci, monitor)
  --badge <text>            Short status badge pill (e.g. \"Review\", \"CI failed\")
  --repo <owner/repo>       Repository/project label (also used for By repo grouping)
  --pr <N|owner/repo#N>     GitHub PR number (click opens native PR sheet in Hub)
  --url <https://...>       HTTP(S) link opened on click or from the hover dock
  --prompt <text>           Preset prompt for launching a new work thread from the row
  --thread <id>             Originating T3 thread ID (click/hover can peek the thread)
  --env <id>                Scope the CLI event to a server. Use the same ID to resolve or dismiss.
  --keep-thread-row         Keep the originating thread's own row in Hub alongside events
  --no-notify               Do not post a macOS desktop alert for decide events

If --title is omitted, `push` reads JSON (object, array, JSONL, or ```r3-hub blocks)
from [file] or stdin.
";

    pub const GUIDE: &str = r##"# Pushing Custom Events to r3 Hub

Any thread, scheduled automation, or local script can push structured events into the r3 Hub feed at 0 Hub LLM tokens.

## Option 1: Reply block in any thread (works on local & remote servers)

Include one or more fenced `r3-hub` blocks in your assistant reply (a single object or a JSON array of objects):

```r3-hub
{
  "key": "gh:acme/api#412",
  "level": "decide",
  "source": "github",
  "badge": "Review",
  "title": "PR #412: Review requested by @alice",
  "summary": "Touches auth middleware · CI green",
  "repo": "acme/api",
  "pr": 412,
  "url": "https://github.com/acme/api/pull/412",
  "prompt": "Review acme/api#412 and check the auth middleware edge cases."
}
```

To resolve an earlier keyed event once handled (moves it to Hub Receipts):

```r3-hub
{ "action": "resolve", "key": "gh:acme/api#412", "summary": "Merged" }
```

To dismiss/hide an earlier keyed event:

```r3-hub
{ "action": "dismiss", "key": "gh:acme/api#412" }
```

By default, a thread turn that emits `r3-hub` events suppresses its own generic "Thread finished" row so Hub only shows the event cards (each still linked back to your thread). Pass `"keep_thread_row": true` to keep both.

## Option 2: Local CLI (`r3 hub push`, works from shell scripts, cron, or gate_scripts)

```bash
r3 hub push \
  --key "gh:acme/api#412" \
  --level decide \
  --source github \
  --badge "Review" \
  --title "PR #412: Review requested by @alice" \
  --summary "Touches auth middleware · CI green" \
  --pr "acme/api#412" \
  --url "https://github.com/acme/api/pull/412"

r3 hub resolve "gh:acme/api#412" --summary "Merged"
r3 hub dismiss "gh:acme/api#412"
```

Or pipe JSON/JSONL to stdin:

```bash
echo '{"key":"ci:main","level":"decide","source":"ci","title":"Main build failed"}' | r3 hub push
```

## Fields

- `action`: `"upsert"` (default) | `"resolve"` | `"dismiss"`
- `key`: optional stable key for updates within one server. Thread replies and CLI events have separate keys.
- `env_id`: optional server ID for CLI events. Unscoped events are shared only with a local Home Hub.
- Thread replies always use the server, thread, and timestamp of the message.
- `level`: `"decide"` (highlighted + optional desktop alert) | `"unread"` (default) | `"receipt"` (quiet drawer)
- `source`: short label (`"github"`, `"ci"`, `"monitor"`, etc.; inferred as `"github"` when `pr` is set)
- `title`: headline (required for `upsert`, max 200 chars)
- `summary`: optional detail line (max 400 chars)
- `badge`: optional short pill (max 32 chars)
- `repo`: optional repository/project name (used for Hub's `By repo` grouping)
- `pr`: optional PR number (`412` or `"owner/repo#412"`; also auto-inferred from a GitHub PR `url`)
- `url`: optional `http://` or `https://` URL
- `prompt`: optional preset prompt for 1-click `+ New work` from the event row
- `keep_thread_row`: optional boolean (`false` by default for thread-emitted events)
"##;

    pub fn run(args: &[String]) -> i32 {
        let (Some(events_path), Some(inbox_dir)) = (default_events_file(), default_inbox_dir())
        else {
            eprintln!("r3 has no data folder configured for Hub events.");
            return 1;
        };
        let read = |path: Option<&String>| -> Result<String, String> {
            match path.map(String::as_str) {
                None | Some("-") => {
                    let mut words = String::new();
                    std::io::stdin()
                        .read_to_string(&mut words)
                        .map_err(|e| e.to_string())?;
                    Ok(words)
                }
                Some(path) => fs::read_to_string(path).map_err(|e| format!("{path}: {e}")),
            }
        };
        match command(&events_path, &inbox_dir, args, read) {
            Ok(out) => {
                print!("{out}");
                0
            }
            Err(errors) => {
                for err in errors {
                    eprintln!("{err}");
                }
                1
            }
        }
    }

    pub fn command(
        events_path: &Path,
        inbox_dir: &Path,
        args: &[String],
        read: impl Fn(Option<&String>) -> Result<String, String>,
    ) -> Result<String, Vec<String>> {
        let one = |e: String| vec![e];
        match args.first().map(String::as_str) {
            Some("guide") => Ok(GUIDE.to_owned()),
            Some("path") => Ok(format!(
                "inbox: {}\nstore: {}\n",
                inbox_dir.display(),
                events_path.display()
            )),
            Some("push" | "emit") => {
                let inputs = parse_push_args(&args[1..], read).map_err(one)?;
                enqueue_to_inbox(inbox_dir, &inputs).map_err(one)?;
                let n = inputs.len();
                Ok(format!(
                    "Queued {} Hub {}.\n",
                    n,
                    if n == 1 { "event" } else { "events" }
                ))
            }
            Some("resolve") => {
                let input = parse_key_action_args(CustomEventAction::Resolve, &args[1..])
                    .map_err(one)?;
                enqueue_to_inbox(inbox_dir, &[input]).map_err(one)?;
                Ok("Queued Hub event resolve.\n".to_owned())
            }
            Some("dismiss" | "clear") => {
                let input = parse_key_action_args(CustomEventAction::Dismiss, &args[1..])
                    .map_err(one)?;
                enqueue_to_inbox(inbox_dir, &[input]).map_err(one)?;
                Ok("Queued Hub event dismiss.\n".to_owned())
            }
            Some("list") => {
                let as_json = args[1..].iter().any(|a| a == "--json");
                let persisted = load_json_from::<PersistedHubEvents>(events_path).unwrap_or_default();
                let active: Vec<&HubCustomEvent> = persisted
                    .events
                    .iter()
                    .filter(|e| e.is_active())
                    .collect();
                if as_json {
                    let s = serde_json::to_string_pretty(&active)
                        .map_err(|e| one(e.to_string()))?;
                    return Ok(format!("{s}\n"));
                }
                if active.is_empty() {
                    let pending = sorted_spool_files(inbox_dir).len();
                    return Ok(if pending > 0 {
                        format!(
                            "No active custom Hub events ({pending} pending in inbox; will load when r3 runs).\n"
                        )
                    } else {
                        "No active custom Hub events.\n".to_owned()
                    });
                }
                let mut out = String::new();
                for ev in active {
                    let state = if ev.is_receipt() {
                        "receipt"
                    } else if ev.level == CustomEventLevel::Decide {
                        "decide"
                    } else if ev.read {
                        "read"
                    } else {
                        "unread"
                    };
                    let key_part = ev
                        .key
                        .as_deref()
                        .map(|k| format!(" [{k}]"))
                        .unwrap_or_default();
                    let scope_part = match (ev.provenance, ev.env_id.as_deref()) {
                        (HubEventProvenance::Local, Some(env)) => format!(" (local env={env})"),
                        (HubEventProvenance::Local, None) => " (local)".to_owned(),
                        (HubEventProvenance::Thread, Some(env)) => format!(" (thread env={env})"),
                        (HubEventProvenance::Thread, None) => " (thread)".to_owned(),
                        (HubEventProvenance::Unverified, Some(env)) => {
                            format!(" (legacy env={env})")
                        }
                        (HubEventProvenance::Unverified, None) => " (legacy)".to_owned(),
                    };
                    let src = if ev.source.is_empty() {
                        "custom"
                    } else {
                        ev.source.as_str()
                    };
                    out.push_str(&format!(
                        "[{state}] ({src}) {}{key_part}{scope_part}\n",
                        ev.title
                    ));
                }
                Ok(out)
            }
            Some("help" | "--help" | "-h") => Ok(HELP.to_owned()),
            None => Err(one(HELP.to_owned())),
            Some(other) => Err(vec![
                format!("r3 hub has no command \"{other}\"."),
                HELP.to_owned(),
            ]),
        }
    }

    fn parse_key_action_args(
        action: CustomEventAction,
        args: &[String],
    ) -> Result<CustomEventInput, String> {
        let mut key: Option<String> = None;
        let mut env_id = None;
        let mut title: Option<String> = None;
        let mut summary: Option<String> = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--key" | "-k" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --key")?;
                    key = clean_single_line(val, MAX_KEY_CHARS);
                }
                "--env" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --env")?;
                    env_id = clean_single_line(val, MAX_ID_CHARS);
                }
                "--title" | "-t" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --title")?;
                    title = clean_single_line(val, MAX_TITLE_CHARS);
                }
                "--summary" | "-s" | "--body" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --summary")?;
                    summary = clean_single_line(val, MAX_SUMMARY_CHARS);
                }
                other if other.starts_with('-') => {
                    return Err(format!("unknown flag \"{other}\""));
                }
                positional if key.is_none() => {
                    key = clean_single_line(positional, MAX_KEY_CHARS);
                }
                extra => return Err(format!("unexpected argument \"{extra}\"")),
            }
            i += 1;
        }
        let input = CustomEventInput {
            action,
            key,
            env_id,
            title,
            summary,
            ..CustomEventInput::default()
        };
        validate_input(&input)?;
        Ok(input)
    }

    fn parse_push_args(
        args: &[String],
        read: impl Fn(Option<&String>) -> Result<String, String>,
    ) -> Result<Vec<CustomEventInput>, String> {
        let mut input = CustomEventInput::default();
        let mut has_flags = false;
        let mut file_arg: Option<String> = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--title" | "-t" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --title")?;
                    input.title = clean_single_line(val, MAX_TITLE_CHARS);
                    has_flags = true;
                }
                "--summary" | "-s" | "--body" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --summary")?;
                    input.summary = clean_single_line(val, MAX_SUMMARY_CHARS);
                    has_flags = true;
                }
                "--key" | "-k" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --key")?;
                    input.key = clean_single_line(val, MAX_KEY_CHARS);
                    has_flags = true;
                }
                "--level" | "-l" | "--severity" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --level")?;
                    input.level = CustomEventLevel::parse(val)?;
                    has_flags = true;
                }
                "--action" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --action")?;
                    input.action = CustomEventAction::parse(val)?;
                    has_flags = true;
                }
                "--source" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --source")?;
                    input.source = clean_single_line(val, MAX_SOURCE_CHARS);
                    has_flags = true;
                }
                "--badge" | "--tag" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --badge")?;
                    input.badge = clean_single_line(val, MAX_BADGE_CHARS);
                    has_flags = true;
                }
                "--repo" | "--repository" | "--project" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --repo")?;
                    input.repo = clean_single_line(val, MAX_REPO_CHARS);
                    has_flags = true;
                }
                "--pr" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --pr")?;
                    let (spec_repo, num) = parse_pr_spec(val).ok_or_else(|| {
                        format!("invalid --pr \"{val}\" (expected number or owner/repo#N)")
                    })?;
                    input.pr = Some(num);
                    if input.repo.is_none() {
                        input.repo = spec_repo;
                    }
                    has_flags = true;
                }
                "--url" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --url")?;
                    let valid = validate_http_url(val).ok_or_else(|| {
                        format!("--url must be a valid http:// or https:// address: \"{val}\"")
                    })?;
                    if let Some((url_repo, url_pr)) = parse_github_pr_url(&valid) {
                        if input.repo.is_none() {
                            input.repo = Some(url_repo);
                        }
                        if input.pr.is_none() {
                            input.pr = Some(url_pr);
                        }
                    }
                    input.url = Some(valid);
                    has_flags = true;
                }
                "--prompt" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --prompt")?;
                    input.prompt = clean_multiline(val, MAX_PROMPT_CHARS);
                    has_flags = true;
                }
                "--thread" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --thread")?;
                    input.thread_id = clean_single_line(val, MAX_ID_CHARS);
                    has_flags = true;
                }
                "--env" => {
                    i += 1;
                    let val = args.get(i).ok_or("missing value for --env")?;
                    input.env_id = clean_single_line(val, MAX_ID_CHARS);
                    has_flags = true;
                }
                "--keep-thread-row" => {
                    input.keep_thread_row = Some(true);
                    has_flags = true;
                }
                "--no-notify" => {
                    input.notify = Some(false);
                    has_flags = true;
                }
                "-" if file_arg.is_none() => {
                    file_arg = Some("-".to_owned());
                }
                other if other.starts_with('-') => {
                    return Err(format!("unknown flag \"{other}\""));
                }
                path if file_arg.is_none() => {
                    file_arg = Some(path.to_owned());
                }
                extra => return Err(format!("unexpected argument \"{extra}\"")),
            }
            i += 1;
        }

        if has_flags && file_arg.is_some() {
            return Err("cannot mix event flags with a file/stdin argument".to_owned());
        }
        if has_flags {
            validate_input(&input)?;
            return Ok(vec![input]);
        }
        let raw = read(file_arg.as_ref())?;
        parse_payload(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_r3_hub_single_array_and_ignores_quoted() {
        let reply = r#"
Found 2 PR updates:

```r3-hub
{
  "key": "gh:acme/api#412",
  "level": "decide",
  "source": "github",
  "badge": "Review",
  "title": "PR #412: Review requested",
  "summary": "CI green",
  "url": "https://github.com/acme/api/pull/412"
}
```

````md
```r3-hub
{"title": "quoted example must be ignored"}
```
````

```r3-hub json
[
  {"action": "resolve", "key": "gh:acme/api#400", "summary": "Merged"},
  {"title": "Deploy healthy", "level": "receipt", "source": "ci"}
]
```
"#;
        let blocks = find_hub_event_blocks(reply);
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].closed && blocks[1].closed);
        let first = blocks[0].events.as_ref().expect("block 0");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].key.as_deref(), Some("gh:acme/api#412"));
        assert_eq!(first[0].level, CustomEventLevel::Decide);
        assert_eq!(first[0].repo.as_deref(), Some("acme/api"));
        assert_eq!(first[0].pr, Some(412));

        let second = blocks[1].events.as_ref().expect("block 1");
        assert_eq!(second.len(), 2);
        assert_eq!(second[0].action, CustomEventAction::Resolve);
        assert_eq!(second[1].level, CustomEventLevel::Receipt);
    }

    #[test]
    fn rejects_non_http_urls_and_unclosed_blocks() {
        assert!(
            parse_json_events(r#"{"title":"Bad","url":"javascript:alert(1)"}"#).is_err()
        );
        assert!(
            parse_json_events(r#"{"title":"Bad","url":"file:///etc/passwd"}"#).is_err()
        );
        let unclosed = find_hub_event_blocks("```r3-hub\n{\"title\":\"Half\"");
        assert_eq!(unclosed.len(), 1);
        assert!(!unclosed[0].closed);
    }

    #[test]
    fn inbox_arrays_obey_payload_limits_and_clean_unsafe_text() {
        let inbox = std::env::temp_dir().join(format!("r3-hub-array-{}", Uuid::new_v4()));
        fs::create_dir(&inbox).unwrap();
        let raw = serde_json::json!([{
            "title": "  build\n\u{202e} status\u{0007}  ",
            "summary": "x".repeat(MAX_SUMMARY_CHARS + 100),
            "source": "ci\u{2067}",
            "badge": "a".repeat(MAX_BADGE_CHARS + 1),
            "prompt": "  inspect\u{200f}\nlogs\u{0000} ",
            "url": "https://EXAMPLE.org/ci"
        }]).to_string();
        fs::write(inbox.join("01.json"), &raw).unwrap();
        fs::write(inbox.join("02.json"), r#"[{"title":"bad","url":"file:///tmp/private"}]"#).unwrap();
        let many = vec![serde_json::json!({"title": "extra"}); MAX_EVENTS_PER_PAYLOAD + 1];
        fs::write(inbox.join("03.json"), serde_json::to_vec(&many).unwrap()).unwrap();

        let events = drain_inbox(&inbox);
        assert_eq!(events, parse_payload(&raw).unwrap());
        let [event] = events.as_slice() else { panic!("one valid event") };
        assert_eq!(event.title.as_deref(), Some("build status"));
        assert_eq!(event.source.as_deref(), Some("ci"));
        assert_eq!(event.prompt.as_deref(), Some("inspect\nlogs"));
        assert_eq!(event.summary.as_ref().unwrap().chars().count(), MAX_SUMMARY_CHARS);
        assert_eq!(event.badge.as_ref().unwrap().chars().count(), MAX_BADGE_CHARS);
        assert_eq!(event.url.as_deref(), Some("https://example.org/ci"));
        assert!(sorted_spool_files(&inbox).is_empty());
        fs::remove_dir_all(inbox).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn inbox_skips_symlinks_and_directories_without_starving_real_files() {
        let dir = std::env::temp_dir().join(format!("r3-hub-link-{}", Uuid::new_v4()));
        let inbox = dir.join("inbox");
        fs::create_dir_all(inbox.join("directory.json")).unwrap();
        let target = dir.join("outside.json");
        let secret = r#"{"title":"outside"}"#;
        fs::write(&target, secret).unwrap();
        for i in 0..MAX_SPOOL_FILES_PER_DRAIN {
            std::os::unix::fs::symlink(&target, inbox.join(format!("{i}.json"))).unwrap();
        }
        fs::write(inbox.join("valid.json"), r#"{"title":"inside"}"#).unwrap();
        let events = drain_inbox(&inbox);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].title.as_deref(), Some("inside"));
        assert_eq!(fs::read_to_string(&target).unwrap(), secret);
        assert!(inbox.join("0.json").is_symlink());
        assert!(inbox.join("directory.json").is_dir());
        let linked_dir = dir.join("linked-inbox");
        std::os::unix::fs::symlink(&dir, &linked_dir).unwrap();
        assert!(drain_inbox(&linked_dir).is_empty());
        assert!(target.is_file());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn legacy_event_migration_only_trusts_unambiguous_local_records() {
        let mut legacy = serde_json::json!({
            "id": "old", "title": "Update", "happened_ms": 1234, "env_id": "server"
        });
        let restore = |value| {
            let mut event = serde_json::from_value::<HubCustomEvent>(value).unwrap();
            event.restore_metadata(1000);
            event
        };
        assert_eq!(restore(legacy.clone()).provenance, HubEventProvenance::Local);
        legacy["thread_id"] = "worker".into();
        let preview = restore(legacy.clone());
        assert_eq!(preview.provenance, HubEventProvenance::Unverified);
        assert_eq!(preview.happened_ms, 1000);
        legacy["source_msg_id"] = "message".into();
        assert_eq!(restore(legacy).provenance, HubEventProvenance::Unverified);
    }

    #[test]
    fn cli_push_resolve_dismiss_and_spool_drain_roundtrip() {
        let dir = std::env::temp_dir().join(format!("r3-hub-cli-test-{}", Uuid::new_v4()));
        let inbox = dir.join("hub-inbox");
        let store = dir.join("hub-events.json");
        let run = |args: &[&str], stdin: &str| {
            let v: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            cli::command(&store, &inbox, &v, |_| Ok(stdin.to_owned()))
        };

        let out = run(
            &[
                "push",
                "--key",
                "gh:acme/r3#77",
                "--level",
                "decide",
                "--title",
                "Review PR #77",
                "--pr",
                "acme/r3#77",
            ],
            "",
        )
        .expect("flag push");
        assert!(out.contains("Queued 1 Hub event"));

        let out = run(
            &["push", "-"],
            "{\"title\":\"Line 1\"}\n{\"title\":\"Line 2\",\"level\":\"receipt\"}\n",
        )
        .expect("jsonl push");
        assert!(out.contains("Queued 2 Hub events"));

        run(&["resolve", "gh:acme/r3#77", "--summary", "Merged"], "").expect("resolve");
        run(&["dismiss", "gh:acme/r3#77"], "").expect("dismiss");

        let drained = drain_inbox(&inbox);
        assert_eq!(drained.len(), 5);
        assert_eq!(drained[0].repo.as_deref(), Some("acme/r3"));
        assert_eq!(drained[0].pr, Some(77));
        assert_eq!(drained[1].title.as_deref(), Some("Line 1"));
        assert_eq!(drained[2].level, CustomEventLevel::Receipt);
        assert_eq!(drained[3].action, CustomEventAction::Resolve);
        assert_eq!(drained[4].action, CustomEventAction::Dismiss);
        assert!(drain_inbox(&inbox).is_empty(), "spool drained cleanly");

        // Rapid same-millisecond enqueues must preserve strict FIFO order when drained.
        for i in 0..20 {
            let ev = CustomEventInput {
                title: Some(format!("Rapid {i}")),
                ..Default::default()
            };
            enqueue_to_inbox(&inbox, &[ev]).expect("rapid enqueue");
        }
        let rapid: Vec<String> = drain_inbox(&inbox)
            .into_iter()
            .filter_map(|e| e.title)
            .collect();
        let expected: Vec<String> = (0..20).map(|i| format!("Rapid {i}")).collect();
        assert_eq!(rapid, expected, "same-millisecond spool writes must drain in FIFO order");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_command_shown_for_an_event_pushes_that_event() {
        let events = [
            CustomEventInput {
                key: Some("gh:acme/api#412".to_owned()),
                source: Some("github".to_owned()),
                badge: Some("Review".to_owned()),
                title: Some("Don't merge $(yet); it's `red`".to_owned()),
                summary: Some("CI failed".to_owned()),
                repo: Some("acme/api".to_owned()),
                pr: Some(412),
                url: Some("https://github.com/acme/api/pull/412".to_owned()),
                level: CustomEventLevel::Decide,
                ..CustomEventInput::default()
            },
            CustomEventInput {
                action: CustomEventAction::Resolve,
                key: Some("deploy:api main".to_owned()),
                env_id: Some("work".to_owned()),
                summary: Some("Rolled back".to_owned()),
                ..CustomEventInput::default()
            },
        ];
        for event in events {
            // A shell splits it into the words that the command line gets.
            let line = format!("{} | cat", cli_command(&event)).replace("r3 hub", "printf '%s\\n'");
            let out = std::process::Command::new("sh").args(["-c", &line]).output().expect("sh runs");
            let words: Vec<String> =
                String::from_utf8(out.stdout).unwrap().lines().map(str::to_owned).collect();
            let dir = std::env::temp_dir().join(format!("r3-hub-command-{}", Uuid::new_v4()));
            cli::command(&dir.join("events.json"), &dir.join("inbox"), &words, |_| Ok(String::new()))
                .expect("the command is one that r3 hub takes");
            assert_eq!(drain_inbox(&dir.join("inbox")), [event]);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn guide_examples_all_parse_cleanly() {
        let blocks = find_hub_event_blocks(cli::GUIDE);
        assert_eq!(blocks.len(), 3);
        for b in blocks {
            assert!(b.closed);
            b.events.expect("guide example parses");
        }
    }

    #[test]
    fn validate_http_url_rejects_percent_encoded_overflow() {
        // 200 CJK chars is < 1024 raw bytes, but percent-encodes to ~1800 ASCII bytes.
        let long_cjk_path: String = "測".repeat(200);
        let raw = format!("https://example.com/{long_cjk_path}");
        assert!(raw.len() < MAX_URL_CHARS);
        assert!(
            validate_http_url(&raw).is_none(),
            "URL whose percent-encoded length exceeds MAX_URL_CHARS must be rejected up front"
        );
    }
}

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::custom::fences::strip_context;

use super::{
    QueuedRunItem, ThreadHistoryPage, ThreadProjection, line_notes_to_plain_text, lower_line_notes,
    safe_external_url,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachmentSummary {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mime_type: String,
    #[serde(default)]
    pub size_bytes: u64,
}

impl ChatAttachmentSummary {
    pub fn is_image(&self) -> bool {
        self.kind == "image" || self.mime_type.to_ascii_lowercase().starts_with("image/")
    }

    pub fn to_wire_json(&self) -> Value {
        serde_json::json!({
            "type": if self.kind == "image" { "image" } else { "file" },
            "id": self.id,
            "name": self.name,
            "mimeType": self.mime_type,
            "sizeBytes": self.size_bytes,
        })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessage {
    pub id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub creation_source: String,
    #[serde(default)]
    pub scheduled_task_id: Option<String>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub text: String,
    /// What the references in the text stand for.
    #[serde(default)]
    pub context: Option<Value>,
    #[serde(default)]
    pub attachments: Vec<ChatAttachmentSummary>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TodoStep {
    pub step: String,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
pub struct ApprovalOption {
    pub decision: String,
    pub label: String,
    pub warning: Option<String>,
    pub scope: Option<String>,
}

pub const MISSING_APPROVAL_PROMPT: &str = "Agent requested permission to proceed.";

/// Returns `true` when an `approval_request` or `user_input_request` turn item is still awaiting
/// user action (T3 Code V2 sets `"waiting"` on live request turn items, while runtime requests
/// and legacy/local items use `"pending"` or `"in_progress"`).
pub fn is_runtime_request_pending(status: &str) -> bool {
    matches!(status, "pending" | "waiting" | "in_progress")
}

fn default_question_header() -> String {
    "Question".to_owned()
}

fn deserialize_non_blank_opt<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.filter(|s| !s.trim().is_empty()))
}

fn deserialize_question_header<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_else(default_question_header))
}

fn deserialize_or_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn deserialize_bool_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(d)?.unwrap_or(true))
}

fn deserialize_user_input_options<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<UserInputOption>, D::Error> {
    Ok(Option::<Vec<Value>>::deserialize(d)?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| UserInputOption::deserialize(v).ok())
        .collect())
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct UserInputOption {
    #[serde(default)]
    pub value: Option<String>,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_non_blank_opt")]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "camelCase")]
pub struct UserInputQuestion {
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub multi_select: bool,
    #[serde(default)]
    pub min_selections: Option<usize>,
    #[serde(
        rename = "allowCustomAnswer",
        default = "super::default_true_proto",
        deserialize_with = "deserialize_bool_true"
    )]
    pub allow_custom: bool,
    #[serde(default)]
    pub initial_answer: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    pub id: String,
    #[serde(
        default = "default_question_header",
        deserialize_with = "deserialize_question_header"
    )]
    pub header: String,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub question: String,
    #[serde(default, deserialize_with = "deserialize_user_input_options")]
    pub options: Vec<UserInputOption>,
}

/// One input of a multi-value `secret_request` card (`OrchestrationV2SecretRequestField`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct SecretRequestField {
    pub name: String,
    pub label: String,
    pub placeholder: Option<String>,
    /// Masked when `true` (default); plain text when `false` (e.g. username or host).
    pub secret: bool,
    /// When `true`, an empty value is omitted from the submitted `values` map.
    pub optional: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub enum ToolActivityKind {
    Read,
    Edit,
    Search,
    Command,
    Other,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CommandExecutionItem {
    pub id: String,
    pub title: Option<String>,
    pub command: String,
    pub description: Option<String>,
    pub output: Option<String>,
    /// The thread to ask for what the command printed, when the server left it out.
    pub output_from: Option<String>,
    pub exit_code: Option<i32>,
    pub running: bool,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FileChangeItem {
    pub id: String,
    pub file_name: String,
    pub additions: usize,
    pub deletions: usize,
    pub diff_str: Option<String>,
    pub old_str: Option<String>,
    pub new_str: Option<String>,
    /// The thread to ask for the change itself, when the server left it out.
    pub diff_from: Option<String>,
    pub started_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApprovalRequestItem {
    pub id: String,
    pub request_id: String,
    pub request_kind: String,
    pub options: Option<Vec<ApprovalOption>>,
    pub prompt: String,
    pub reason: Option<String>,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SecretRequestItem {
    pub id: String,
    pub label: String,
    pub reason: String,
    pub url: Option<String>,
    pub placeholder: Option<String>,
    pub delivery: Option<String>,
    pub fields: Vec<SecretRequestField>,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LinkRequestItem {
    pub id: String,
    pub url: Option<String>,
    pub reason: String,
    pub label: Option<String>,
    pub hint: Option<String>,
    pub requested_access: Option<String>,
    pub status: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubagentItem {
    pub id: String,
    pub subagent_id: Option<String>,
    pub title: String,
    pub status: String,
    pub driver: Option<String>,
    pub provider_instance_id: Option<String>,
    pub origin: Option<String>,
    pub child_thread_id: Option<String>,
    pub progress: Option<String>,
    pub summary: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Metadata for a user-role message sent by a scheduled automation task rather than typed by a
/// person (matching Electron's `resolveUserMessagePresentation` with `attribution === "automation"`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct AutomationPrompt {
    /// Scheduled task id that sent this prompt, if known (`scheduledTaskId` or legacy id).
    #[serde(default)]
    pub scheduled_task_id: Option<String>,
}

fn parse_legacy_automation_prefix(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("[Triggered by schedule task: ")?;
    let line_end = rest.find(['\r', '\n'])?;
    let title = rest[..line_end].strip_suffix(']')?;
    if title.is_empty() {
        return None;
    }
    let after = &rest[line_end..];
    let after = after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n'))?;
    after.strip_prefix("\r\n").or_else(|| after.strip_prefix('\n'))
}

fn parse_legacy_automation_task_id(message_id: &str) -> Option<String> {
    let rest = message_id.strip_prefix("scheduled-task-message:")?;
    let before_kind = rest
        .strip_suffix(":scheduled")
        .or_else(|| rest.strip_suffix(":manual"))?;
    let (task_id, seq) = before_kind.rsplit_once(':')?;
    if task_id.is_empty() || seq.is_empty() || !seq.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(task_id.to_owned())
}

/// Identifies automation-originated user messages and strips legacy `[Triggered by schedule task: ...]`
/// headers, matching Electron's `resolveUserMessagePresentation`.
pub fn resolve_automation_prompt(
    message_id: &str,
    item_id: &str,
    text: String,
    created_by: Option<&str>,
    scheduled_task_id: Option<String>,
) -> (String, Option<Box<AutomationPrompt>>) {
    if let Some(tid) = scheduled_task_id.filter(|s| !s.trim().is_empty()) {
        return (
            text,
            Some(Box::new(AutomationPrompt {
                scheduled_task_id: Some(tid),
            })),
        );
    }
    if let Some(stripped) = parse_legacy_automation_prefix(&text) {
        let legacy_tid = parse_legacy_automation_task_id(message_id)
            .or_else(|| parse_legacy_automation_task_id(item_id));
        if legacy_tid.is_some() || created_by == Some("agent") {
            return (
                stripped.to_owned(),
                Some(Box::new(AutomationPrompt {
                    scheduled_task_id: legacy_tid,
                })),
            );
        }
    }
    (text, None)
}

/// Optional wire metadata for an assistant message (`phase` / `delivery`), matching
/// `OrchestrationV2TurnItem` (`assistant_message`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct AssistantMessageMeta {
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub delivery: Option<String>,
}

impl AssistantMessageMeta {
    pub fn is_commentary(&self) -> bool {
        self.phase.as_deref() == Some("commentary")
    }

    pub fn is_async(&self) -> bool {
        self.delivery.as_deref() == Some("async")
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub enum TimelineItem {
    UserMessage {
        id: String,
        message_id: String,
        text: String,
        attachments: Vec<ChatAttachmentSummary>,
        timestamp: String,
        #[serde(default)]
        automation: Option<Box<AutomationPrompt>>,
    },
    AssistantMessage {
        id: String,
        message_id: String,
        text: String,
        streaming: bool,
        timestamp: String,
        #[serde(default)]
        meta: Option<Box<AssistantMessageMeta>>,
    },
    Reasoning {
        id: String,
        text: String,
        streaming: bool,
        started_at: Option<String>,
        updated_at: Option<String>,
    },
    CommandExecution(Box<CommandExecutionItem>),
    FileChange(Box<FileChangeItem>),
    ToolCall {
        id: String,
        kind: ToolActivityKind,
        title: String,
        detail: Option<String>,
        viewed_image_path: Option<String>,
        running: bool,
        started_at: Option<String>,
        updated_at: Option<String>,
    },
    HtmlArtifact {
        id: String,
        attachment_id: String,
        title: String,
        height: f32,
    },
    ProposedPlan {
        id: String,
        markdown: String,
        streaming: bool,
    },
    TodoList {
        id: String,
        explanation: Option<String>,
        steps: Vec<TodoStep>,
        started_at: Option<String>,
        updated_at: Option<String>,
    },
    ApprovalRequest(Box<ApprovalRequestItem>),
    UserInputRequest {
        id: String,
        request_id: String,
        questions: Vec<UserInputQuestion>,
        status: String,
        response_mode: Option<String>,
        answered_map: std::collections::BTreeMap<String, String>,
    },
    SecretRequest(Box<SecretRequestItem>),
    LinkRequest(Box<LinkRequestItem>),
    HandoffRequest {
        id: String,
        label: Option<String>,
        continuation_prompt: Option<String>,
        status: String,
    },
    FeedbackRequest {
        id: String,
        summary: String,
        status: String,
    },
    Subagent(Box<SubagentItem>),
    Checkpoint {
        id: String,
        checkpoint_id: String,
        scope_id: String,
        turn_count: u32,
        files_count: usize,
    },
    Compaction {
        id: String,
        status: String,
        summary: Option<String>,
        before_tokens: Option<u64>,
        after_tokens: Option<u64>,
    },
    Notice {
        id: String,
        title: String,
        body: String,
        is_error: bool,
        is_subtle: bool,
        source_kind: Option<String>,
        #[serde(default)]
        source_thread_id: Option<String>,
        #[serde(default)]
        source_environment_id: Option<String>,
    },
}

fn str_ref<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn str_opt(obj: &Map<String, Value>, key: &str) -> Option<String> {
    str_ref(obj, key).map(str::to_owned)
}

fn str_non_empty(obj: &Map<String, Value>, key: &str) -> Option<String> {
    str_ref(obj, key)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_trimmed_ref<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    str_ref(obj, key).map(str::trim).filter(|s| !s.is_empty())
}

fn str_trimmed(obj: &Map<String, Value>, key: &str) -> Option<String> {
    str_trimmed_ref(obj, key).map(str::to_owned)
}

fn str_or(obj: &Map<String, Value>, key: &str, default: &str) -> String {
    str_ref(obj, key).unwrap_or(default).to_owned()
}

fn first_str<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| str_ref(obj, k))
}

fn first_trimmed<'a>(obj: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| str_trimmed_ref(obj, k))
}

fn bool_opt(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

impl TimelineItem {
    pub fn missing_command(&self) -> bool {
        matches!(self, Self::ApprovalRequest(req)
            if req.request_kind == "command"
                && (req.prompt.trim().is_empty() || req.prompt == MISSING_APPROVAL_PROMPT))
    }

    pub fn id(&self) -> &str {
        match self {
            Self::UserMessage { id, .. }
            | Self::AssistantMessage { id, .. }
            | Self::Reasoning { id, .. }
            | Self::ToolCall { id, .. }
            | Self::HtmlArtifact { id, .. }
            | Self::ProposedPlan { id, .. }
            | Self::TodoList { id, .. }
            | Self::UserInputRequest { id, .. }
            | Self::HandoffRequest { id, .. }
            | Self::FeedbackRequest { id, .. }
            | Self::Checkpoint { id, .. }
            | Self::Compaction { id, .. }
            | Self::Notice { id, .. } => id,
            Self::CommandExecution(cmd) => &cmd.id,
            Self::FileChange(fc) => &fc.id,
            Self::ApprovalRequest(req) => &req.id,
            Self::SecretRequest(req) => &req.id,
            Self::LinkRequest(req) => &req.id,
            Self::Subagent(sub) => &sub.id,
        }
    }

    pub fn is_work_item(&self) -> bool {
        matches!(
            self,
            Self::Reasoning { .. }
                | Self::CommandExecution(_)
                | Self::FileChange(_)
                | Self::ToolCall { .. }
        )
    }

    pub fn is_work_running(&self) -> bool {
        match self {
            Self::Reasoning { streaming, .. } => *streaming,
            Self::CommandExecution(cmd) => cmd.running,
            Self::ToolCall { running, .. } => *running,
            Self::Subagent(sub) => is_subagent_status_active(&sub.status),
            _ => false,
        }
    }

    pub fn work_timestamps(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Reasoning {
                started_at,
                updated_at,
                ..
            }
            | Self::ToolCall {
                started_at,
                updated_at,
                ..
            }
            | Self::TodoList {
                started_at,
                updated_at,
                ..
            } => (started_at.as_deref(), updated_at.as_deref()),
            Self::CommandExecution(cmd) => (cmd.started_at.as_deref(), cmd.updated_at.as_deref()),
            Self::FileChange(fc) => (fc.started_at.as_deref(), fc.updated_at.as_deref()),
            Self::Subagent(sub) => (sub.started_at.as_deref(), sub.updated_at.as_deref()),
            _ => (None, None),
        }
    }

    pub fn from_turn_item_value(val: &Value, messages: &[ConversationMessage]) -> Option<Self> {
        Self::from_turn_item_value_with_lookup(val, |message_id| {
            messages.iter().find(|m| m.id == message_id)
        })
    }

    fn from_turn_item_value_with_lookup<'a>(
        val: &Value,
        find_message: impl FnOnce(&str) -> Option<&'a ConversationMessage>,
    ) -> Option<Self> {
        let obj = val.as_object()?;
        let kind = str_ref(obj, "type")?;
        let id = str_or(obj, "id", "item");
        let status = str_or(obj, "status", "completed");
        let is_running = matches!(status.as_str(), "in_progress" | "running" | "pending");
        let started_at_opt = first_str(obj, &["startedAt", "createdAt"]).map(str::to_owned);
        let updated_at_opt =
            first_str(obj, &["completedAt", "updatedAt", "startedAt", "createdAt"])
                .map(str::to_owned);
        let mut timestamp = updated_at_opt.clone().unwrap_or_default();

        match kind {
            "user_message" => {
                if status == "cancelled" {
                    return None;
                }
                let message_id = str_or(obj, "messageId", &id);
                let mut text = str_or(obj, "text", "");
                let mut attachments: Vec<ChatAttachmentSummary> = obj
                    .get("attachments")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let mut context = obj.get("context");
                let mut scheduled_task_id = str_non_empty(obj, "scheduledTaskId");
                let mut created_by = str_non_empty(obj, "createdBy");
                if let Some(msg) = find_message(&message_id) {
                    if text.is_empty() {
                        text = msg.text.clone();
                    }
                    if attachments.is_empty() && !msg.attachments.is_empty() {
                        attachments = msg.attachments.clone();
                    }
                    context = context.or(msg.context.as_ref());
                    if scheduled_task_id.is_none() {
                        scheduled_task_id = msg.scheduled_task_id.clone();
                    }
                    if created_by.is_none() && !msg.created_by.is_empty() {
                        created_by = Some(msg.created_by.clone());
                    }
                    if timestamp.is_empty() {
                        timestamp = if !msg.created_at.is_empty() {
                            msg.created_at.clone()
                        } else {
                            msg.updated_at.clone()
                        };
                    }
                }
                let text = resolve_thread_context_links(
                    &lower_line_notes(strip_context(&text), context),
                    context,
                );
                let (text, automation) = resolve_automation_prompt(
                    &message_id,
                    &id,
                    text,
                    created_by.as_deref(),
                    scheduled_task_id,
                );
                Some(Self::UserMessage {
                    id,
                    message_id,
                    text,
                    attachments,
                    timestamp,
                    automation,
                })
            }
            "assistant_message" => {
                let message_id = str_or(obj, "messageId", &id);
                let mut text = str_or(obj, "text", "");
                if (text.is_empty() || timestamp.is_empty())
                    && let Some(msg) = find_message(&message_id)
                {
                    if text.is_empty() {
                        text = msg.text.clone();
                    }
                    if timestamp.is_empty() {
                        timestamp = if !msg.updated_at.is_empty() {
                            msg.updated_at.clone()
                        } else {
                            msg.created_at.clone()
                        };
                    }
                }
                let streaming = bool_opt(obj, "streaming").unwrap_or(status == "in_progress");
                let phase = str_opt(obj, "phase");
                let delivery = str_opt(obj, "delivery");
                let meta = (phase.is_some() || delivery.is_some())
                    .then(|| Box::new(AssistantMessageMeta { phase, delivery }));
                Some(Self::AssistantMessage {
                    id,
                    message_id,
                    text,
                    streaming,
                    timestamp,
                    meta,
                })
            }
            "reasoning" => {
                let text = str_or(obj, "text", "");
                let streaming = bool_opt(obj, "streaming").unwrap_or(status == "in_progress");
                if text.trim().is_empty() && !streaming {
                    return None;
                }
                Some(Self::Reasoning {
                    id,
                    text,
                    streaming,
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })
            }
            "command_execution" => {
                let output = str_opt(obj, "output");
                let withheld =
                    is_running || bool_opt(obj, "outputOmitted").unwrap_or(false);
                Some(Self::CommandExecution(Box::new(CommandExecutionItem {
                    id,
                    title: str_trimmed(obj, "title"),
                    command: str_or(obj, "input", ""),
                    description: str_opt(obj, "description"),
                    // A forked thread shows the commands of the one it came from, which has them.
                    output_from: (output.is_none() && withheld)
                        .then(|| str_non_empty(obj, "threadId"))
                        .flatten(),
                    output,
                    exit_code: obj.get("exitCode").and_then(Value::as_i64).map(|v| v as i32),
                    running: is_running,
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })))
            }
            "file_change" => {
                let file_name = str_or(obj, "fileName", "file");
                let mut additions = obj
                    .get("additions")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let mut deletions = obj
                    .get("deletions")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let diff_str = str_opt(obj, "diffStr");
                if additions == 0
                    && deletions == 0
                    && let Some(patch) = diff_str.as_deref()
                {
                    for line in patch.lines() {
                        if line.starts_with('+') && !line.starts_with("+++") {
                            additions += 1;
                        } else if line.starts_with('-') && !line.starts_with("---") {
                            deletions += 1;
                        }
                    }
                }
                let (old_str, new_str) = (str_opt(obj, "oldStr"), str_opt(obj, "newStr"));
                // Nothing on the item says that the change was left out, only that it isn't there.
                let withheld =
                    !is_running && diff_str.is_none() && old_str.is_none() && new_str.is_none();
                Some(Self::FileChange(Box::new(FileChangeItem {
                    id,
                    file_name,
                    additions,
                    deletions,
                    diff_str,
                    old_str,
                    new_str,
                    diff_from: withheld.then(|| str_non_empty(obj, "threadId")).flatten(),
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })))
            }
            "proposed_plan" => Some(Self::ProposedPlan {
                id,
                markdown: str_or(obj, "markdown", ""),
                streaming: bool_opt(obj, "streaming").unwrap_or(false),
            }),
            "todo_list" => {
                let steps = obj
                    .get("steps")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| {
                                let sobj = s.as_object()?;
                                let step = first_str(sobj, &["text", "step"])?.to_owned();
                                Some(TodoStep {
                                    step,
                                    status: str_or(sobj, "status", "pending"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Self::TodoList {
                    id,
                    explanation: str_opt(obj, "explanation"),
                    steps,
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })
            }
            "dynamic_tool" => {
                let tool_name = str_trimmed_ref(obj, "toolName");
                if let Some((attachment_id, title, height)) =
                    extract_html_render_from_output(tool_name, obj.get("output"))
                {
                    return Some(Self::HtmlArtifact {
                        id,
                        attachment_id,
                        title,
                        height,
                    });
                }
                let title_opt = str_trimmed_ref(obj, "title");
                let viewed_image_path = str_trimmed(obj, "viewedImagePath");
                let kind = classify_dynamic_tool_kind(tool_name, viewed_image_path.as_deref());
                let detail = extract_dynamic_tool_detail(obj.get("input"), viewed_image_path.as_deref());
                let title = title_opt
                    .map(str::to_owned)
                    .or_else(|| {
                        if kind == ToolActivityKind::Read {
                            detail.as_deref().map(|p| {
                                let base = p.rsplit('/').next().unwrap_or(p);
                                format!("Read {base}")
                            })
                        } else {
                            None
                        }
                    })
                    .or_else(|| tool_name.map(str::to_owned))
                    .unwrap_or_else(|| "Tool call".to_owned());
                Some(Self::ToolCall {
                    id,
                    kind,
                    title,
                    detail,
                    viewed_image_path,
                    running: is_running,
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })
            }
            "file_search" | "web_search" => {
                let (default_title, detail) = if kind == "file_search" {
                    ("Searched files", str_opt(obj, "pattern"))
                } else {
                    (
                        "Searched the web",
                        obj.get("patterns")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .filter(|s| !s.is_empty()),
                    )
                };
                Some(Self::ToolCall {
                    id,
                    kind: ToolActivityKind::Search,
                    title: str_trimmed_ref(obj, "title")
                        .unwrap_or(default_title)
                        .to_owned(),
                    detail,
                    viewed_image_path: None,
                    running: is_running,
                    started_at: started_at_opt,
                    updated_at: updated_at_opt,
                })
            }
            "approval_request" => Some(Self::ApprovalRequest(Box::new(ApprovalRequestItem {
                request_id: str_or(obj, "requestId", &id),
                request_kind: str_or(obj, "requestKind", "command"),
                options: obj.get("options").and_then(Value::as_array).map(|options| {
                    options
                        .iter()
                        .filter_map(|v| ApprovalOption::deserialize(v).ok())
                        .collect()
                }),
                prompt: str_or(obj, "prompt", MISSING_APPROVAL_PROMPT),
                reason: str_opt(obj, "reason"),
                id,
                status,
            }))),
            "user_input_request" => {
                let questions = obj
                    .get("questions")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|q| UserInputQuestion::deserialize(q).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let answered_map = super::extract_formatted_answers(
                    obj.get("questionAnswer").and_then(|qa| qa.get("answers")),
                );
                Some(Self::UserInputRequest {
                    request_id: str_or(obj, "requestId", &id),
                    questions,
                    response_mode: str_non_empty(obj, "responseMode"),
                    answered_map,
                    id,
                    status,
                })
            }
            "secret_request" => {
                let fields = obj
                    .get("fields")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|raw| {
                                let f = raw.as_object()?;
                                let name = str_non_empty(f, "name")?;
                                let label = str_non_empty(f, "label").unwrap_or_else(|| name.clone());
                                Some(SecretRequestField {
                                    name,
                                    label,
                                    placeholder: str_non_empty(f, "placeholder"),
                                    secret: f.get("secret").and_then(Value::as_bool).unwrap_or(true),
                                    optional: f
                                        .get("optional")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(false),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(Self::SecretRequest(Box::new(SecretRequestItem {
                    id,
                    label: str_or(obj, "label", "Secret credential"),
                    reason: str_or(obj, "reason", ""),
                    url: str_ref(obj, "url").and_then(safe_external_url),
                    placeholder: str_opt(obj, "placeholder"),
                    delivery: str_opt(obj, "delivery"),
                    fields,
                    status: str_or(obj, "secretStatus", &status),
                })))
            }
            "link_request" => Some(Self::LinkRequest(Box::new(LinkRequestItem {
                id,
                url: str_ref(obj, "url").and_then(safe_external_url),
                reason: str_or(obj, "reason", ""),
                label: str_opt(obj, "label"),
                hint: str_opt(obj, "hint"),
                requested_access: str_opt(obj, "requestedAccess"),
                status: str_or(obj, "linkStatus", &status),
            }))),
            "handoff_request" => Some(Self::HandoffRequest {
                id,
                label: str_opt(obj, "label"),
                continuation_prompt: str_opt(obj, "continuationPrompt"),
                status: str_or(obj, "handoffStatus", &status),
            }),
            "feedback_request" => {
                let summary = obj
                    .get("preview")
                    .and_then(Value::as_object)
                    .and_then(|p| first_str(p, &["summary", "title"]))
                    .unwrap_or("Agent feedback report")
                    .to_owned();
                Some(Self::FeedbackRequest {
                    id,
                    summary,
                    status: str_or(obj, "feedbackStatus", &status),
                })
            }
            "subagent" => {
                let raw_title = first_str(obj, &["title", "role", "prompt"]).unwrap_or("Subagent");
                Some(Self::Subagent(Box::new(SubagentItem {
                    id,
                    subagent_id: str_non_empty(obj, "subagentId"),
                    title: super::format_subagent_display_title(raw_title),
                    status,
                    driver: str_non_empty(obj, "driver"),
                    provider_instance_id: str_non_empty(obj, "providerInstanceId"),
                    origin: str_non_empty(obj, "origin"),
                    child_thread_id: str_non_empty(obj, "childThreadId"),
                    progress: str_trimmed(obj, "progress"),
                    summary: first_trimmed(obj, &["result", "summary"]).map(str::to_owned),
                    started_at: started_at_opt,
                    completed_at: str_non_empty(obj, "completedAt"),
                    updated_at: updated_at_opt,
                })))
            }
            "checkpoint" => {
                let stale = obj.get("status").and_then(Value::as_str) == Some("stale");
                let turn_count = if stale {
                    0
                } else if let Some(n) = obj.get("turnCount").and_then(Value::as_u64) {
                    n as u32
                } else if let Some(ord) = obj.get("appRunOrdinal") {
                    ord.as_u64().unwrap_or(0) as u32
                } else {
                    1
                };
                // The server empties `files` to keep threads light and sends the real count in
                // `filesTotal`, so an empty list alone does not mean nothing changed.
                let files_count = obj
                    .get("filesTotal")
                    .and_then(|total| total.get("count"))
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .or_else(|| obj.get("files").and_then(Value::as_array).map(Vec::len))
                    .or_else(|| obj.get("fileCount").and_then(Value::as_u64).map(|n| n as usize))
                    .unwrap_or(0);
                Some(Self::Checkpoint {
                    checkpoint_id: str_or(obj, "checkpointId", &id),
                    scope_id: str_or(obj, "scopeId", "default"),
                    id,
                    turn_count,
                    files_count,
                })
            }
            "compaction" => Some(Self::Compaction {
                id,
                status,
                summary: str_trimmed(obj, "summary"),
                before_tokens: obj.get("beforeTokenCount").and_then(Value::as_u64),
                after_tokens: obj.get("afterTokenCount").and_then(Value::as_u64),
            }),
            "error" => {
                let msg = obj
                    .get("failure")
                    .and_then(Value::as_object)
                    .and_then(|f| first_str(f, &["message", "detail"]))
                    .or_else(|| first_str(obj, &["message", "detail"]))
                    .unwrap_or("An error occurred")
                    .to_owned();
                Some(Self::Notice {
                    id,
                    title: "Error".to_owned(),
                    body: msg,
                    is_error: true,
                    is_subtle: false,
                    source_kind: None,
                    source_thread_id: None,
                    source_environment_id: None,
                })
            }
            "system_notice" => {
                let level = str_ref(obj, "level").unwrap_or("info");
                let is_error = level.eq_ignore_ascii_case("error");
                let is_warning = level.eq_ignore_ascii_case("warning");
                let mcp_server = obj
                    .get("mcpSignIn")
                    .and_then(Value::as_object)
                    .and_then(|m| first_trimmed(m, &["serverName", "server"]));
                let body = first_trimmed(obj, &["message", "summary", "detail"])
                    .map(str::to_owned)
                    .or_else(|| mcp_server.map(|s| format!("Sign in to {s}")))
                    .unwrap_or_default();
                let title = str_trimmed(obj, "title").unwrap_or_else(|| {
                    if is_error {
                        "Error".to_owned()
                    } else if is_warning {
                        "Notice".to_owned()
                    } else {
                        String::new()
                    }
                });
                if title.is_empty() && body.is_empty() {
                    return None;
                }
                Some(Self::Notice {
                    id,
                    title,
                    body,
                    is_error,
                    is_subtle: !is_error && !is_warning,
                    source_kind: Some("system".to_owned()),
                    source_thread_id: None,
                    source_environment_id: None,
                })
            }
            "notification" => {
                let source_obj = obj.get("source").and_then(Value::as_object);
                let source_kind = source_obj.and_then(|s| str_trimmed(s, "kind"));
                let first_thread = obj
                    .get("threads")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(Value::as_object);
                // Only true server LaunchNotice items (`source.launchedThreadId`) carry a launch
                // dedup source thread id, matching upstream `NotificationMailbox.ts`.
                let launched_tid = source_obj.and_then(|s| str_trimmed(s, "launchedThreadId"));
                let source_thread_id = launched_tid;
                let source_environment_id = source_thread_id.as_ref().and_then(|_| {
                    first_thread
                        .and_then(|t| str_trimmed(t, "environmentId"))
                        .or_else(|| source_obj.and_then(|s| str_trimmed(s, "environmentId")))
                });
                let outcome = str_ref(obj, "outcome").unwrap_or("updated");
                let summary = first_trimmed(obj, &["summary", "title", "message"]).map(str::to_owned);
                let detail = str_trimmed(obj, "detail");
                let is_error = outcome.eq_ignore_ascii_case("failed");
                let fallback_label = match source_kind.as_deref() {
                    Some("monitor") => Some("Monitor update"),
                    Some("delegated_task" | "subagent") => Some(match outcome {
                        "failed" => "Delegated task failed",
                        "cancelled" => "Delegated task cancelled",
                        _ => "Delegated task completed",
                    }),
                    Some("command" | "background_command") => Some(match outcome {
                        "failed" => "Background command failed",
                        _ => "Background command finished",
                    }),
                    Some("background_task") => Some("Background task updated"),
                    Some("system") => Some("System update"),
                    _ => None,
                };
                let title = summary
                    .or_else(|| fallback_label.map(str::to_owned))
                    .unwrap_or_default();
                let body = detail.unwrap_or_default();
                if title.is_empty() && body.is_empty() {
                    return None;
                }
                Some(Self::Notice {
                    id,
                    title,
                    body,
                    is_error,
                    is_subtle: !is_error,
                    source_kind,
                    source_thread_id,
                    source_environment_id,
                })
            }
            _ => None,
        }
    }
}

pub fn html_render_file_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|ch| {
            if matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control()
            {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let clipped: String = collapsed.chars().take(120).collect();
    let base = clipped.trim();
    if base.is_empty() {
        "Page.html".to_owned()
    } else {
        format!("{base}.html")
    }
}

fn is_html_render_tool_name(tool_name: Option<&str>) -> bool {
    let Some(raw) = tool_name else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    lower == "html_render"
        || lower == "execute"
        || lower.ends_with(".html_render")
        || lower.ends_with("__html_render")
        || lower.ends_with(":html_render")
        || lower.ends_with("/html_render")
}

fn find_html_render_in_value(val: &Value, depth: u8) -> Option<(String, String, f32)> {
    if depth > 4 {
        return None;
    }
    match val {
        Value::String(s) => {
            let trimmed = s.trim_start();
            if !(trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"')) {
                return None;
            }
            if trimmed.len() > 64 * 1024 {
                return None;
            }
            let parsed: Value = serde_json::from_str(trimmed).ok()?;
            find_html_render_in_value(&parsed, depth + 1)
        }
        Value::Array(arr) => {
            for block in arr.iter().take(32) {
                if let Some(text_val) = block.get("text") {
                    let target = text_val.get("text").unwrap_or(text_val);
                    if let Some(found) = find_html_render_in_value(target, depth + 1) {
                        return Some(found);
                    }
                } else if let Some(found) = find_html_render_in_value(block, depth + 1) {
                    return Some(found);
                }
            }
            None
        }
        Value::Object(obj) => {
            if bool_opt(obj, "isError") == Some(true)
                || bool_opt(obj, "is_error") == Some(true)
                || str_ref(obj, "_tag") == Some("OrchestratorMcpFailure")
                || obj.get("error").is_some_and(|v| !v.is_null())
            {
                return None;
            }
            if let Some(hr) = obj.get("htmlRender").and_then(Value::as_object)
                && let Some(att_id) = str_ref(hr, "attachmentId")
                && !att_id.trim().is_empty()
                && att_id.len() <= 256
            {
                let title = str_trimmed_ref(hr, "title")
                    .unwrap_or("HTML Artifact")
                    .chars()
                    .take(200)
                    .collect::<String>();
                let raw_h = hr
                    .get("height")
                    .and_then(Value::as_f64)
                    .unwrap_or(420.0) as f32;
                let height = raw_h.clamp(80.0, 2000.0);
                return Some((att_id.to_owned(), title, height));
            }
            if let Some(sc) = obj.get("structuredContent")
                && let Some(found) = find_html_render_in_value(sc, depth + 1)
            {
                return Some(found);
            }
            if let Some(content) = obj.get("content")
                && let Some(found) = find_html_render_in_value(content, depth + 1)
            {
                return Some(found);
            }
            if let Some(out_str) = str_ref(obj, "output")
                && let Some(pos) = out_str.find("\nCommand output:\n")
            {
                let after = &out_str[pos + "\nCommand output:\n".len()..];
                if let Some(found) =
                    find_html_render_in_value(&Value::String(after.to_owned()), depth + 1)
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_html_render_from_output(
    tool_name: Option<&str>,
    output: Option<&Value>,
) -> Option<(String, String, f32)> {
    let output = output?;
    if !is_html_render_tool_name(tool_name) {
        return None;
    }
    find_html_render_in_value(output, 0)
}

fn classify_dynamic_tool_kind(
    tool_name: Option<&str>,
    viewed_image_path: Option<&str>,
) -> ToolActivityKind {
    if viewed_image_path.is_some() {
        return ToolActivityKind::Read;
    }
    let lower = tool_name.unwrap_or("").to_ascii_lowercase();
    if lower.contains("read")
        || lower.contains("view_file")
        || lower.contains("list_dir")
        || lower.contains("list_resources")
        || lower == "cat"
    {
        ToolActivityKind::Read
    } else if lower.contains("edit")
        || lower.contains("write")
        || lower.contains("replace")
        || lower.contains("patch")
    {
        ToolActivityKind::Edit
    } else if lower.contains("search")
        || lower.contains("grep")
        || lower.contains("find")
        || lower.contains("glob")
    {
        ToolActivityKind::Search
    } else if lower.contains("command")
        || lower.contains("bash")
        || lower.contains("shell")
        || lower.contains("exec")
        || lower.contains("terminal")
    {
        ToolActivityKind::Command
    } else {
        ToolActivityKind::Other
    }
}

fn extract_dynamic_tool_detail(
    input: Option<&Value>,
    viewed_image_path: Option<&str>,
) -> Option<String> {
    if let Some(p) = viewed_image_path {
        return Some(p.to_owned());
    }
    let obj = input?.as_object()?;
    first_trimmed(
        obj,
        &[
            "Path",
            "path",
            "file_path",
            "filePath",
            "TargetFile",
            "CommandLine",
            "command",
            "query",
            "pattern",
        ],
    )
    .map(str::to_owned)
}

const ATTACHMENT_ONLY_BOOTSTRAP_PROMPTS: &[&str] = &[
    "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]",
    "[User attached one or more files without additional text.]",
];

fn strip_attachment_only_bootstrap_prompt(raw: &str) -> &str {
    let trimmed = raw.trim();
    let without_ultrathink = if trimmed
        .get(..11)
        .is_some_and(|p| p.eq_ignore_ascii_case("ultrathink:"))
    {
        trimmed[11..].trim_start()
    } else {
        trimmed
    };
    if ATTACHMENT_ONLY_BOOTSTRAP_PROMPTS.contains(&without_ultrathink) {
        return "";
    }
    raw
}

/// A thread reference (`[Title](t3-context://v1/thread/...)`) extracted from a sent user message
/// so timelines can render it as a clickable thread chip outside the text bubble instead of ugly
/// monospace inline code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UserThreadRef {
    pub label: String,
    pub environment_id: Option<String>,
    pub thread_id: String,
}

/// A project reference (`[Title](t3-context://v1/project/...)`) extracted from a sent user message
/// so timelines can render it as a calm folder/repo chip above the text bubble instead of inline
/// monospace code.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UserProjectRef {
    pub label: String,
    pub environment_id: Option<String>,
    pub project_id: String,
}

fn encode_ctx_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        let safe = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if safe {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_ctx_segment(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| raw.to_owned())
}

const THREAD_CTX_PREFIX: &str = "t3-context://v1/thread/";
const PROJECT_CTX_PREFIX: &str = "t3-context://v1/project/";

/// Formats a tagged project reference as a standalone `t3-context://v1/project/...` link token.
pub fn format_project_context_link(env_id: &str, project_id: &str, title: &str) -> String {
    let clean_label = title
        .replace(['[', ']', '(', ')', '\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let label = if clean_label.is_empty() {
        "Project"
    } else {
        clean_label.as_str()
    };
    let enc_env = encode_ctx_segment(env_id.trim());
    let enc_pid = encode_ctx_segment(project_id.trim());
    if enc_env.is_empty() {
        format!("[{label}]({PROJECT_CTX_PREFIX}{enc_pid})")
    } else {
        format!("[{label}]({PROJECT_CTX_PREFIX}{enc_env}/{enc_pid})")
    }
}

/// Enriches `[label](t3-context://v1/thread/<ctx_id>)` links with exact `(environmentId, threadId)`
/// from the server's `context.records` payload so clicking a sent thread pill opens the exact
/// target thread even when its ID contains characters sanitized in `contextId` or lives on another
/// environment.
pub fn resolve_thread_context_links(text: &str, context: Option<&Value>) -> String {
    if !text.contains(THREAD_CTX_PREFIX) {
        return text.to_owned();
    }
    let Some(records) = context
        .and_then(|c| c.get("records"))
        .and_then(Value::as_array)
    else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(rel_close) = text[i + 1..].find("](")
        {
            let close_bracket = i + 1 + rel_close;
            let url_start = close_bracket + 2;
            if text[url_start..].starts_with(THREAD_CTX_PREFIX)
                && let Some(rel_paren) = text[url_start..].find(')')
            {
                let url_end = url_start + rel_paren;
                let ctx_id = &text[url_start + THREAD_CTX_PREFIX.len()..url_end];
                if let Some(rec) = records.iter().find(|r| {
                    r.get("kind").and_then(Value::as_str) == Some("thread")
                        && r.get("contextId").and_then(Value::as_str) == Some(ctx_id)
                }) && let Some(real_tid) = rec
                    .get("threadId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let real_env = rec
                        .get("environmentId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    out.push_str(&text[i..url_start + THREAD_CTX_PREFIX.len()]);
                    if let Some(env) = real_env {
                        out.push_str(&encode_ctx_segment(env));
                        out.push('/');
                    }
                    out.push_str(&encode_ctx_segment(real_tid));
                    out.push(')');
                    i = url_end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Extracts `[label](t3-context://v1/thread/...)` tokens from a user message into structured
/// [`UserThreadRef`] pills and returns the remaining message text.
///
/// Standalone attached-thread lines (the standard composer wire format) are stripped cleanly so
/// the text bubble hugs only the user's message; if a token appears inline inside surrounding
/// prose on the same line, its plain label is preserved inline while still exposing the pill.
pub fn extract_user_thread_refs(raw: &str) -> (Vec<UserThreadRef>, String) {
    if !raw.contains(THREAD_CTX_PREFIX) {
        return (Vec::new(), raw.to_owned());
    }
    let mut refs: Vec<UserThreadRef> = Vec::new();
    let mut seen: std::collections::HashSet<(Option<String>, String)> =
        std::collections::HashSet::new();
    let mut out_lines: Vec<String> = Vec::new();

    for line in raw.split('\n') {
        if !line.contains(THREAD_CTX_PREFIX) {
            out_lines.push(line.to_owned());
            continue;
        }
        let bytes = line.as_bytes();
        let mut line_tokens: Vec<(usize, usize, String)> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'['
                && (i == 0 || bytes[i - 1] != b'!')
                && let Some(rel_close) = line[i + 1..].find("](")
            {
                let close_bracket = i + 1 + rel_close;
                let url_start = close_bracket + 2;
                if line[url_start..].starts_with(THREAD_CTX_PREFIX)
                    && let Some(rel_paren) = line[url_start..].find(')')
                {
                    let url_end = url_start + rel_paren;
                    let token_end = url_end + 1;
                    let raw_label = line[i + 1..close_bracket].trim();
                    let label = if raw_label.is_empty() {
                        "Thread".to_owned()
                    } else {
                        raw_label.to_owned()
                    };
                    let rest = &line[url_start + THREAD_CTX_PREFIX.len()..url_end];
                    let (environment_id, thread_id) = match rest.split_once('/') {
                        Some((env_p, tid_p)) => (
                            Some(decode_ctx_segment(env_p)).filter(|s| !s.is_empty()),
                            decode_ctx_segment(tid_p),
                        ),
                        None => (
                            None,
                            decode_ctx_segment(rest.strip_prefix("thread_").unwrap_or(rest)),
                        ),
                    };
                    if !thread_id.is_empty()
                        && seen.insert((environment_id.clone(), thread_id.clone()))
                    {
                        refs.push(UserThreadRef {
                            label: label.clone(),
                            environment_id,
                            thread_id,
                        });
                    }
                    line_tokens.push((i, token_end, label));
                    i = token_end;
                    continue;
                }
            }
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        if line_tokens.is_empty() {
            out_lines.push(line.to_owned());
            continue;
        }
        // Check whether any non-whitespace prose exists outside thread ref tokens on this line.
        let mut cursor = 0usize;
        let mut has_prose = false;
        for &(start, end, _) in &line_tokens {
            if !line[cursor..start].trim().is_empty() {
                has_prose = true;
                break;
            }
            cursor = end;
        }
        if !has_prose && !line[cursor..].trim().is_empty() {
            has_prose = true;
        }
        if has_prose {
            let mut rebuilt = String::with_capacity(line.len());
            let mut pos = 0usize;
            for (start, end, label) in line_tokens {
                rebuilt.push_str(&line[pos..start]);
                rebuilt.push_str(&label);
                pos = end;
            }
            rebuilt.push_str(&line[pos..]);
            out_lines.push(rebuilt);
        }
        // Standalone chip-only line: drop it completely (and collapse a single following blank line
        // when we join below).
    }

    // Drop leading blank lines left behind after removing prepended standalone thread chips.
    while out_lines.first().is_some_and(|l| l.trim().is_empty()) {
        out_lines.remove(0);
    }
    while out_lines.last().is_some_and(|l| l.trim().is_empty()) {
        out_lines.pop();
    }
    (refs, out_lines.join("\n"))
}

/// Extracts `[label](t3-context://v1/project/...)` tokens from a user message into structured
/// [`UserProjectRef`] pills and returns the remaining message text.
///
/// Standalone tagged-project lines are stripped cleanly so the text bubble hugs only the user's
/// message; if a token appears inline inside surrounding prose, its plain label is kept inline
/// while still exposing the pill.
pub fn extract_user_project_refs(raw: &str) -> (Vec<UserProjectRef>, String) {
    if !raw.contains(PROJECT_CTX_PREFIX) {
        return (Vec::new(), raw.to_owned());
    }
    let mut refs: Vec<UserProjectRef> = Vec::new();
    let mut seen: std::collections::HashSet<(Option<String>, String)> =
        std::collections::HashSet::new();
    let mut out_lines: Vec<String> = Vec::new();

    for line in raw.split('\n') {
        if !line.contains(PROJECT_CTX_PREFIX) {
            out_lines.push(line.to_owned());
            continue;
        }
        let bytes = line.as_bytes();
        let mut line_tokens: Vec<(usize, usize, String)> = Vec::new();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'['
                && (i == 0 || bytes[i - 1] != b'!')
                && let Some(rel_close) = line[i + 1..].find("](")
            {
                let close_bracket = i + 1 + rel_close;
                let url_start = close_bracket + 2;
                if line[url_start..].starts_with(PROJECT_CTX_PREFIX)
                    && let Some(rel_paren) = line[url_start..].find(')')
                {
                    let url_end = url_start + rel_paren;
                    let token_end = url_end + 1;
                    let raw_label = line[i + 1..close_bracket].trim();
                    let label = if raw_label.is_empty() {
                        "Project".to_owned()
                    } else {
                        raw_label.to_owned()
                    };
                    let rest = &line[url_start + PROJECT_CTX_PREFIX.len()..url_end];
                    let (environment_id, project_id) = match rest.split_once('/') {
                        Some((env_p, pid_p)) => (
                            Some(decode_ctx_segment(env_p)).filter(|s| !s.is_empty()),
                            decode_ctx_segment(pid_p),
                        ),
                        None => (None, decode_ctx_segment(rest)),
                    };
                    if !project_id.is_empty()
                        && seen.insert((environment_id.clone(), project_id.clone()))
                    {
                        refs.push(UserProjectRef {
                            label: label.clone(),
                            environment_id,
                            project_id,
                        });
                    }
                    line_tokens.push((i, token_end, label));
                    i = token_end;
                    continue;
                }
            }
            let ch = line[i..].chars().next().unwrap();
            i += ch.len_utf8();
        }
        if line_tokens.is_empty() {
            out_lines.push(line.to_owned());
            continue;
        }
        let mut cursor = 0usize;
        let mut has_prose = false;
        for &(start, end, _) in &line_tokens {
            if !line[cursor..start].trim().is_empty() {
                has_prose = true;
                break;
            }
            cursor = end;
        }
        if !has_prose && !line[cursor..].trim().is_empty() {
            has_prose = true;
        }
        if has_prose {
            let mut rebuilt = String::with_capacity(line.len());
            let mut pos = 0usize;
            for (start, end, label) in line_tokens {
                rebuilt.push_str(&line[pos..start]);
                rebuilt.push_str(&label);
                pos = end;
            }
            rebuilt.push_str(&line[pos..]);
            out_lines.push(rebuilt);
        }
    }

    while out_lines.first().is_some_and(|l| l.trim().is_empty()) {
        out_lines.remove(0);
    }
    while out_lines.last().is_some_and(|l| l.trim().is_empty()) {
        out_lines.pop();
    }
    (refs, out_lines.join("\n"))
}

/// Clean plain-text rendering of a user message for Copy, sticky prompt headers, and minimap
/// previews: strips detached `t3-context://v1/thread/...` and `t3-context://v1/project/...` chips
/// cleanly (falling back to their titles only when the message has no other text) and removes
/// internal image/citation tokens.
pub fn plain_user_message_text(raw: &str) -> String {
    let (refs, without_threads) = extract_user_thread_refs(raw);
    let (proj_refs, without_refs) = extract_user_project_refs(&without_threads);
    let cleaned = super::assistant_citations_to_plain_text(&clean_user_message_text(&without_refs));
    // Also drop standalone `[Thread: ...]` reference lines when actual user prompt prose follows.
    let without_bracket_threads: Vec<&str> = cleaned
        .lines()
        .filter(|line| {
            let t = line.trim();
            !(t.starts_with("[Thread:") && t.ends_with(']'))
        })
        .collect();
    let stripped = without_bracket_threads.join("\n");
    if !stripped.trim().is_empty() {
        return stripped;
    }
    if !cleaned.trim().is_empty() {
        return cleaned;
    }
    refs.into_iter()
        .map(|r| r.label)
        .chain(proj_refs.into_iter().map(|p| p.label))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Strips inline `![alt](t3-context://v1/image/...)` tokens (rendered as image previews above the
/// bubble), hides T3 Code's attachment-only bootstrap placeholder text, and converts non-image
/// `[label](t3-context://v1/...)` context references into clean inline code labels so internal
/// tokens never leak into rendered user messages.
pub fn clean_user_message_text(raw: &str) -> String {
    let raw = line_notes_to_plain_text(strip_context(raw));
    let raw = strip_attachment_only_bootstrap_prompt(&raw);
    if raw.is_empty() {
        return String::new();
    }
    if !raw.contains("t3-context://") {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let is_img = bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[';
        let is_link = bytes[i] == b'[';
        if is_img || is_link {
            let label_start = if is_img { i + 2 } else { i + 1 };
            if let Some(rel_close_bracket) = raw[label_start..].find("](") {
                let close_bracket = label_start + rel_close_bracket;
                let url_start = close_bracket + 2;
                if raw[url_start..].starts_with("t3-context://")
                    && let Some(rel_close_paren) = raw[url_start..].find(')')
                {
                    let url_end = url_start + rel_close_paren;
                    let url = &raw[url_start..url_end];
                    let label = &raw[label_start..close_bracket];
                    let token_end = url_end + 1;
                    let is_image_ref = is_img || url.starts_with("t3-context://v1/image/");
                    if is_image_ref {
                        // Trim a single separating space so stripping adjacent image refs doesn't leave gaps.
                        if out.ends_with(' ')
                            && token_end < bytes.len()
                            && bytes[token_end] == b' '
                        {
                            // keep one space
                        } else if out.ends_with(' ')
                            && (token_end == bytes.len() || bytes[token_end] == b'\n')
                        {
                            out.pop();
                        }
                        i = token_end;
                        if (out.is_empty() || out.ends_with('\n'))
                            && i < bytes.len()
                            && bytes[i] == b' '
                        {
                            i += 1;
                        }
                        continue;
                    } else {
                        let trimmed_label = label.trim();
                        if !trimmed_label.is_empty() {
                            if trimmed_label.contains('`') {
                                out.push_str(trimmed_label);
                            } else {
                                out.push('`');
                                out.push_str(trimmed_label);
                                out.push('`');
                            }
                        }
                        i = token_end;
                        continue;
                    }
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    strip_attachment_only_bootstrap_prompt(&out)
        .trim()
        .to_owned()
}

fn is_turn_item_visible_for_runs(
    raw: &Value,
    hidden_run_statuses: &std::collections::HashMap<&str, &str>,
) -> bool {
    let Some(obj) = raw.as_object() else {
        return true;
    };
    let kind = str_ref(obj, "type").unwrap_or("");
    let item_status = str_ref(obj, "status").unwrap_or("");
    if kind == "user_message" && item_status == "cancelled" {
        return false;
    }
    if let Some(run_id) = str_ref(obj, "runId")
        && let Some(run_status) = hidden_run_statuses.get(run_id)
    {
        if *run_status == "rolled_back" {
            return false;
        }
        if (*run_status == "queued" || *run_status == "cancelled")
            && kind == "user_message"
            && str_ref(obj, "inputIntent") == Some("queued_turn")
        {
            return false;
        }
    }
    true
}

fn collect_turn_items<'a>(
    raw_items: impl IntoIterator<Item = &'a Value>,
    messages: &[ConversationMessage],
    hidden_runs: &std::collections::HashMap<&str, &str>,
) -> (Vec<TimelineItem>, std::collections::HashMap<String, String>) {
    let mut message_by_id: std::collections::HashMap<&str, &ConversationMessage> =
        std::collections::HashMap::with_capacity(messages.len());
    for msg in messages {
        message_by_id.entry(msg.id.as_str()).or_insert(msg);
    }
    let mut items = Vec::new();
    let mut run_ids = std::collections::HashMap::new();
    for raw in raw_items {
        if !is_turn_item_visible_for_runs(raw, hidden_runs) {
            continue;
        }
        if let Some(item) = TimelineItem::from_turn_item_value_with_lookup(raw, |id| {
            message_by_id.get(id).copied()
        }) {
            if let Some(rid) = raw.as_object().and_then(|o| str_non_empty(o, "runId")) {
                run_ids.insert(item.id().to_owned(), rid);
            }
            items.push(item);
        }
    }
    (items, run_ids)
}

pub fn extract_timeline_with_runs(
    projection: &ThreadProjection,
) -> (Vec<TimelineItem>, std::collections::HashMap<String, String>) {
    let mut hidden_runs: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for run in &projection.runs {
        let is_held = run.status == "queued"
            || (run.status == "cancelled" && run.started_at.as_deref().is_none_or(str::is_empty));
        if run.status == "rolled_back" || is_held {
            hidden_runs.insert(run.id.as_str(), run.status.as_str());
        } else {
            hidden_runs.remove(run.id.as_str());
        }
    }

    let (mut items, run_ids) = if !projection.visible_turn_items.is_empty() {
        collect_turn_items(
            projection.visible_turn_items.iter().map(|p| &p.item),
            &projection.messages,
            &hidden_runs,
        )
    } else if !projection.turn_items.is_empty() {
        collect_turn_items(&projection.turn_items, &projection.messages, &hidden_runs)
    } else {
        let items = projection
            .messages
            .iter()
            .map(|msg| {
                if msg.role == "user" {
                    let lowered = resolve_thread_context_links(
                        &lower_line_notes(strip_context(&msg.text), msg.context.as_ref()),
                        msg.context.as_ref(),
                    );
                    let (text, automation) = resolve_automation_prompt(
                        &msg.id,
                        &msg.id,
                        lowered,
                        (!msg.created_by.is_empty()).then_some(msg.created_by.as_str()),
                        msg.scheduled_task_id.clone(),
                    );
                    TimelineItem::UserMessage {
                        id: msg.id.clone(),
                        message_id: msg.id.clone(),
                        text,
                        attachments: msg.attachments.clone(),
                        timestamp: msg.updated_at.clone(),
                        automation,
                    }
                } else {
                    TimelineItem::AssistantMessage {
                        id: msg.id.clone(),
                        message_id: msg.id.clone(),
                        text: msg.text.clone(),
                        streaming: false,
                        timestamp: msg.updated_at.clone(),
                        meta: None,
                    }
                }
            })
            .collect();
        (items, std::collections::HashMap::new())
    };
    reconcile_subagent_items(&mut items, &projection.projected_subagents());
    reconcile_runtime_request_items(&mut items, &projection.projected_runtime_requests());
    collapse_answered_question_echo_messages(&mut items);
    normalize_compaction_items(&mut items, &run_ids);
    (items, run_ids)
}

/// Returns true when a user message body is strictly the bare `/compact` command (matching
/// `packages/contracts/src/orchestrationV2.ts::isCompactionCommandMessage`).
pub fn is_compaction_command_text(text: &str) -> bool {
    text.trim().eq_ignore_ascii_case("/compact")
}

/// Matches Electron's `MessagesTimeline.logic.ts` handling for `/compact` and `type: "compaction"`:
/// bare `/compact` user messages never render as chat bubbles; when a structured `compaction` item
/// already represents that run (or sits immediately adjacent), the `/compact` prompt is dropped,
/// and otherwise it is converted into a quiet `TimelineItem::Compaction` separator row.
pub fn normalize_compaction_items(
    items: &mut Vec<TimelineItem>,
    run_ids: &std::collections::HashMap<String, String>,
) {
    let needs_work = items.iter().any(|item| match item {
        TimelineItem::Compaction { .. } => true,
        TimelineItem::UserMessage {
            text, attachments, ..
        } => {
            attachments.is_empty()
                && text
                    .as_bytes()
                    .windows(8)
                    .any(|w| w.eq_ignore_ascii_case(b"/compact"))
        }
        _ => false,
    });
    if !needs_work {
        return;
    }

    let mut compacted_runs: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for item in items.iter() {
        if let TimelineItem::Compaction { id, .. } = item
            && let Some(rid) = run_ids.get(id)
        {
            compacted_runs.insert(rid.as_str());
        }
    }

    let mut out: Vec<TimelineItem> = Vec::with_capacity(items.len());
    let mut last_compaction_run: Option<String> = None;
    let drained: Vec<TimelineItem> = std::mem::take(items);
    let mut iter = drained.into_iter().peekable();

    while let Some(item) = iter.next() {
        match item {
            TimelineItem::UserMessage {
                ref id,
                ref text,
                ref attachments,
                ..
            } if attachments.is_empty()
                && is_compaction_command_text(&clean_user_message_text(text)) =>
            {
                let rid = run_ids.get(id).map(String::as_str);
                let adjacent_same_or_unkeyed = |other: Option<&TimelineItem>| {
                    let Some(TimelineItem::Compaction { id: other_id, .. }) = other else {
                        return false;
                    };
                    let other_rid = run_ids.get(other_id).map(String::as_str);
                    rid.is_none() || other_rid.is_none() || rid == other_rid
                };
                if rid.is_some_and(|r| compacted_runs.contains(r))
                    || adjacent_same_or_unkeyed(iter.peek())
                    || adjacent_same_or_unkeyed(out.last())
                {
                    continue;
                }
                out.push(TimelineItem::Compaction {
                    id: id.clone(),
                    status: "completed".to_owned(),
                    summary: None,
                    before_tokens: None,
                    after_tokens: None,
                });
                last_compaction_run = rid.map(str::to_owned);
            }
            TimelineItem::Compaction {
                ref id,
                ref status,
                ..
            } => {
                let rid = run_ids.get(id).cloned();
                let is_failed = status.eq_ignore_ascii_case("failed");
                if !is_failed
                    && rid.is_some()
                    && last_compaction_run == rid
                    && matches!(
                        out.last(),
                        Some(TimelineItem::Compaction { status: prev_st, .. })
                            if !prev_st.eq_ignore_ascii_case("failed")
                    )
                {
                    *out.last_mut().unwrap() = item;
                } else {
                    out.push(item);
                }
                last_compaction_run = rid;
            }
            other => {
                last_compaction_run = None;
                out.push(other);
            }
        }
    }
    *items = out;
}

/// Checks whether a cleaned `UserMessage` body is a server-injected message-mode echo of the
/// immediately preceding `UserInputRequest`'s questions and answers (e.g.
/// `"<Q1>\n<A1>\n\n<Q2>\n<A2>"`), returning any parsed `(question_id -> answer)` pairs so the
/// request card can backfill missing answers before hiding the duplicate bubble.
fn match_question_answer_echo(
    cleaned_text: &str,
    questions: &[UserInputQuestion],
    answered_map: &std::collections::BTreeMap<String, String>,
) -> Option<std::collections::BTreeMap<String, String>> {
    if questions.is_empty() {
        return None;
    }
    let normalized = cleaned_text.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Fast path: exact match against already-recorded answers in `answered_map`.
    if !answered_map.is_empty() {
        let expected_q = questions
            .iter()
            .filter_map(|q| {
                let ans = answered_map.get(&q.id)?.trim();
                let qtext = q.question.trim();
                (!qtext.is_empty() && !ans.is_empty()).then(|| format!("{qtext}\n{ans}"))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if !expected_q.is_empty() && trimmed == expected_q {
            return Some(std::collections::BTreeMap::new());
        }
        let expected_hdr = questions
            .iter()
            .filter_map(|q| {
                let ans = answered_map.get(&q.id)?.trim();
                let hdr = q.header.trim();
                (!hdr.is_empty() && !ans.is_empty()).then(|| format!("{hdr}\n{ans}"))
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        if !expected_hdr.is_empty() && trimmed == expected_hdr {
            return Some(std::collections::BTreeMap::new());
        }
    }

    // General prefix-delimited parser: handles multi-line custom answers AND live WS ordering
    // where the synthetic `user_message` arrives before `runtime-request.updated` fills `answered_map`.
    let mut parsed = std::collections::BTreeMap::new();
    let mut rest = trimmed;
    for (idx, q) in questions.iter().enumerate() {
        let qtext = q.question.trim();
        if qtext.is_empty() {
            return None;
        }
        let after_q = rest.strip_prefix(qtext)?;
        let after_nl = after_q
            .strip_prefix('\n')
            .or_else(|| after_q.strip_prefix(": "))?;
        let ans_slice = if let Some(next_q) = questions.get(idx + 1) {
            let next_qtext = next_q.question.trim();
            if next_qtext.is_empty() {
                return None;
            }
            let sep_nl = format!("\n\n{next_qtext}\n");
            let sep_colon = format!("\n\n{next_qtext}: ");
            let pos = after_nl
                .find(&sep_nl)
                .or_else(|| after_nl.find(&sep_colon))?;
            rest = &after_nl[pos + 2..];
            &after_nl[..pos]
        } else {
            rest = "";
            after_nl
        };
        let ans = ans_slice.trim();
        if ans.is_empty() {
            return None;
        }
        if let Some(recorded) = answered_map.get(&q.id)
            && recorded.trim() != ans
        {
            return None;
        }
        parsed.insert(q.id.clone(), ans.to_owned());
    }
    if parsed.len() == questions.len() {
        Some(parsed)
    } else {
        None
    }
}

/// Collapses synthetic message-mode question-answer `UserMessage` echoes that immediately follow a
/// `UserInputRequest` so the user sees one clean completed question card instead of a duplicate
/// `↪ Steer` bubble repeating every question and answer verbatim.
pub fn collapse_answered_question_echo_messages(items: &mut Vec<TimelineItem>) {
    if items.len() < 2
        || !items
            .iter()
            .any(|item| matches!(item, TimelineItem::UserInputRequest { .. }))
    {
        return;
    }
    let mut out: Vec<TimelineItem> = Vec::with_capacity(items.len());
    let mut last_question_idx: Option<usize> = None;

    for item in items.drain(..) {
        match &item {
            TimelineItem::UserInputRequest { .. } => {
                last_question_idx = Some(out.len());
                out.push(item);
            }
            TimelineItem::UserMessage {
                text, attachments, ..
            } => {
                let mut collapsed = false;
                if attachments.is_empty()
                    && let Some(q_idx) = last_question_idx
                    && let Some(TimelineItem::UserInputRequest {
                        questions,
                        answered_map,
                        status,
                        ..
                    }) = out.get_mut(q_idx)
                {
                    let cleaned = clean_user_message_text(text);
                    if let Some(parsed) = match_question_answer_echo(&cleaned, questions, answered_map)
                    {
                        for (qid, ans) in parsed {
                            answered_map.entry(qid).or_insert(ans);
                        }
                        if is_runtime_request_pending(status) {
                            *status = "completed".to_owned();
                        }
                        collapsed = true;
                        last_question_idx = None;
                    }
                }
                if !collapsed {
                    last_question_idx = None;
                    out.push(item);
                }
            }
            TimelineItem::AssistantMessage { .. } => {
                last_question_idx = None;
                out.push(item);
            }
            _ => {
                out.push(item);
            }
        }
    }
    *items = out;
}

/// Reconciles `ApprovalRequest` and `UserInputRequest` timeline items against
/// `projection.runtimeRequests` (matching Electron's `derivePendingThreadRequests` and
/// `createQuestionHistoryProjector`), ensuring authoritative pending/resolved status,
/// `responseMode: "message"` capability, and recorded answer maps stay in sync.
pub fn reconcile_runtime_request_items(
    items: &mut [TimelineItem],
    requests: &[super::RuntimeRequestRecord],
) {
    if requests.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let (request_id, status, user_input_fields) = match item {
            TimelineItem::UserInputRequest {
                request_id,
                status,
                response_mode,
                answered_map,
                ..
            } => (request_id, status, Some((response_mode, answered_map))),
            TimelineItem::ApprovalRequest(req) => (&mut req.request_id, &mut req.status, None),
            _ => continue,
        };
        let Some(req) = requests.iter().rev().find(|r| r.id == *request_id) else {
            continue;
        };
        if let Some((response_mode, answered_map)) = user_input_fields {
            if let Some(mode) = req.response_mode() {
                *response_mode = Some(mode);
            } else if req.response_capability_type() == Some("not_resumable")
                && is_runtime_request_pending(status)
            {
                *status = "expired".to_owned();
            }
            if req.status == "resolved" {
                let ans = req.formatted_answers();
                if !ans.is_empty() {
                    *answered_map = ans;
                }
            }
        }
        if let Some(next_status) = req.resolved_status() {
            *status = next_status;
        }
    }
}

pub fn is_subagent_status_active(status: &str) -> bool {
    matches!(
        status,
        "queued" | "pending" | "starting" | "running" | "in_progress" | "waiting"
    )
}

pub fn is_subagent_status_settled(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "cancelled" | "interrupted")
}

fn set_if_non_empty(dst: &mut Option<String>, src: Option<&str>, trim: bool) {
    let val = if trim { src.map(str::trim) } else { src };
    if let Some(s) = val.filter(|s| !s.is_empty()) {
        *dst = Some(s.to_owned());
    }
}

/// Reconciles `TimelineItem::Subagent` entries with live `projection.subagents` records
/// (matching Electron's `SubagentTimelineLink`), so live status, progress, result, child thread,
/// provider driver, and start/completion timestamps stay current even when turn items are stale.
pub fn reconcile_subagent_items(
    items: &mut [TimelineItem],
    subagents: &[super::ProjectedSubagent],
) {
    if subagents.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let TimelineItem::Subagent(sub) = &*item else {
            continue;
        };
        let matched = sub
            .subagent_id
            .as_deref()
            .and_then(|sid| subagents.iter().rev().find(|s| s.id == sid))
            .or_else(|| {
                sub.child_thread_id.as_deref().and_then(|cid| {
                    subagents
                        .iter()
                        .rev()
                        .find(|s| s.child_thread_id.as_deref() == Some(cid))
                })
            });
        if let Some(rec) = matched {
            apply_projected_subagent_to_item(item, rec);
        }
    }
}

fn apply_projected_subagent_to_item(item: &mut TimelineItem, rec: &super::ProjectedSubagent) {
    let TimelineItem::Subagent(sub) = item else {
        return;
    };
    let SubagentItem {
        subagent_id,
        title,
        status,
        driver,
        provider_instance_id,
        origin,
        child_thread_id,
        progress,
        summary,
        started_at,
        completed_at,
        updated_at,
        ..
    } = &mut **sub;
    if subagent_id.is_none() && !rec.id.is_empty() {
        *subagent_id = Some(rec.id.clone());
    }
    if !rec.status.is_empty() {
        *status = rec.status.clone();
    }
    if let Some(t) = rec.title.as_deref().map(str::trim).filter(|t| !t.is_empty())
        && (title.is_empty() || title == "Subagent")
    {
        *title = super::format_subagent_display_title(t);
    }
    set_if_non_empty(driver, rec.driver.as_deref(), false);
    set_if_non_empty(
        provider_instance_id,
        rec.provider_instance_id.as_deref(),
        false,
    );
    set_if_non_empty(origin, rec.origin.as_deref(), false);
    set_if_non_empty(child_thread_id, rec.child_thread_id.as_deref(), false);
    set_if_non_empty(progress, rec.progress.as_deref(), true);
    set_if_non_empty(summary, rec.result.as_deref(), true);
    set_if_non_empty(started_at, rec.started_at.as_deref(), false);
    if let Some(ct) = rec.completed_at.as_deref().filter(|s| !s.is_empty()) {
        *completed_at = Some(ct.to_owned());
    } else if is_subagent_status_active(&rec.status) {
        *completed_at = None;
    }
    set_if_non_empty(updated_at, rec.updated_at.as_deref(), false);
}

#[cfg(test)]
pub fn extract_timeline(projection: &ThreadProjection) -> Vec<TimelineItem> {
    extract_timeline_with_runs(projection).0
}

/// Extracts all currently `queued` runs (with resolved user message text & attachments) plus the
/// latest active run ID (for steering / promoting queued runs) from a `ThreadProjection`.
pub fn extract_queued_runs_and_active(
    projection: &ThreadProjection,
) -> (Vec<QueuedRunItem>, Option<String>) {
    let mut queued = Vec::new();
    let mut active_run_id: Option<String> = None;
    for run in &projection.runs {
        if matches!(
            run.status.as_str(),
            "preparing" | "starting" | "running" | "waiting"
        ) && !run.id.is_empty()
        {
            active_run_id = Some(run.id.clone());
        }
        if run.status != "queued" || run.id.is_empty() {
            continue;
        }
        let msg_id = run.user_message_id.clone().unwrap_or_default();
        let msg = if !msg_id.is_empty() {
            projection.messages.iter().find(|m| m.id == msg_id)
        } else {
            None
        };
        queued.push(QueuedRunItem {
            run_id: run.id.clone(),
            message_id: msg_id,
            text: msg
                .map(|m| lower_line_notes(strip_context(&m.text), m.context.as_ref()))
                .unwrap_or_default(),
            attachments: msg.map(|m| m.attachments.clone()).unwrap_or_default(),
            created_at: run
                .created_at
                .clone()
                .or_else(|| msg.map(|m| m.updated_at.clone()))
                .unwrap_or_default(),
        });
    }
    (queued, active_run_id)
}

/// Extracts item IDs and message IDs for user messages whose `inputIntent` marks them as a
/// steer (`"steer"` or `"promoted_queued_to_steer"`), matching Electron's `TimelineUserMessageRow`.
pub fn extract_steered_message_ids(projection: &ThreadProjection) -> Vec<String> {
    let mut out = Vec::new();
    let collect = |raw: &Value, out: &mut Vec<String>| {
        let Some(obj) = raw.as_object() else {
            return;
        };
        if str_ref(obj, "type") != Some("user_message") {
            return;
        }
        let intent = str_ref(obj, "inputIntent").unwrap_or("");
        if matches!(intent, "steer" | "promoted_queued_to_steer") {
            if let Some(id) = str_non_empty(obj, "id") {
                out.push(id);
            }
            if let Some(mid) = str_non_empty(obj, "messageId") {
                out.push(mid);
            }
        }
    };
    if !projection.visible_turn_items.is_empty() {
        for projected in &projection.visible_turn_items {
            collect(&projected.item, &mut out);
        }
    } else {
        for raw in &projection.turn_items {
            collect(raw, &mut out);
        }
    }
    out
}

pub fn extract_history_page_items(
    page: &ThreadHistoryPage,
) -> (Vec<TimelineItem>, std::collections::HashMap<String, String>) {
    let empty_hidden = std::collections::HashMap::new();
    // V2 `/api/orchestration/threads/{id}/history` returns `OrchestrationV2ProjectedTurnItem`
    // wrappers (`{ visibility, sourceThreadId, sourceItemId, item: { id, type, ... } }`).
    let (mut items, run_ids) = collect_turn_items(
        page.items
            .iter()
            .map(|raw| raw.get("item").filter(|v| v.is_object()).unwrap_or(raw)),
        &page.messages,
        &empty_hidden,
    );
    collapse_answered_question_echo_messages(&mut items);
    normalize_compaction_items(&mut items, &run_ids);
    (items, run_ids)
}

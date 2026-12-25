#![forbid(unsafe_code)]

//! Everything that waits on the user, across all threads. Listing it answers nothing: an
//! approval is still given in its review, and the rest in its thread.

use rune::Tx;

use super::{AppState, WorkspaceTab};
use crate::client::RuntimeKey;
use crate::protocol::{ThreadShell, TimelineItem, is_runtime_request_pending, single_line_title};
use crate::ui::timeline::approval_title;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttentionKind {
    Approval,
    Question,
    Secret,
    Link,
    Handoff,
    Feedback,
    /// The thread waits, but what for hasn't loaded.
    Unloaded,
    Failed,
    /// A workflow's question, which is answered on the Automations page.
    Workflow,
}

/// One thing that waits on the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionItem {
    pub kind: AttentionKind,
    /// The thread it is in, or the run of a workflow.
    pub thread_id: String,
    pub request_id: String,
    /// "Command approval".
    pub what: String,
    /// The first line of what is asked.
    pub summary: String,
    /// It has been answered, and the server hasn't confirmed that yet.
    pub sending: bool,
}

impl AttentionItem {
    /// Names its row and the buttons in it.
    pub fn key(&self) -> String {
        format!("{}/{}", self.thread_id, self.request_id)
    }

    pub fn runtime_key(&self) -> RuntimeKey {
        RuntimeKey { thread_id: self.thread_id.clone(), request_id: self.request_id.clone() }
    }
}

fn first_line(text: &str) -> String {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned()
}

/// What a request is called while all r3 knows is its kind.
pub(super) fn request_name(kind: Option<&str>) -> String {
    match kind {
        Some("user_input" | "user-input") => "Question".to_owned(),
        Some("secret") => "Secret requested".to_owned(),
        Some("dynamic_tool_call" | "auth_refresh") | None => "Waiting for you".to_owned(),
        Some(kind) => approval_title(kind),
    }
}

fn first_of<'a>(texts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    texts.into_iter().flatten().map(first_line).find(|l| !l.is_empty()).unwrap_or_default()
}

/// What a request in a conversation asks, while it still does.
fn asked(item: &TimelineItem) -> Option<(AttentionKind, &str, String, String)> {
    use AttentionKind as K;
    let (kind, id, status, what, summary) = match item {
        TimelineItem::ApprovalRequest { request_id, request_kind, prompt, reason, status, .. } => (
            K::Approval,
            request_id,
            status,
            approval_title(request_kind),
            first_of([Some(prompt.as_str()), reason.as_deref()]),
        ),
        TimelineItem::UserInputRequest { request_id, questions, status, .. } => (
            K::Question,
            request_id,
            status,
            match questions.len() {
                0 | 1 => "Question".to_owned(),
                n => format!("{n} questions"),
            },
            first_of(questions.iter().flat_map(|q| [Some(q.question.as_str()), Some(q.header.as_str())])),
        ),
        TimelineItem::SecretRequest { id, label, reason, status, .. } => {
            let what = first_of([Some(label.as_str())]);
            let what = if what.is_empty() { "Secret".to_owned() } else { format!("Secret: {what}") };
            (K::Secret, id, status, what, first_line(reason))
        }
        TimelineItem::LinkRequest { id, label, reason, url, status, .. } => (
            K::Link,
            id,
            status,
            "Link request".to_owned(),
            first_of([label.as_deref(), Some(reason.as_str()), url.as_deref()]),
        ),
        TimelineItem::HandoffRequest { id, label, continuation_prompt, status } => (
            K::Handoff,
            id,
            status,
            "Handoff request".to_owned(),
            first_of([label.as_deref(), continuation_prompt.as_deref()]),
        ),
        TimelineItem::FeedbackRequest { id, summary, status } => {
            (K::Feedback, id, status, "Feedback request".to_owned(), first_line(summary))
        }
        _ => return None,
    };
    is_runtime_request_pending(status).then_some((kind, id.as_str(), what, summary))
}

impl AppState {
    /// What waits on the user, in every thread that isn't archived. The latest threads come
    /// first, and failures last.
    pub fn attention_items(&self) -> Vec<AttentionItem> {
        let mut threads: Vec<&ThreadShell> =
            self.threads.iter().filter(|t| t.deleted_at.is_none() && !t.is_archived()).collect();
        threads.sort_by(|a, b| b.inbox_sort_timestamp().cmp(a.inbox_sort_timestamp()));
        let mut items = Vec::new();
        let mut failed = Vec::new();
        for thread in threads {
            let before = items.len();
            self.push_asked(thread, &mut items);
            if items.len() > before {
                continue;
            }
            if let Some(item) = self.unloaded(thread) {
                if item.kind == AttentionKind::Failed { &mut failed } else { &mut items }.push(item);
            }
        }
        items.extend(self.workflows.questions.iter().map(|q| {
            let ask = q.ask();
            let reply = self.workflow_replies.get(&(q.run_id.clone(), q.name.clone()));
            AttentionItem {
                kind: AttentionKind::Workflow,
                thread_id: q.run_id.clone(),
                request_id: q.name.clone(),
                what: "Workflow question".to_owned(),
                summary: first_of([Some(ask.title.as_str()), ask.body.as_deref()]),
                sending: reply.is_some_and(|r| r.sending.is_some()),
            }
        }));
        items.extend(failed);
        items
    }

    fn push_asked(&self, thread: &ThreadShell, items: &mut Vec<AttentionItem>) {
        // A conversation nobody has open is as it was when it closed. Where the list says that
        // nothing is asked any more, someone answered since, maybe on another device. When the
        // shell names a specific pending runtime request id, verify the cached timeline still
        // contains it; if not, the cache is stale and we fall through to `unloaded(thread)`.
        let open = self.is_conversation_open(&thread.id);
        let shell_req_id = thread
            .pending_runtime_request
            .as_ref()
            .map(|r| r.request_id.as_str())
            .filter(|id| !id.is_empty());
        if !open && !thread.is_waiting_on_user() {
            return;
        }
        let slice = self
            .timelines
            .get(&thread.id)
            .map(crate::tracked::TrackedVec::as_slice)
            .unwrap_or(&[]);
        if !open
            && let Some(expected) = shell_req_id
            && !slice
                .iter()
                .any(|item| asked(item).is_some_and(|(_, id, ..)| id == expected))
        {
            return;
        }
        for item in slice {
            let Some((kind, id, what, summary)) = asked(item) else { continue };
            let key = RuntimeKey { thread_id: thread.id.clone(), request_id: id.to_owned() };
            if self.runtime_requests.dismissed.contains(&key) {
                continue;
            }
            items.push(AttentionItem {
                kind,
                sending: self.runtime_requests.sending.contains_key(&key),
                thread_id: key.thread_id,
                request_id: key.request_id,
                what,
                summary,
            });
        }
    }

    /// A thread that needs the user for something its conversation, as far as r3 has it,
    /// doesn't show.
    fn unloaded(&self, thread: &ThreadShell) -> Option<AttentionItem> {
        let (kind, what, summary) = if let Some(request) = &thread.pending_runtime_request {
            let what = request_name(request.request_kind.as_deref());
            (AttentionKind::Unloaded, what, "Open the thread to see what it asks.".to_owned())
        } else if thread.waits_on_user_action() {
            (
                AttentionKind::Unloaded,
                "Waiting for you".to_owned(),
                "Something in it needs you before it can go on.".to_owned(),
            )
        } else if thread.needs_attention()
            && thread.is_in_inbox()
            && !self.timelines.contains_key(&thread.id)
        {
            let why = first_of([thread.last_error.as_deref()]);
            let why = if why.is_empty() { "The last turn failed.".to_owned() } else { why };
            (AttentionKind::Failed, "Failed".to_owned(), why)
        } else {
            return None;
        };
        let request_id = thread.pending_runtime_request.as_ref().map(|r| r.request_id.clone());
        Some(AttentionItem {
            kind,
            thread_id: thread.id.clone(),
            request_id: request_id.filter(|id| !id.is_empty()).unwrap_or_else(|| "thread".to_owned()),
            what,
            summary,
            sending: false,
        })
    }

    /// The project and the thread, or the workflow, that asks.
    pub fn attention_source(&self, item: &AttentionItem) -> (String, String) {
        if item.kind == AttentionKind::Workflow {
            let run = self.workflows.runs.iter().find(|r| r.run_id == item.thread_id);
            let title = run.map_or("Workflow", |r| match r.title.trim() {
                "" => r.workflow.as_str(),
                title => title,
            });
            return ("Workflow".to_owned(), single_line_title(title));
        }
        let Some(thread) = self.thread_by_id(&item.thread_id) else {
            return (String::new(), "Thread".to_owned());
        };
        let project = self.project_for(&thread.project_id).map(|p| single_line_title(&p.title));
        let title = match thread.title.trim() {
            "" => "New thread".to_owned(),
            title => single_line_title(title),
        };
        (project.unwrap_or_default(), title)
    }

    /// Opens a thread from a dialog that lists some, wherever that thread shows.
    pub fn open_listed_thread(&mut self, thread_id: &str) {
        self.close_modals();
        self.open_resolved_thread_in_current_env(thread_id.to_owned(), false);
        if !self.on_threads_page() {
            self.switch_tab(WorkspaceTab::Chat);
        }
    }

    /// Goes to where a request is answered.
    pub fn open_attention_item(&mut self, item: &AttentionItem, tx: &mut Tx) {
        if item.kind == AttentionKind::Workflow {
            self.close_modals();
            self.switch_tab(WorkspaceTab::Automations);
        } else {
            self.open_listed_thread(&item.thread_id);
        }
        self.apply_pending_layout_effects(tx);
    }

    /// Opens the review of an approval from the inbox. If the thread is inactive and its shell
    /// disagrees with the cached request id, open the thread to refresh instead of reviewing stale data.
    pub fn review_attention_item(&mut self, item: &AttentionItem, tx: &mut Tx) {
        if item.kind != AttentionKind::Approval {
            return;
        }
        let key = item.runtime_key();
        if !self.is_approval_still_current(&key, false) {
            self.open_attention_item(item, tx);
            return;
        }
        self.review_approval_in_window(key, tx);
    }
}

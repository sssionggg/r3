#![forbid(unsafe_code)]

//! The issue open beside the list on the Issues page, read only.

use rune::{TextEdit, Tx};

use super::{AppState, WorkspaceTab, open_external_url};
use crate::client::{
    ClientCommand, IssueCommentCommand, IssueSetStateCommand, ThreadIssueLinkCommand,
};
use crate::protocol::{
    IssueComment, IssueDetail, IssueEntry, IssueLinkedPullRequest, IssueLinkedThread,
    PullRequestActor, ResolvedThreadPr, safe_external_url,
};
use crate::ui::prs_issues_view::{issue_row_key, shown_issues};

/// Issues kept in memory, so going back to one doesn't start from nothing.
const KEPT: usize = 40;
/// Byte budget across cached issue details (body + comments).
const MAX_ISSUE_DETAIL_BYTES: usize = 8 * 1024 * 1024;
const MAX_ISSUE_GEN_ENTRIES: usize = 128;

fn issue_detail_bytes(detail: &IssueDetail) -> usize {
    detail.body.len()
        + detail
            .comments
            .iter()
            .map(|c| c.body.len() + c.id.len())
            .sum::<usize>()
}

/// The issue that is open, and how loading it went.
#[derive(Clone, Debug)]
pub struct IssueView {
    /// What the server's answers name it by (project + tracker + host + scope + key).
    pub key: String,
    /// Monotonic generation of the latest `issues.detail` request dispatched for this view.
    pub generation: u64,
    /// As the list has it, which is all there is until the rest loads.
    pub entry: IssueEntry,
    pub loading: bool,
    pub error: Option<String>,
}

/// Stable cross-host tracker identity for deduplicating issue listings.
pub fn issue_identity(issue: &IssueEntry) -> (String, String, String, String) {
    (
        issue.tracker.to_ascii_lowercase(),
        issue.host.to_ascii_lowercase(),
        issue.scope.to_ascii_lowercase(),
        issue.key.to_ascii_lowercase(),
    )
}

/// What tells an issue view from all others, including project credential context so opening the
/// same issue via two projects keeps each project's detail and Start-thread target isolated.
pub fn issue_key(issue: &IssueEntry) -> String {
    [
        &issue.project_id,
        &issue.tracker,
        &issue.host,
        &issue.scope,
        &issue.key,
    ]
    .map(|p| p.to_ascii_lowercase())
    .join("|")
}

/// The title and the first message of a thread that works on an issue.
pub fn issue_thread_prompt(issue: &IssueEntry) -> (String, String) {
    (
        format!("{} {}", issue.display_key, issue.title),
        format!(
            "Investigate and resolve issue {} ({}): {}",
            issue.display_key, issue.scope, issue.title
        ),
    )
}

impl AppState {
    /// The rest of the open issue, once it has loaded.
    pub fn open_issue_detail(&self) -> Option<&IssueDetail> {
        self.issue_details.get(&self.issue_view.as_ref()?.key)
    }

    /// The open issue as it was last heard of.
    pub fn open_issue_entry(&self) -> Option<&IssueEntry> {
        let view = self.issue_view.as_ref()?;
        Some(self.issue_details.get(&view.key).map_or(&view.entry, |d| &d.summary))
    }

    pub fn is_issue_open(&self, issue: &IssueEntry) -> bool {
        self.issue_view.as_ref().is_some_and(|v| v.key == issue_key(issue))
    }

    pub fn open_issue(&mut self, issue: &IssueEntry) {
        if self.is_issue_open(issue) && self.issue_view.as_ref().is_some_and(|v| v.error.is_none()) {
            return;
        }
        self.issue_comment = TextEdit::default();
        self.issue_action_busy = None;
        self.issue_view = Some(IssueView {
            key: issue_key(issue),
            generation: 0,
            entry: issue.clone(),
            loading: false,
            error: None,
        });
        self.load_open_issue(false);
        self.load_open_issue_linked_threads();
    }

    /// Goes back to the list.
    pub fn close_issue(&mut self) {
        if let Some(view) = self.issue_view.take() {
            let row = issue_row_key(&view.entry);
            self.pending_focus_key = Some(row.clone());
            self.pending_scroll_to_key = Some((row, 20.0));
        }
    }

    /// Reads the open issue again, past what the server remembers of it when `fresh`.
    pub fn load_open_issue(&mut self, fresh: bool) {
        let live = self.connection.is_live() && self.bridge.is_some();
        let next_gen = if live {
            self.issue_detail_generation = self.issue_detail_generation.wrapping_add(1).max(1);
            Some(self.issue_detail_generation)
        } else {
            None
        };
        let Some(view) = self.issue_view.as_mut() else { return };
        view.error = None;
        view.loading = live;
        if let Some(generation) = next_gen {
            view.generation = generation;
            let key = view.key.clone();
            let project_id = view.entry.project_id.clone();
            let tracker = view.entry.tracker.clone();
            let host = view.entry.host.clone();
            let scope = view.entry.scope.clone();
            let issue_key = view.entry.key.clone();
            self.issue_detail_latest_gen.insert(key.clone(), generation);
            if self.issue_detail_latest_gen.len() > MAX_ISSUE_GEN_ENTRIES {
                let open = self.issue_view.as_ref().map(|v| v.key.as_str());
                self.issue_detail_latest_gen.retain(|k, _| {
                    self.issue_details.contains_key(k) || open == Some(k.as_str())
                });
            }
            if let Some(bridge) = self.bridge.as_ref() {
                bridge.send(ClientCommand::LoadIssueDetail {
                    key,
                    generation,
                    project_id,
                    tracker,
                    host,
                    scope,
                    issue_key,
                    fresh,
                });
            }
        }
    }

    pub fn refresh_open_issue(&mut self) {
        self.load_open_issue(true);
    }

    pub(super) fn issue_detail_loaded(&mut self, key: String, generation: u64, mut detail: IssueDetail) {
        if let Some(&latest) = self.issue_detail_latest_gen.get(&key)
            && generation != 0
            && generation < latest
        {
            return;
        }
        let view = self.issue_view.as_mut().filter(|v| {
            v.key == key && (generation == 0 || v.generation == 0 || v.generation == generation)
        });
        let listed = self.issues.iter_mut().find(|i| issue_key(i) == key);
        // The list knows which project it asked for; the tracker may not say.
        let known = view.as_ref().map(|v| &v.entry).or(listed.as_deref());
        if let Some(known) = known {
            let summary = &mut detail.summary;
            for (field, from) in [
                (&mut summary.project_id, &known.project_id),
                (&mut summary.project_title, &known.project_title),
                (&mut summary.host, &known.host),
            ] {
                if field.is_empty() {
                    field.clone_from(from);
                }
            }
        }
        if let Some(listed) = listed {
            // The row and the page say the same of it.
            listed.state = detail.summary.state.clone();
            listed.title.clone_from(&detail.summary.title);
        }
        if let Some(view) = view {
            view.loading = false;
            view.error = None;
        }
        self.issue_detail_order.retain(|k| k != &key);
        self.issue_detail_order.push_back(key.clone());
        self.issue_details.insert(key.clone(), detail);
        let mut total_bytes: usize = self.issue_details.values().map(issue_detail_bytes).sum();
        let open_key = self.issue_view.as_ref().map(|v| v.key.clone());
        let mut idx = 0;
        while (self.issue_details.len() > KEPT
            || (total_bytes > MAX_ISSUE_DETAIL_BYTES && self.issue_details.len() > 1))
            && idx < self.issue_detail_order.len()
        {
            let cand = &self.issue_detail_order[idx];
            if cand == &key || open_key.as_deref() == Some(cand.as_str()) {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.issue_detail_order.remove(idx)
                && let Some(removed) = self.issue_details.remove(&evict)
            {
                total_bytes = total_bytes.saturating_sub(issue_detail_bytes(&removed));
                self.issue_detail_latest_gen.remove(&evict);
            }
        }
    }

    pub(super) fn issue_detail_failed(&mut self, key: &str, generation: u64, error: String) {
        if let Some(&latest) = self.issue_detail_latest_gen.get(key)
            && generation != 0
            && generation < latest
        {
            return;
        }
        if let Some(view) = self.issue_view.as_mut().filter(|v| {
            v.key == key && (generation == 0 || v.generation == 0 || v.generation == generation)
        }) {
            view.loading = false;
            view.error = Some(error);
        }
    }

    /// Forgets the issues of a server that is no longer the one connected to.
    pub(super) fn forget_issue_details(&mut self) {
        self.issue_view = None;
        self.issue_comment = TextEdit::default();
        self.issue_action_busy = None;
        self.issue_linked_threads.clear();
        self.issue_linked_threads_loading.clear();
        self.issue_details.clear();
        self.issue_detail_latest_gen.clear();
    }

    pub fn load_open_issue_linked_threads(&mut self) {
        if !self.connection.is_live()
            || self.environment.capabilities.issue_linked_threads != Some(true)
        {
            return;
        }
        let Some(view) = self.issue_view.as_ref() else {
            return;
        };
        let entry = self
            .issue_details
            .get(&view.key)
            .map_or(&view.entry, |d| &d.summary);
        if entry.host.trim().is_empty()
            || entry.tracker.trim().is_empty()
            || entry.scope.trim().is_empty()
            || entry.key.trim().is_empty()
        {
            return;
        }
        let key = view.key.clone();
        self.issue_linked_threads_loading.insert(key.clone());
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::LoadIssueLinkedThreads {
                key,
                tracker: entry.tracker.clone(),
                host: entry.host.clone(),
                scope: entry.scope.clone(),
                issue_key: entry.key.clone(),
            });
        }
    }

    pub fn can_comment_open_issue(&self) -> bool {
        if !self.can("orchestration:operate") {
            return false;
        }
        let Some(detail) = self.open_issue_detail() else {
            return false;
        };
        if detail.writable == Some(false) {
            return false;
        }
        if detail.capabilities.as_ref().is_some_and(|c| !c.comment) {
            return false;
        }
        if detail.viewer_permissions.as_ref().is_some_and(|p| !p.comment) {
            return false;
        }
        true
    }

    /// Returns `(wire_state_name, button_label)` for closing or reopening the open issue.
    pub fn open_issue_next_state(&self) -> Option<(String, String)> {
        if !self.can("orchestration:operate") {
            return None;
        }
        let detail = self.open_issue_detail()?;
        if detail.writable == Some(false) {
            return None;
        }
        if detail.viewer_permissions.as_ref().is_some_and(|p| !p.set_state) {
            return None;
        }
        let closed = crate::ui::prs_issues_view::is_closed(&detail.summary);
        let target_cat = if closed { "open" } else { "closed" };
        if !detail.states.is_empty() {
            let target = detail
                .states
                .iter()
                .find(|st| st.category.eq_ignore_ascii_case(target_cat))?;
            let label = if target.name.eq_ignore_ascii_case("closed") {
                "Close issue".to_owned()
            } else if target.name.eq_ignore_ascii_case("open") {
                "Reopen issue".to_owned()
            } else {
                format!("Move to {}", target.name)
            };
            return Some((target.name.clone(), label));
        }
        if !self.connection.is_live() {
            return Some(if closed {
                ("open".to_owned(), "Reopen issue".to_owned())
            } else {
                ("closed".to_owned(), "Close issue".to_owned())
            });
        }
        None
    }

    pub fn send_issue_comment(&mut self) {
        let body = self.issue_comment.text.trim().to_owned();
        if body.is_empty() || !self.can_comment_open_issue() || self.issue_action_busy.is_some() {
            return;
        }
        let Some(view) = self.issue_view.as_ref() else {
            return;
        };
        let key = view.key.clone();
        let entry = self
            .issue_details
            .get(&key)
            .map_or(&view.entry, |d| &d.summary)
            .clone();
        if !self.connection.is_live() {
            if let Some(detail) = self.issue_details.get_mut(&key) {
                detail.comments.push(IssueComment {
                    id: format!("local-comment-{}", detail.comments.len() + 1),
                    author: Some(PullRequestActor {
                        login: "you".to_owned(),
                        name: None,
                    }),
                    body,
                    created_at: String::new(),
                    internal: false,
                });
                detail.summary.comment_count = detail.summary.comment_count.max(detail.comments.len());
            }
            self.issue_comment = TextEdit::default();
            self.set_notice_banner("Comment posted");
            return;
        }
        self.issue_action_busy = Some(format!("comment:{key}"));
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::CommentOnIssue(Box::new(IssueCommentCommand {
                key,
                project_id: entry.project_id,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
                body,
            })));
        }
    }

    pub fn toggle_open_issue_state(&mut self) {
        if self.issue_action_busy.is_some() {
            return;
        }
        let Some((target_state, _)) = self.open_issue_next_state() else {
            return;
        };
        let Some(view) = self.issue_view.as_ref() else {
            return;
        };
        let key = view.key.clone();
        let entry = self
            .issue_details
            .get(&key)
            .map_or(&view.entry, |d| &d.summary)
            .clone();
        if !self.connection.is_live() {
            let next_cat = if crate::ui::prs_issues_view::is_closed(&entry) {
                "open"
            } else {
                "closed"
            };
            if let Some(detail) = self.issue_details.get_mut(&key) {
                detail.summary.state.category = next_cat.to_owned();
                detail.summary.state.name = target_state.clone();
            }
            if let Some(listed) = self.issues.iter_mut().find(|i| issue_key(i) == key) {
                listed.state.category = next_cat.to_owned();
                listed.state.name = target_state.clone();
            }
            self.set_notice_banner(format!("Updated issue state to {target_state}"));
            return;
        }
        self.issue_action_busy = Some(format!("state:{key}"));
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::SetIssueState(Box::new(IssueSetStateCommand {
                key,
                project_id: entry.project_id,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
                state: target_state,
            })));
        }
    }

    pub fn link_active_thread_to_open_issue(&mut self) {
        if !self.connection.is_live() || !self.can("orchestration:operate") {
            return;
        }
        let Some(tid) = self
            .selected_thread
            .clone()
            .filter(|id| !self.draft_threads.contains(id))
        else {
            return;
        };
        let Some(entry) = self.open_issue_entry().cloned() else {
            return;
        };
        if entry.host.trim().is_empty()
            || entry.tracker.trim().is_empty()
            || entry.scope.trim().is_empty()
            || entry.key.trim().is_empty()
            || entry.project_id.trim().is_empty()
        {
            return;
        }
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::LinkThreadIssue(Box::new(ThreadIssueLinkCommand {
                thread_id: tid,
                project_id: entry.project_id,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
                url: entry.url,
                display_key: entry.display_key,
                title: entry.title,
                source: "manual".to_owned(),
            })));
        }
    }

    pub fn unlink_thread_from_open_issue(&mut self, thread_id: &str) {
        if !self.connection.is_live() || !self.can("orchestration:operate") {
            return;
        }
        let Some(entry) = self.open_issue_entry().cloned() else {
            return;
        };
        if entry.host.trim().is_empty() {
            return;
        }
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::UnlinkThreadIssue {
                thread_id: thread_id.to_owned(),
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
            });
        }
    }

    pub fn open_issue_linked_thread(&mut self, thread_id: String, tx: &mut Tx) {
        self.switch_tab(WorkspaceTab::Chat);
        self.open_resolved_thread_in_current_env(thread_id, false);
        self.apply_pending_layout_effects(tx);
    }

    pub(super) fn finish_issue_action_done(&mut self, key: &str, notice: String) {
        let was_comment = self
            .issue_action_busy
            .as_deref()
            .is_some_and(|b| b == format!("comment:{key}"));
        if self
            .issue_action_busy
            .as_deref()
            .is_some_and(|b| b.ends_with(key))
        {
            self.issue_action_busy = None;
        }
        if was_comment && self.issue_view.as_ref().is_some_and(|v| v.key == key) {
            self.issue_comment = TextEdit::default();
        }
        self.set_notice_banner(notice);
        if self.issue_view.as_ref().is_some_and(|v| v.key == key) {
            self.load_open_issue(true);
        }
    }

    pub(super) fn finish_issue_action_failed(&mut self, key: &str, error: String) {
        if self
            .issue_action_busy
            .as_deref()
            .is_some_and(|b| b.ends_with(key))
        {
            self.issue_action_busy = None;
        }
        let msg = self.humanize_server_error(&error);
        self.set_error_banner(msg);
    }

    pub(super) fn finish_issue_linked_threads(
        &mut self,
        key: &str,
        result: Result<Vec<IssueLinkedThread>, String>,
    ) {
        self.issue_linked_threads_loading.remove(key);
        if let Ok(threads) = result {
            self.issue_linked_threads.insert(key.to_owned(), threads);
        }
    }

    pub(super) fn finish_thread_issue_link(
        &mut self,
        _thread_id: &str,
        linked: bool,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                self.set_notice_banner(if linked {
                    "Linked thread to issue"
                } else {
                    "Unlinked thread from issue"
                });
                self.load_open_issue_linked_threads();
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    /// Asks again for what the last connection never answered, including issues opened while offline.
    pub(super) fn resume_open_issue(&mut self) {
        if self.issue_view.as_ref().is_some_and(|v| {
            v.loading || v.error.is_some() || !self.issue_details.contains_key(&v.key)
        }) {
            self.load_open_issue(false);
        }
    }

    /// Opens the issue `delta` rows further down the list, and says which row that is.
    pub fn step_open_issue(&mut self, delta: i32) -> Option<String> {
        let shown = shown_issues(self);
        let at = shown.iter().position(|i| self.is_issue_open(i));
        let next = match at {
            Some(at) => at.saturating_add_signed(delta as isize).min(shown.len().saturating_sub(1)),
            None => 0,
        };
        let issue = (*shown.get(next)?).clone();
        self.open_issue(&issue);
        Some(issue_row_key(&issue))
    }

    /// Writes the prompt for an issue in a new thread, or with ⌘ sends it from the background.
    pub fn start_issue_thread(&mut self, issue: &IssueEntry, tx: &mut Tx) {
        let (title, prompt) = issue_thread_prompt(issue);
        let mods = tx.mods();
        if mods.cmd || mods.ctrl {
            self.launch_thread_from_prompt(&issue.project_id, title, prompt);
        } else {
            self.prefill_thread_from_prompt(&issue.project_id, title, prompt, tx);
        }
    }

    /// Opens a pull request that an issue mentions: here, or with ⌘ on its host.
    pub fn open_issue_pull_request(&mut self, pr: &IssueLinkedPullRequest, tx: &mut Tx) {
        let url = safe_external_url(&pr.url);
        let mods = tx.mods();
        if mods.cmd || mods.ctrl {
            if let Some(url) = url {
                open_external_url(&url);
            }
            return;
        }
        let Some(entry) = self.open_issue_entry().cloned() else { return };
        let project_id = entry.project_id;
        let host = url
            .as_deref()
            .and_then(|u| url::Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .or_else(|| {
                (!entry.host.trim().is_empty()).then(|| entry.host.trim().to_ascii_lowercase())
            });
        let listed = self.pull_requests.iter().find(|p| {
            p.number == pr.number
                && p.repository.eq_ignore_ascii_case(&pr.repository)
                && match host.as_deref() {
                    Some(h) if !p.host.trim().is_empty() => p.host.trim().eq_ignore_ascii_case(h),
                    Some(h) => h.eq_ignore_ascii_case("github.com"),
                    None => true,
                }
        });
        let resolved = match listed {
            Some(entry) => crate::ui::prs_issues_view::make_resolved_pr_link(entry),
            None => ResolvedThreadPr {
                project_id,
                host,
                repository: pr.repository.clone(),
                number: pr.number,
                url: pr.url.clone(),
                state: Some(pr.state.clone()),
                is_draft: pr.is_draft,
                title: Some(pr.title.clone()),
                head_branch: None,
                base_branch: None,
                checks_state: None,
                review_decision: None,
                additions: None,
                deletions: None,
            },
        };
        self.switch_tab(WorkspaceTab::PullRequests);
        self.open_thread_pr(None, resolved);
        self.apply_pending_layout_effects(tx);
    }
}

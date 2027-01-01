#![forbid(unsafe_code)]

//! The issue open beside the list on the Issues page, read only.

use std::time::{Duration, Instant};

use rune::{TextEdit, Tx};

use super::{AppState, WorkspaceTab, open_external_url};
use crate::client::{
    ClientCommand, IssueCommentCommand, IssueSetStateCommand, ThreadIssueLinkCommand,
};
use crate::protocol::{
    IssueComment, IssueDetail, IssueEntry, IssueLinkedPullRequest, IssueLinkedThread,
    PullRequestActor, ResolvedThreadPr, safe_external_url,
};
use crate::ui::prs_issues_view::{issue_row_key, shown_env_issues};

/// Issues kept in memory, so going back to one doesn't start from nothing.
const KEPT: usize = 40;
/// Byte budget across cached issue details (body + comments).
const MAX_ISSUE_DETAIL_BYTES: usize = 8 * 1024 * 1024;
const MAX_ISSUE_GEN_ENTRIES: usize = 128;
/// Reopening a cached issue within this window reuses it without hitting the forge again.
const ISSUE_DETAIL_FRESH_SECS: u64 = 60;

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
    /// Owning environment ID (`None` = currently focused environment).
    pub environment_id: Option<String>,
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

    pub fn is_issue_open_in_env(&self, env_id: &str, issue: &IssueEntry) -> bool {
        self.issue_view.as_ref().is_some_and(|v| {
            v.key == issue_key(issue) && self.same_view_env(v.environment_id.as_deref(), Some(env_id))
        })
    }

    #[cfg(test)]
    pub fn open_issue(&mut self, issue: &IssueEntry) {
        self.open_issue_in_env(None, issue);
    }

    pub fn open_issue_in_env(&mut self, env_id: Option<String>, issue: &IssueEntry) {
        self.note_user_activity();
        let target_env = self.normalize_env_id(env_id.as_deref());
        if self.issue_view.as_ref().is_some_and(|v| {
            v.key == issue_key(issue)
                && self.same_view_env(v.environment_id.as_deref(), target_env.as_deref())
                && v.error.is_none()
        }) {
            return;
        }
        self.issue_comment = TextEdit::default();
        self.issue_action_busy = None;
        self.issue_view = Some(IssueView {
            key: issue_key(issue),
            environment_id: target_env,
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
        let (env_id, view_key) = match self.issue_view.as_ref() {
            Some(v) => (v.environment_id.clone(), v.key.clone()),
            None => return,
        };
        if fresh {
            self.clear_issue_rate_limit(env_id.as_deref());
        } else if self.issue_details.contains_key(&view_key) {
            let now = Instant::now();
            let loaded_at = if self.is_focused_env(env_id.as_deref()) {
                self.issue_detail_loaded_at.get(&view_key).copied()
            } else {
                env_id
                    .as_deref()
                    .and_then(|eid| self.other_servers.get(eid))
                    .and_then(|s| s.live.issue_detail_loaded_at.get(&view_key).copied())
            };
            let is_fresh = loaded_at.is_some_and(|at| {
                now.saturating_duration_since(at) < Duration::from_secs(ISSUE_DETAIL_FRESH_SECS)
            });
            if is_fresh || self.is_issue_env_rate_limited(env_id.as_deref(), now) {
                if let Some(view) = self.issue_view.as_mut() {
                    view.loading = false;
                    view.error = None;
                }
                return;
            }
        }
        let live = self.env_is_live(env_id.as_deref())
            && if self.is_focused_env(env_id.as_deref()) {
                self.bridge.is_some()
            } else {
                true
            };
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
            self.send_to_pr_env(
                env_id.as_deref(),
                ClientCommand::LoadIssueDetail {
                    key,
                    generation,
                    project_id,
                    tracker,
                    host,
                    scope,
                    issue_key,
                    fresh,
                },
            );
        }
    }

    pub fn refresh_open_issue(&mut self) {
        self.load_open_issue(true);
    }

    pub(super) fn issue_detail_loaded(&mut self, key: String, generation: u64, detail: IssueDetail) {
        self.issue_detail_loaded_in_env(None, key, generation, detail);
    }

    pub(super) fn issue_detail_loaded_in_env(
        &mut self,
        env_id: Option<&str>,
        key: String,
        generation: u64,
        mut detail: IssueDetail,
    ) {
        if let Some(&latest) = self.issue_detail_latest_gen.get(&key)
            && generation != 0
            && generation < latest
        {
            return;
        }
        let view_matches = self.issue_view.as_ref().is_some_and(|v| {
            v.key == key
                && self.same_view_env(v.environment_id.as_deref(), env_id)
                && (generation == 0 || v.generation == 0 || v.generation == generation)
        });
        let known_from_view = view_matches.then(|| self.issue_view.as_ref().unwrap().entry.clone());
        let known_from_list = self
            .issues_for_env(env_id)
            .iter()
            .find(|i| issue_key(i) == key)
            .cloned();
        // The list knows which project it asked for; the tracker may not say.
        if let Some(known) = known_from_view.as_ref().or(known_from_list.as_ref()) {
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
        if self.is_focused_env(env_id) {
            if let Some(listed) = self.issues.iter_mut().find(|i| issue_key(i) == key) {
                // The row and the page say the same of it.
                listed.state = detail.summary.state.clone();
                listed.title.clone_from(&detail.summary.title);
            }
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
            && let Some(listed) = server.live.issues.iter_mut().find(|i| issue_key(i) == key)
        {
            listed.state = detail.summary.state.clone();
            listed.title.clone_from(&detail.summary.title);
        }
        self.clear_issue_rate_limit(env_id);
        let now = Instant::now();
        if self.is_focused_env(env_id) {
            self.issue_detail_loaded_at.insert(key.clone(), now);
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            server.live.issue_detail_loaded_at.insert(key.clone(), now);
        }
        if view_matches && let Some(view) = self.issue_view.as_mut() {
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
                self.issue_detail_loaded_at.remove(&evict);
            }
        }
    }

    pub(super) fn issue_detail_failed(&mut self, key: &str, generation: u64, error: String) {
        self.issue_detail_failed_in_env(None, key, generation, error);
    }

    pub(super) fn issue_detail_failed_in_env(
        &mut self,
        env_id: Option<&str>,
        key: &str,
        generation: u64,
        error: String,
    ) {
        self.note_issue_rate_limit_error(env_id, &error);
        if let Some(&latest) = self.issue_detail_latest_gen.get(key)
            && generation != 0
            && generation < latest
        {
            return;
        }
        let matches = self.issue_view.as_ref().is_some_and(|v| {
            v.key == key
                && self.same_view_env(v.environment_id.as_deref(), env_id)
                && (generation == 0 || v.generation == 0 || v.generation == generation)
        });
        if matches && let Some(view) = self.issue_view.as_mut() {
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
        let Some(view) = self.issue_view.as_ref() else {
            return;
        };
        let env_id = view.environment_id.clone();
        if !self.env_is_live(env_id.as_deref())
            || self.env_capabilities(env_id.as_deref()).issue_linked_threads != Some(true)
        {
            return;
        }
        let entry = self
            .issue_details
            .get(&view.key)
            .map_or(&view.entry, |d| &d.summary)
            .clone();
        if entry.host.trim().is_empty()
            || entry.tracker.trim().is_empty()
            || entry.scope.trim().is_empty()
            || entry.key.trim().is_empty()
        {
            return;
        }
        let key = view.key.clone();
        self.issue_linked_threads_loading.insert(key.clone());
        self.send_to_pr_env(
            env_id.as_deref(),
            ClientCommand::LoadIssueLinkedThreads {
                key,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
            },
        );
    }

    pub fn can_comment_open_issue(&self) -> bool {
        let env_id = self.issue_view.as_ref().and_then(|v| v.environment_id.as_deref());
        if !self.env_can(env_id, "source-control:write") {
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
        let env_id = self.issue_view.as_ref().and_then(|v| v.environment_id.as_deref());
        if !self.env_can(env_id, "source-control:write") {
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
        if !self.env_is_live(env_id) {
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
        let env_id = view.environment_id.clone();
        let key = view.key.clone();
        let entry = self
            .issue_details
            .get(&key)
            .map_or(&view.entry, |d| &d.summary)
            .clone();
        if !self.env_is_live(env_id.as_deref()) {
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
        self.send_to_pr_env(
            env_id.as_deref(),
            ClientCommand::CommentOnIssue(Box::new(IssueCommentCommand {
                key,
                project_id: entry.project_id,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
                body,
            })),
        );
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
        let env_id = view.environment_id.clone();
        let key = view.key.clone();
        let entry = self
            .issue_details
            .get(&key)
            .map_or(&view.entry, |d| &d.summary)
            .clone();
        if !self.env_is_live(env_id.as_deref()) {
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
        self.send_to_pr_env(
            env_id.as_deref(),
            ClientCommand::SetIssueState(Box::new(IssueSetStateCommand {
                key,
                project_id: entry.project_id,
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
                state: target_state,
            })),
        );
    }

    pub fn link_active_thread_to_open_issue(&mut self) {
        let env_id = self.issue_view.as_ref().and_then(|v| v.environment_id.clone());
        if !self.is_focused_env(env_id.as_deref())
            || !self.connection.is_live()
            || !self.can("orchestration:operate")
        {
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
        let env_id = self.issue_view.as_ref().and_then(|v| v.environment_id.clone());
        if !self.env_is_live(env_id.as_deref()) || !self.env_can(env_id.as_deref(), "orchestration:operate") {
            return;
        }
        let Some(entry) = self.open_issue_entry().cloned() else {
            return;
        };
        if entry.host.trim().is_empty() {
            return;
        }
        self.send_to_pr_env(
            env_id.as_deref(),
            ClientCommand::UnlinkThreadIssue {
                thread_id: thread_id.to_owned(),
                tracker: entry.tracker,
                host: entry.host,
                scope: entry.scope,
                issue_key: entry.key,
            },
        );
    }

    pub fn open_issue_linked_thread(&mut self, thread_id: String, tx: &mut Tx) {
        let env_id = self.issue_view.as_ref().and_then(|v| v.environment_id.clone());
        if !self.is_focused_env(env_id.as_deref()) {
            self.ensure_pr_env_focused_for_thread_action(
                env_id.as_deref(),
                Some(thread_id.clone()),
                false,
            );
            self.switch_tab(WorkspaceTab::Chat);
            self.apply_pending_layout_effects(tx);
            return;
        }
        self.open_resolved_thread_in_current_env(thread_id, false);
        if !self.on_threads_page() {
            self.switch_tab(WorkspaceTab::Chat);
        }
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
        let shown = shown_env_issues(self);
        let at = shown
            .iter()
            .position(|i| self.is_issue_open_in_env(i.env_id, i.issue));
        let next = match at {
            Some(at) => at.saturating_add_signed(delta as isize).min(shown.len().saturating_sub(1)),
            None => 0,
        };
        let item = *shown.get(next)?;
        let env_id = (!item.env_id.is_empty()).then(|| item.env_id.to_owned());
        let issue = item.issue.clone();
        self.open_issue_in_env(env_id, &issue);
        Some(issue_row_key(&issue))
    }

    /// Writes the prompt for an issue in a new thread, or with ⌘ sends it from the background.
    pub fn start_issue_thread(&mut self, issue: &IssueEntry, tx: &mut Tx) {
        let env_id = self
            .issue_view
            .as_ref()
            .filter(|v| v.key == issue_key(issue))
            .and_then(|v| v.environment_id.clone());
        self.start_issue_thread_in_env(env_id, issue, tx);
    }

    pub fn start_issue_thread_in_env(
        &mut self,
        env_id: Option<String>,
        issue: &IssueEntry,
        tx: &mut Tx,
    ) {
        let (title, prompt) = issue_thread_prompt(issue);
        let mods = tx.mods();
        let background = mods.cmd || mods.ctrl;
        if !self.is_focused_env(env_id.as_deref())
            && !self.ensure_pr_env_focused_for_thread_action(env_id.as_deref(), None, background)
        {
            return;
        }
        if background {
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
        let issue_env = self.issue_view.as_ref().and_then(|v| v.environment_id.clone());
        let Some(entry) = self.open_issue_entry().cloned() else { return };
        let project_id = entry.project_id;
        let host = url
            .as_deref()
            .and_then(|u| url::Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .or_else(|| {
                (!entry.host.trim().is_empty()).then(|| entry.host.trim().to_ascii_lowercase())
            });
        let listed = self
            .pull_requests_for_env(issue_env.as_deref())
            .iter()
            .find(|p| {
                p.number == pr.number
                    && p.repository.eq_ignore_ascii_case(&pr.repository)
                    && match host.as_deref() {
                        Some(h) if !p.host.trim().is_empty() => p.host.trim().eq_ignore_ascii_case(h),
                        Some(h) => h.eq_ignore_ascii_case("github.com"),
                        None => true,
                    }
            })
            .cloned();
        let resolved = match listed {
            Some(entry) => crate::ui::prs_issues_view::make_resolved_pr_link(&entry),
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
                mergeability: None,
                rebase_required: None,
                additions: None,
                deletions: None,
            },
        };
        self.switch_tab(WorkspaceTab::PullRequests);
        self.open_thread_pr_in_env(None, issue_env, resolved);
        self.apply_pending_layout_effects(tx);
    }
}

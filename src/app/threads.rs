#![forbid(unsafe_code)]

use super::*;
use std::collections::HashSet;
use std::time::Instant;

use rune::{TextEdit, Tx};
use uuid::Uuid;

use crate::client::{
    ClientCommand, ComposerKind, LaunchThreadRequest, MessageDraft, ThreadMoveTarget,
};
use crate::protocol::{
    AuthPairingCredentialResult, ChatAttachmentSummary, ModelSelection, ProjectShell,
    PullRequestEntry, ResolvedThreadPr, ThreadGroup, ThreadLineage, ThreadShell, TimelineItem,
    now_iso8601_utc,
};

pub(super) struct OptimisticThreadSpec {
    pub(super) id: String,
    pub(super) project_id: String,
    pub(super) title: String,
    pub(super) generate_title: bool,
    pub(super) model_selection: ModelSelection,
    pub(super) runtime_mode: String,
    pub(super) interaction_mode: String,
    pub(super) use_worktree: bool,
    pub(super) worktree_base_ref: Option<String>,
    pub(super) branch: Option<String>,
    pub(super) worktree_path: Option<String>,
    pub(super) group: Option<ThreadGroup>,
    pub(super) lineage: Option<ThreadLineage>,
    pub(super) link_pr: Option<ResolvedThreadPr>,
    pub(super) msg_id: String,
    pub(super) shown_prompt: String,
    pub(super) draft: MessageDraft,
    pub(super) background: bool,
}

impl AppState {
    pub fn has_active_project(&self) -> bool {
        self.projects
            .iter()
            .any(|project| project.archived_at.is_none())
    }

    /// A folder called "scratch" can be an ordinary repository. Only the
    /// server's configured scratch directory can back "No project".
    pub fn is_project_scratch(&self, project: &ProjectShell) -> bool {
        self.scratch_workspace_root.as_deref().is_some_and(|root| {
            let root = root.trim_end_matches(['/', '\\']);
            !root.is_empty() && root == project.workspace_root.trim_end_matches(['/', '\\'])
        })
    }

    pub(super) fn draft_project(&self, requested: Option<&str>) -> Option<&ProjectShell> {
        let active = || self.projects.iter().filter(|p| p.archived_at.is_none());
        let by_id = |id: &str| active().find(|p| p.id == id);
        if let Some(id) = requested {
            return by_id(id);
        }
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        self.scoped_project_id
            .as_deref()
            .and_then(by_id)
            .or_else(|| {
                self.persisted
                    .last_project_by_env
                    .get(&focused_env)
                    .map(String::as_str)
                    .and_then(by_id)
                    .filter(|p| !self.is_project_scratch(p))
            })
            .or_else(|| {
                self.active_thread()
                    .and_then(|t| by_id(&t.project_id))
                    .filter(|p| !self.is_project_scratch(p))
            })
            .or_else(|| active().find(|p| !self.is_project_scratch(p)))
            .or_else(|| active().next())
    }

    fn use_scratch_project(&mut self, action: ScratchAction, id: String) {
        match action {
            ScratchAction::StartDraft => {
                self.start_new_draft_thread_for_project(Some(id), false);
                self.draft_is_for_pending_ask();
            }
            ScratchAction::ChangeDraft => self.set_draft_thread_project(Some(id)),
            ScratchAction::FromPicker => self.launch_new_thread_for_project(Some(id)),
        }
    }

    fn open_scratch_project(&mut self, action: ScratchAction) {
        if !self.can("orchestration:operate") {
            return;
        }
        if self.scratch_workspace_root.is_none() {
            self.set_notice_banner(
                "This server doesn’t offer a scratch folder. Choose a project instead.",
            );
            return;
        }
        if let Some(project) = self
            .projects
            .iter()
            .find(|p| p.archived_at.is_none() && self.is_project_scratch(p))
        {
            self.use_scratch_project(action, project.id.clone());
            return;
        }

        // The server creates the managed folder on first use. The project
        // subscription and the RPC reply can arrive in either order.
        let request_id = Uuid::new_v4().to_string();
        let timeout = std::time::Duration::from_secs(10);
        self.pending_scratch = Some(PendingScratch {
            request_id: request_id.clone(),
            project_id: None,
            source_thread: self.selected_thread.clone(),
            action,
            deadline: Instant::now() + timeout,
        });
        self.open_modal(ActiveModal::PreparingScratch);
        self.schedule_banner_wake(timeout);
        self.send_live(ClientCommand::EnsureScratchProject { request_id });
    }

    pub(super) fn reset_scratch(&mut self) {
        self.scratch_workspace_root = None;
        self.new_projects_root = None;
        self.add_project_base_directory = None;
        self.ghq_clone_layout = false;
        self.offered_source_control_providers.clear();
        self.source_control_discovery = None;
        self.source_control_discovery_loading = false;
        self.add_project.submitting = false;
        self.add_project.browse_loading = false;
        self.add_project.clone_lookup_loading = false;
        self.add_project.pending_open_project_id = None;
        self.add_project.pending_open_for_draft_id = None;
        self.pending_scratch = None;
        if self.active_modal == ActiveModal::PreparingScratch {
            self.active_modal = ActiveModal::None;
        }
    }

    pub fn poll_scratch(&mut self) -> bool {
        let Some(pending) = &self.pending_scratch else {
            return false;
        };
        if self.active_modal != ActiveModal::PreparingScratch {
            self.pending_scratch = None;
            return true;
        }
        if self.selected_thread != pending.source_thread || !self.can("orchestration:operate") {
            self.close_modals();
            return true;
        }
        if Instant::now() >= pending.deadline {
            self.close_modals();
            self.set_error_banner("The scratch folder didn’t load. Try again or choose a project.");
            return true;
        }
        let Some(project) = pending
            .project_id
            .as_deref()
            .and_then(|id| self.project_for(id))
        else {
            return false;
        };
        if project.archived_at.is_some() || !self.is_project_scratch(project) {
            self.close_modals();
            self.set_error_banner("The server returned a different folder. No thread was started.");
            return true;
        }
        let id = project.id.clone();
        let action = pending.action;
        self.close_modals();
        self.use_scratch_project(action, id);
        true
    }

    /// Keep the current project and pins first. The server's scratch folder
    /// gets a single "No project" entry, even after its project is registered.
    pub fn new_thread_picker_entries(&self) -> Vec<Option<&ProjectShell>> {
        let query = self.new_thread_search.text.trim().to_ascii_lowercase();
        let current = self.active_thread().map(|t| t.project_id.as_str());
        let matches_host =
            super::types::contains_ignore_ascii_case(&self.environment.label, &query);
        let mut projects: Vec<_> = self
            .projects
            .iter()
            .filter(|p| p.archived_at.is_none() && !self.is_project_scratch(p))
            .filter(|p| {
                matches_host
                    || super::types::contains_ignore_ascii_case(&p.title, &query)
                    || super::types::contains_ignore_ascii_case(&p.workspace_root, &query)
            })
            .collect();
        projects.sort_by(|a, b| {
            (Some(a.id.as_str()) != current, a.pinned_at.is_none())
                .cmp(&(Some(b.id.as_str()) != current, b.pinned_at.is_none()))
                .then_with(|| {
                    a.title
                        .bytes()
                        .map(|c| c.to_ascii_lowercase())
                        .cmp(b.title.bytes().map(|c| c.to_ascii_lowercase()))
                })
        });
        let mut entries: Vec<_> = projects.into_iter().map(Some).collect();
        if let Some(folder) = &self.scratch_workspace_root
            && (matches_host
                || "no project".contains(&query)
                || "scratch".contains(&query)
                || "without a project".contains(&query)
                || super::types::contains_ignore_ascii_case(folder, &query))
        {
            let preferred = entries
                .iter()
                .take_while(|entry| {
                    entry.is_some_and(|p| Some(p.id.as_str()) == current || p.pinned_at.is_some())
                })
                .count();
            let scratch_selected = current
                .and_then(|pid| self.project_for(pid))
                .is_some_and(|p| self.is_project_scratch(p));
            let position = if scratch_selected {
                0
            } else {
                preferred.max(1).min(entries.len())
            };
            entries.insert(position, None);
        }
        entries
    }

    pub fn new_thread_move(&mut self, delta: isize, tx: &mut Tx) {
        let entries = self.new_thread_picker_entries();
        let next = step_selection(self.new_thread_selected_idx, entries.len(), delta);
        if let Some(entry) = entries.get(next) {
            tx.scroll_into_view(if entry.is_none() {
                "new-thread-no-project".to_owned()
            } else {
                format!("new-thread-proj-{next}")
            });
        }
        self.new_thread_selected_idx = next;
    }

    pub fn new_thread_accept_selected(&mut self) {
        let entries = self.new_thread_picker_entries();
        if entries.is_empty() {
            return;
        }
        let idx = self.new_thread_selected_idx.min(entries.len() - 1);
        let project_id = entries[idx].as_ref().map(|p| p.id.clone());
        self.launch_new_thread_for_project(project_id);
    }

    pub fn is_active_thread_draft_hero(&self) -> bool {
        let Some(thr) = self.active_thread() else {
            return false;
        };
        self.draft_threads.contains(&thr.id)
            && !self.loading_threads.contains(&thr.id)
            && !thr.is_busy()
            && self.active_timeline().is_empty()
    }

    pub fn is_draft_thread_no_project(&self, thread_id: &str) -> bool {
        self.thread_by_id(thread_id)
            .and_then(|t| self.project_for(&t.project_id))
            .is_some_and(|project| self.is_project_scratch(project))
    }

    pub fn draft_thread_uses_worktree(&self, thread_id: &str) -> bool {
        if self.is_draft_thread_no_project(thread_id) {
            return false;
        }
        self.draft_thread_worktree
            .get(thread_id)
            .copied()
            .unwrap_or(self.new_thread_worktree)
    }

    pub fn draft_hero_environment_label(&self) -> String {
        if !self.environment.label.trim().is_empty() {
            return self.environment.label.trim().to_owned();
        }
        if let Some(env) = self
            .persisted
            .active_environment_id
            .as_deref()
            .and_then(|id| self.persisted.saved_environments.iter().find(|e| e.id == id))
            .or_else(|| self.persisted.saved_environments.first())
            && !env.label.trim().is_empty()
        {
            return env.label.trim().to_owned();
        }
        "Local".to_owned()
    }

    pub fn start_new_draft_thread(&mut self) {
        self.start_new_draft_thread_for_project(None, false);
    }

    pub fn start_new_draft_thread_for_project(
        &mut self,
        project_id: Option<String>,
        no_project: bool,
    ) {
        if !self.can("orchestration:operate") {
            if self.connection.is_live() {
                self.set_notice_banner(
                    "This session is read-only. You need write access to start a thread.",
                );
            } else {
                self.open_modal(ActiveModal::Connect);
            }
            return;
        }
        if no_project {
            self.open_scratch_project(ScratchAction::StartDraft);
            return;
        }
        self.close_modals();
        self.active_tab = WorkspaceTab::Chat;
        self.thread_filter = ThreadFilter::Active;

        // Reuse the current untouched empty draft so repeated Compose / ⌘N clicks never spam drafts.
        if self.is_active_thread_draft_hero()
            && self.composer.text.trim().is_empty()
            && self.composer_attachments.is_empty()
            && self.pending_thread_pr_link.is_none()
            && self.pending_composer_prefill.is_none()
        {
            if let Some(pid) = project_id {
                self.set_draft_thread_project(Some(pid));
            }
            self.request_focus_composer();
            return;
        }

        let explicit_project = project_id.is_some();
        let Some(project) = self.draft_project(project_id.as_deref()).cloned() else {
            self.open_modal(ActiveModal::NewThread);
            return;
        };

        let is_scratch = self.is_project_scratch(&project);
        if explicit_project && !is_scratch {
            let env = self.environment.environment_id.clone();
            self.remember_last_project(&env, &project.id);
        }
        let model_selection = self.preferred_new_thread_model(&project);
        let runtime_mode = self.new_thread_runtime_mode.clone();
        let use_worktree = !is_scratch && self.new_thread_worktree;
        let pending_pr = self.pending_thread_pr_link.take();
        let pending_prefill = self.pending_composer_prefill.take();
        self.create_or_launch_thread(
            project,
            String::new(),
            model_selection,
            runtime_mode,
            use_worktree,
            None,
            None,
            pending_prefill,
            pending_pr,
        );
    }

    pub fn set_draft_thread_project(&mut self, project_id: Option<String>) {
        self.draft_hero_project_menu_open = false;
        self.draft_hero_base_menu_open = false;
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if !self.draft_threads.contains(&tid) {
            return;
        }
        let Some(pid) = project_id else {
            self.open_scratch_project(ScratchAction::ChangeDraft);
            return;
        };
        let Some(project) = self.draft_project(Some(&pid)).cloned() else {
            return;
        };
        let is_scratch = self.is_project_scratch(&project);
        if !is_scratch {
            let env = self.environment.environment_id.clone();
            self.remember_last_project(&env, &project.id);
        }
        let model = self.preferred_new_thread_model(&project);
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == tid) {
            t.project_id = project.id.clone();
            if t.model_selection.model.is_empty() {
                *t.model_selection = model;
            }
        }
        let use_worktree = !is_scratch && self.new_thread_worktree;
        self.draft_thread_worktree.insert(tid.clone(), use_worktree);
        // The base picked was a branch of the other project.
        self.draft_thread_base_ref.remove(&tid);
        self.sync_active_workspace();
        self.ensure_active_workspace_snapshot(false);
        self.request_focus_composer();
    }

    pub fn toggle_draft_thread_worktree(&mut self) {
        self.draft_hero_base_menu_open = false;
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if !self.draft_threads.contains(&tid) || self.is_draft_thread_no_project(&tid) {
            return;
        }
        let next = !self.draft_thread_uses_worktree(&tid);
        self.set_new_thread_worktree(next);
        self.draft_thread_worktree.insert(tid.clone(), next);
        if !self.connection.is_live()
            && let Some(t) = self.threads.iter_mut().find(|t| t.id == tid)
        {
            let root = self
                .projects
                .iter()
                .find(|p| p.id == t.project_id)
                .map(|p| p.workspace_root.clone())
                .unwrap_or_default();
            t.branch = Some(Box::<str>::from(if next {
                "worktree/new-task"
            } else {
                "main"
            }));
            t.worktree_path = next.then(|| format!("{root}-wt").into_boxed_str());
        }
        self.sync_active_workspace();
        self.request_focus_composer();
    }

    pub fn draft_thread_base_ref_candidates(&self, thread_id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut push_unique = |val: &str| {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        };
        if let Some(pid) = self.thread_by_id(thread_id).map(|t| t.project_id.clone()) {
            let cur = self.resolve_worktree_base_ref(&pid, Some(thread_id), None);
            push_unique(&cur);
            if self
                .active_thread()
                .is_some_and(|t| t.project_id == pid)
            {
                for r in &self.vcs_refs {
                    if r.is_default {
                        push_unique(&r.name);
                    }
                }
                for r in &self.vcs_refs {
                    push_unique(&r.name);
                }
            }
            for pr in &self.pull_requests {
                if pr.project_id == pid {
                    push_unique(&pr.base_branch);
                }
            }
        }
        push_unique("main");
        out
    }

    /// Resolves the best Git `baseRef` for a PR's `head_branch`: prefers an exact local/remote ref
    /// already present in `vcs_refs`, then `origin/<head_branch>`, otherwise `<head_branch>`.
    pub fn resolve_pr_head_base_ref(&self, head_branch: &str) -> String {
        let head = head_branch.trim();
        if self.vcs_refs.iter().any(|r| r.name == head) {
            return head.to_owned();
        }
        let remote = format!("origin/{head}");
        if self.vcs_refs.iter().any(|r| r.name == remote) {
            return remote;
        }
        head.to_owned()
    }

    /// Matching pull requests for the draft thread's project whose `#number`, `title`, or
    /// `head_branch` matches `query`, returning `(number, title, head_branch, base_ref, state, is_draft)`.
    pub fn draft_base_pr_matches(
        &self,
        thread_id: &str,
        query: &str,
    ) -> Vec<(u64, String, String, String, String, bool)> {
        let Some(pid) = self.thread_by_id(thread_id).map(|t| t.project_id.clone()) else {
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
            let base_ref = self.resolve_pr_head_base_ref(head);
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

        for pr in &self.pull_requests {
            let belongs = pr.project_id == pid || self.resolved_pr_project(pr).0 == pid;
            if belongs {
                consider(pr.number, &pr.title, &pr.head_branch, &pr.state, pr.is_draft);
            }
        }
        for thr in &self.threads {
            if thr.project_id != pid {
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

        matches.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| {
                    let a_open = a.5.eq_ignore_ascii_case("open");
                    let b_open = b.5.eq_ignore_ascii_case("open");
                    b_open.cmp(&a_open)
                })
                .then_with(|| b.1.cmp(&a.1))
        });
        let cap = if q_raw.is_empty() { 5 } else { 12 };
        matches
            .into_iter()
            .take(cap)
            .map(|(_, num, title, head, base_ref, state, is_draft)| {
                (num, title, head, base_ref, state, is_draft)
            })
            .collect()
    }

    pub fn toggle_draft_base_menu(&mut self, tx: &mut Tx) {
        self.clear_active_tooltip();
        self.draft_hero_project_menu_open = false;
        let next = !self.draft_hero_base_menu_open;
        self.draft_hero_base_menu_open = next;
        self.draft_hero_base_search = TextEdit::new("");
        self.draft_hero_base_cursor = 0;
        if next {
            self.draft_hero_base_search.focused = true;
            tx.focus("draft-hero-base-search", false);
            if self.vcs_refs.is_empty() {
                self.refresh_vcs();
            }
            if let Some(pid) = self.active_thread().map(|t| t.project_id.clone())
                && !pid.is_empty()
                && !self
                    .pull_requests
                    .iter()
                    .any(|pr| pr.project_id == pid || self.resolved_pr_project(pr).0 == pid)
            {
                self.send_live(ClientCommand::LoadPullRequests {
                    state: "open".to_owned(),
                    project_id: Some(pid),
                    project_ids: Vec::new(),
                    limit: 99,
                    cursors: HashMap::new(),
                    page: 0,
                    merge: true,
                    refresh_epoch: 0,
                });
            }
        } else {
            self.request_focus_composer();
            self.apply_pending_layout_effects(tx);
        }
    }

    pub fn set_draft_thread_base_ref(&mut self, base_ref: String) {
        self.draft_hero_base_menu_open = false;
        self.draft_hero_base_search = TextEdit::new("");
        self.draft_hero_base_cursor = 0;
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let cleaned = base_ref.trim().to_owned();
        if !cleaned.is_empty() {
            self.draft_thread_base_ref.insert(tid, cleaned);
        }
        self.request_focus_composer();
    }

    pub fn toggle_draft_thread_runtime_mode(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let next = if self
            .thread_by_id(&tid)
            .is_some_and(|t| t.runtime_mode == "full-access")
        {
            "approval-required"
        } else {
            "full-access"
        };
        self.set_new_thread_supervised(next == "approval-required");
        self.set_runtime_mode(next);
        self.request_focus_composer();
    }

    pub fn launch_new_thread_for_project(&mut self, project_id: Option<String>) {
        if !self.can("orchestration:operate") {
            return;
        }
        if project_id.is_none() {
            self.open_scratch_project(ScratchAction::FromPicker);
            return;
        }
        let Some(project) = self.draft_project(project_id.as_deref()).cloned() else {
            self.open_modal(ActiveModal::NewThread);
            return;
        };
        if !self.is_project_scratch(&project) {
            let env = self.environment.environment_id.clone();
            self.remember_last_project(&env, &project.id);
        }
        self.submit_new_thread_in_project(project);
    }

    fn submit_new_thread_in_project(&mut self, project: ProjectShell) {
        let model_selection = self.preferred_new_thread_model(&project);
        let prompt = self.new_thread_prompt.text.trim().to_owned();
        let raw_title = self.new_thread_title.text.trim().to_owned();
        let runtime_mode = self.new_thread_runtime_mode.clone();
        let use_worktree = !self.is_project_scratch(&project) && self.new_thread_worktree;
        self.active_modal = ActiveModal::None;
        self.new_thread_title = TextEdit::new("");
        self.new_thread_prompt = TextEdit::new("");
        self.new_thread_search = TextEdit::new("");

        let pending_pr = self.pending_thread_pr_link.take();
        let pending_prefill = self.pending_composer_prefill.take();
        self.create_or_launch_thread(
            project,
            raw_title,
            model_selection,
            runtime_mode,
            use_worktree,
            None,
            (!prompt.is_empty()).then_some(Words::User(prompt)),
            pending_prefill,
            pending_pr,
        );
    }

    pub(super) fn new_local_thread_id(&self) -> String {
        if self.connection.is_live() {
            format!("thread-{}", Uuid::new_v4())
        } else {
            format!("local-thr-{}", Uuid::new_v4())
        }
    }

    pub(super) fn local_user_message(
        message_id: String,
        text: String,
        attachments: Vec<ChatAttachmentSummary>,
    ) -> TimelineItem {
        TimelineItem::UserMessage {
            id: format!("local-{message_id}"),
            message_id,
            text,
            attachments,
            timestamp: "now".to_owned(),
            automation: None,
        }
    }

    /// Selects a newly launching thread without emitting a premature `SelectThread` RPC before
    /// `launchThread` returns its projection and subscription.
    pub(super) fn select_launching_thread(&mut self, thread_id: &str) {
        self.draft_threads.insert(thread_id.to_owned());
        self.select_thread(thread_id.to_owned());
        self.draft_threads.remove(thread_id);
    }

    /// Inserts an optimistic thread shell and user message on frame 0 and, when connected,
    /// tracks the in-flight launch and dispatches `LaunchThread`.
    pub(super) fn spawn_optimistic_thread(&mut self, spec: OptimisticThreadSpec) {
        let live = self.connection.is_live();
        let now = now_iso8601_utc();
        let thr = ThreadShell {
            id: spec.id.clone(),
            project_id: spec.project_id.clone(),
            title: spec.title.clone(),
            model_selection: Box::new(spec.model_selection.clone()),
            runtime_mode: spec.runtime_mode.clone(),
            interaction_mode: spec.interaction_mode.clone(),
            branch: spec.branch.map(String::into_boxed_str),
            worktree_path: spec.worktree_path.map(String::into_boxed_str),
            group: spec.group.clone().map(Box::new),
            lineage: spec.lineage.map(Box::new),
            status: if live {
                "starting".to_owned()
            } else {
                "running".to_owned()
            },
            item_count: 1,
            updated_at: now.clone(),
            created_at: now,
            ..ThreadShell::default()
        };
        self.threads.insert(0, thr);
        self.optimistic_running_threads
            .insert(spec.id.clone(), Instant::now());
        self.timelines.insert(
            spec.id.clone(),
            vec![Self::local_user_message(
                spec.msg_id.clone(),
                spec.shown_prompt,
                spec.draft.attachments.clone(),
            )],
        );
        if let Some(pr) = spec.link_pr.as_ref() {
            self.apply_pr_link_local_only(&spec.id, pr.clone());
        }
        if spec.background {
            self.background_launched_threads.insert(spec.id.clone());
        }
        if live {
            if spec.use_worktree {
                self.pending_worktree_base.insert(
                    spec.id.clone(),
                    spec.worktree_base_ref
                        .clone()
                        .unwrap_or_else(|| "HEAD".to_owned()),
                );
            }
            self.in_flight_launches.insert(
                spec.id.clone(),
                InFlightLaunch {
                    was_draft: true,
                    was_forked_worktree: false,
                    use_worktree: spec.use_worktree,
                    worktree_base_ref: spec.worktree_base_ref.clone(),
                    link_pr: spec.link_pr.clone(),
                    restore_title: (spec.generate_title && spec.title != "New thread")
                        .then(|| ("New thread".to_owned(), spec.title.clone())),
                    draft: spec.draft.clone(),
                },
            );
            let launch_id = spec.id.clone();
            self.send_live(ClientCommand::LaunchThread(Box::new(LaunchThreadRequest {
                thread_id: Some(spec.id),
                reuse_existing_thread: false,
                project_id: spec.project_id,
                title: spec.title,
                generate_title: spec.generate_title,
                model_selection: spec.model_selection,
                runtime_mode: spec.runtime_mode,
                interaction_mode: spec.interaction_mode,
                use_worktree: spec.use_worktree,
                worktree_base_ref: spec.worktree_base_ref,
                group: spec.group,
                initial_prompt: Some(spec.draft.text),
                initial_message_id: Some(spec.msg_id),
                attachments: spec.draft.attachments,
                context_threads: spec.draft.context_threads,
                link_pr: spec.link_pr,
                background: spec.background,
            })));
            // Register the optimistic running thread in `work_news` immediately so even a fast
            // completion on the very first `ThreadUpdated` is tracked as a live transition.
            self.note_thread_news(Some(&launch_id), Instant::now());
        }
        self.master_feed.bump();
    }

    /// Ensures `parent` belongs to a sidebar thread group (assigning and syncing a new one if
    /// needed) and returns that group.
    fn ensure_parent_thread_group(&mut self, parent: &ThreadShell) -> ThreadGroup {
        if let Some(group) = parent.group.as_deref().cloned() {
            return group;
        }
        let group = ThreadGroup {
            id: format!("grp-{}", Uuid::new_v4()),
            name: if parent.title.trim().is_empty() {
                "Thread group".to_owned()
            } else {
                parent.title.clone()
            },
        };
        if let Some(p_mut) = self.threads.iter_mut().find(|t| t.id == parent.id) {
            p_mut.group = Some(Box::new(group.clone()));
        }
        self.send_live_for_thread(
            &parent.id,
            ClientCommand::SetThreadGroup {
                thread_id: parent.id.clone(),
                group: Some(group.clone()),
            },
        );
        group
    }

    fn parent_context_ref(&self, parent: &ThreadShell) -> Option<(String, String, String)> {
        if !self.connection.is_live()
            || self.draft_threads.contains(&parent.id)
            || self.environment.environment_id.trim().is_empty()
        {
            return None;
        }
        let parent_title = if parent.title.trim().is_empty() {
            "Parent thread".to_owned()
        } else {
            parent.title.clone()
        };
        Some((
            self.environment.environment_id.clone(),
            parent.id.clone(),
            parent_title,
        ))
    }

    /// Resolves a non-empty Git `baseRef` for `workspaceStrategy: { type: "worktree" }`.
    /// Server `ThreadLaunchService` rejects worktree launches when `baseRef` is omitted.
    pub(crate) fn resolve_worktree_base_ref(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        link_pr: Option<&ResolvedThreadPr>,
    ) -> String {
        if let Some(tid) = thread_id
            && let Some(explicit) = self.draft_thread_base_ref.get(tid)
            && !explicit.trim().is_empty()
        {
            return explicit.trim().to_owned();
        }
        if let Some(pr) = link_pr
            && let Some(base) = pr.base_branch.as_deref().map(str::trim)
            && !base.is_empty()
        {
            return base.to_owned();
        }
        if let Some(tid) = thread_id
            && let Some(thr) = self.thread_by_id(tid)
        {
            for pr in thr.active_pull_requests() {
                if let Some(base) = pr.base_branch.as_deref().map(str::trim)
                    && !base.is_empty()
                {
                    return base.to_owned();
                }
            }
        }
        let vcs_matches_project = self
            .active_thread()
            .is_some_and(|t| t.project_id == project_id);
        if vcs_matches_project && !self.vcs_refs.is_empty() {
            if let Some(def) = self
                .vcs_refs
                .iter()
                .find(|r| r.is_default && !r.name.trim().is_empty())
            {
                return def.name.trim().to_owned();
            }
            for preferred in ["main", "master", "origin/main", "origin/master"] {
                if let Some(r) = self.vcs_refs.iter().find(|r| r.name == preferred) {
                    return r.name.clone();
                }
            }
        }
        if let Some(cached) = self
            .project_default_branches
            .get(project_id)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return cached.to_owned();
        }
        if let Some(base) = self
            .pull_requests
            .iter()
            .find(|p| p.project_id == project_id && !p.base_branch.trim().is_empty())
            .map(|p| p.base_branch.trim().to_owned())
        {
            return base;
        }
        if vcs_matches_project
            && let Some(cur) = self
                .vcs_refs
                .iter()
                .find(|r| r.current && !r.name.trim().is_empty())
        {
            return cur.name.trim().to_owned();
        }
        "HEAD".to_owned()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn create_or_launch_thread(
        &mut self,
        project: ProjectShell,
        raw_title: String,
        model_selection: ModelSelection,
        runtime_mode: String,
        use_worktree: bool,
        group: Option<crate::protocol::ThreadGroup>,
        initial_prompt: Option<Words>,
        prefill: Option<String>,
        link_pr: Option<ResolvedThreadPr>,
    ) -> Option<String> {
        let prompt_clean = match initial_prompt {
            Some(Words::User(p)) if !p.trim().is_empty() => Some(Words::User(p.trim().to_owned())),
            Some(Words::Panel(p)) if !p.trim().is_empty() => {
                Some(Words::Panel(p.trim().to_owned()))
            }
            _ => None,
        };
        // A user can start typing before choosing their first project. Carry that
        // prompt into the draft without sending it as part of the project choice.
        let prefill = prefill.or_else(|| {
            (self.selected_thread.is_none()
                && prompt_clean.is_none()
                && !self.composer.text.trim().is_empty())
            .then(|| crate::composer_md::to_markdown(&self.composer))
        });
        if self.needs_server_to_send() {
            return None;
        }

        let live = self.connection.is_live();
        let id = self.new_local_thread_id();
        let msg_id = if live {
            Uuid::new_v4().to_string()
        } else {
            format!("u-{id}")
        };
        // What the agent gets has the guide to r3's interface after it when the prompt starts
        // with `/ui`.
        let (prompt_clean, prompt_sent) = match prompt_clean {
            Some(words) => {
                let (shown, sent) = self.message_for_agent(&id, &msg_id, words, false);
                (Some(shown), sent)
            }
            None => (None, String::new()),
        };
        let has_explicit_title = super::composer_state::has_explicit_thread_title(&raw_title);
        let title = if has_explicit_title {
            raw_title.trim().to_owned()
        } else if let Some(ref p) = prompt_clean {
            super::composer_state::derive_title_seed(p, &[], 60)
                .unwrap_or_else(|| "New thread".to_owned())
        } else {
            "New thread".to_owned()
        };
        let worktree_base_ref = use_worktree
            .then(|| self.resolve_worktree_base_ref(&project.id, None, link_pr.as_ref()));

        let demo_prompt = match prompt_clean {
            Some(prompt) if live => {
                // Non-empty initial prompt: switch immediately on frame 0 with optimistic
                // UserMessage + `starting` status and launch+dispatch in ONE WS RPC.
                self.spawn_optimistic_thread(OptimisticThreadSpec {
                    id: id.clone(),
                    project_id: project.id,
                    title,
                    generate_title: !has_explicit_title,
                    model_selection,
                    runtime_mode,
                    interaction_mode: "default".to_owned(),
                    use_worktree,
                    worktree_base_ref,
                    branch: None,
                    worktree_path: None,
                    group,
                    lineage: None,
                    link_pr,
                    msg_id,
                    shown_prompt: prompt,
                    draft: MessageDraft::text_only(ComposerKind::Main, prompt_sent),
                    background: false,
                });
                self.active_tab = WorkspaceTab::Chat;
                self.thread_filter = ThreadFilter::Active;
                self.select_launching_thread(&id);
                return Some(id);
            }
            other => other,
        };

        let now = now_iso8601_utc();
        let thr = ThreadShell {
            id: id.clone(),
            project_id: project.id,
            title,
            model_selection: Box::new(model_selection),
            runtime_mode,
            interaction_mode: "default".to_owned(),
            branch: (!live).then(|| {
                Box::<str>::from(if use_worktree {
                    "worktree/new-task"
                } else {
                    "main"
                })
            }),
            worktree_path: (!live && use_worktree)
                .then(|| format!("{}-wt", project.workspace_root).into_boxed_str()),
            group: group.map(Box::new),
            status: "idle".to_owned(),
            updated_at: now.clone(),
            created_at: now,
            ..ThreadShell::default()
        };
        self.threads.insert(0, thr);

        // Picking a pull request picks its base too. Any other base is worked out on sending, from
        // the branches of the project the draft is in by then.
        if demo_prompt.is_none()
            && link_pr.is_some()
            && let Some(base) = &worktree_base_ref
        {
            self.draft_thread_base_ref.insert(id.clone(), base.clone());
        }

        if let Some(prompt) = demo_prompt {
            self.timelines.insert(
                id.clone(),
                vec![
                    TimelineItem::UserMessage {
                        id: msg_id.clone(),
                        message_id: msg_id,
                        text: prompt.clone(),
                        attachments: Vec::new(),
                        timestamp: "now".to_owned(),
                        automation: None,
                    },
                    TimelineItem::AssistantMessage {
                        id: format!("a-{id}"),
                        message_id: format!("a-{id}"),
                        text: format!("Created thread in **Demo mode** with prompt:\n\n> {prompt}"),
                        streaming: false,
                        timestamp: "now".to_owned(),
                        meta: None,
                    },
                ],
            );
        } else {
            // Instant 0ms local draft thread (matching Electron): zero server round-trip until
            // the user sends the first message, at which point `launchThread` creates + starts
            // the first turn in a single RPC!
            self.draft_threads.insert(id.clone());
            self.draft_thread_worktree.insert(id.clone(), use_worktree);
            self.timelines.insert(id.clone(), Vec::new());
        }
        if let Some(pr) = link_pr {
            self.apply_pr_link_local_only(&id, pr.clone());
            if live {
                self.draft_thread_pr_links.insert(id.clone(), pr);
            }
        }
        self.active_tab = WorkspaceTab::Chat;
        self.thread_filter = ThreadFilter::Active;
        self.select_thread(id.clone());
        if let Some(prompt_prefill) = prefill {
            self.prefill_composer(prompt_prefill);
        }
        self.request_focus_composer();
        Some(id)
    }

    pub(crate) fn draft_has_stowed_content(&self, thread_id: &str) -> bool {
        self.timelines
            .get(thread_id)
            .is_some_and(|items| !items.is_empty())
            || self.draft_thread_pr_links.contains_key(thread_id)
            || self.queued_runs.get(thread_id).is_some_and(|runs| !runs.is_empty())
            || self.returned_messages.get(thread_id).is_some_and(|draft| !draft.is_empty())
            || self.popout_composers.get(thread_id).is_some_and(|ed| !ed.text.trim().is_empty())
            || self
                .composer_drafts
                .get(thread_id)
                .is_some_and(|d| !d.is_empty())
            || self
                .composer_citation_drafts
                .get(thread_id)
                .is_some_and(|c| !c.is_empty())
    }

    /// Whether a thread should appear in the sidebar and thread pickers.
    /// Untouched local draft threads (such as the fresh composer opened after adding a new
    /// project or pressing ⌘N) stay out of the sidebar until they have a prompt or are sent.
    pub fn thread_visible_in_sidebar(&self, thread_id: &str) -> bool {
        if self.is_master_thread(thread_id) {
            return false;
        }
        if !self.draft_threads.contains(thread_id) {
            return true;
        }
        if self.selected_thread.as_deref() == Some(thread_id) {
            self.selected_draft_was_listed
                || self
                    .timelines
                    .get(thread_id)
                    .is_some_and(|items| !items.is_empty())
                || self.draft_thread_pr_links.contains_key(thread_id)
        } else {
            self.draft_has_stowed_content(thread_id)
        }
    }

    pub(super) fn discard_empty_draft_thread(&mut self, thread_id: &str) {
        self.threads.retain(|t| t.id != thread_id);
        self.draft_threads.remove(thread_id);
        self.timelines.remove(thread_id);
        self.draft_thread_worktree.remove(thread_id);
        self.draft_thread_base_ref.remove(thread_id);
        self.draft_thread_pr_links.remove(thread_id);
        self.composer_drafts.remove(thread_id);
        self.composer_citation_drafts.remove(thread_id);
        self.prompt_history.remove(thread_id);
        self.thread_scroll_positions.borrow_mut().remove(thread_id);
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        let mut removed_before = 0usize;
        let mut pos = 0usize;
        self.nav_history.retain(|entry| {
            let keep = match entry {
                NavEntry::Thread(id) => id != thread_id,
                NavEntry::Master(stack) => !stack.iter().any(|kind| {
                    matches!(
                        kind,
                        super::MasterSheetKind::Thread {
                            env_id,
                            thread_id: tid,
                            ..
                        } if tid == thread_id && super::master_feed::norm_env_id(env_id) == focused_env
                    )
                }),
                _ => true,
            };
            if !keep && pos < self.nav_index {
                removed_before += 1;
            }
            pos += 1;
            keep
        });
        self.nav_index = self.nav_index.saturating_sub(removed_before);
        if self.nav_index >= self.nav_history.len() {
            self.nav_index = self.nav_history.len().saturating_sub(1);
        }
    }

    pub fn select_thread(&mut self, thread_id: String) {
        self.select_thread_inner(thread_id, true);
    }

    /// Loads and subscribes `thread_id` into the native Chat/Diff state (`selected_thread`,
    /// `timelines`, `composer`, `thread_diffs`) without leaving `WorkspaceTab::Master`, so the
    /// Master Slide-Over Sheet renders the real native `timeline::chat_workspace` & `diff_workspace`.
    pub(crate) fn load_thread_for_master_sheet(&mut self, thread_id: String) {
        self.select_thread_inner(thread_id, false);
    }

    fn select_thread_inner(&mut self, thread_id: String, switch_to_chat_tab: bool) {
        self.note_user_activity();
        if self.is_master_thread(&thread_id) {
            // Single active Master surface: opening Master in main closes the docked chatbox.
            self.master.open = false;
            self.master.input.focused = false;
            self.master.switch_menu_open = false;
            self.master.mention_open = false;
        }
        let mut prev_nav = self.current_nav_entry();
        // Older search hits can be outside the loaded shell. Retain the opened
        // thread so its header and composer survive clearing or changing search.
        if !self.thread_search_extra_threads.is_empty()
            && self.thread_by_id(&thread_id).is_none()
            && let Some(hit) = self
                .thread_search_extra_threads
                .iter()
                .find(|t| t.id == thread_id)
        {
            self.threads.push(hit.clone());
        }
        let was_other_tab = self.active_tab != WorkspaceTab::Chat;
        if switch_to_chat_tab {
            self.active_tab = WorkspaceTab::Chat;
        } else {
            self.master.input.focused = false;
        }
        if self.selected_thread.as_deref() == Some(thread_id.as_str()) {
            if switch_to_chat_tab {
                if was_other_tab {
                    self.record_nav_transition(prev_nav, NavEntry::Thread(thread_id));
                }
                self.request_focus_composer();
            } else {
                // Ensure the thread's timeline is hydrated/subscribed even if cold-trimmed while on Master.
                let is_local_draft = self.draft_threads.contains(&thread_id);
                if !is_local_draft && !self.timelines.contains_key(&thread_id) {
                    let cached_seq = self.try_hydrate_thread_from_cache(&thread_id);
                    if self.connection.is_live() {
                        if !self.timelines.contains_key(&thread_id) {
                            self.loading_threads.insert(thread_id.clone());
                        }
                        self.send_live(if let Some(after_sequence) = cached_seq {
                            ClientCommand::SelectThreadWithCursor {
                                thread_id,
                                after_sequence: Some(after_sequence),
                            }
                        } else {
                            ClientCommand::SelectThread(thread_id)
                        });
                    }
                }
            }
            return;
        }
        self.close_thread_card_popover();
        self.disarm_esc_stop();
        // Save the outgoing thread's composer draft and restore the target thread's draft so
        // prefilled prompts and typed drafts never bleed across threads.
        let prev_tid = self.selected_thread.clone();
        if let Some(prev_tid) = prev_tid.clone() {
            if self.composer_citations.is_empty() {
                self.composer_citation_drafts.remove(&prev_tid);
            } else {
                self.composer_citation_drafts
                    .insert(prev_tid, std::mem::take(&mut self.composer_citations));
            }
        }
        self.stow_composer();
        if let Some(prev_id) = prev_tid.as_deref()
            && prev_id != thread_id
            && self.draft_threads.contains(prev_id)
            && !self.draft_has_stowed_content(prev_id)
        {
            self.discard_empty_draft_thread(prev_id);
            prev_nav = None;
        }
        self.selected_draft_was_listed =
            self.draft_threads.contains(&thread_id) && self.draft_has_stowed_content(&thread_id);
        self.open_composer(&thread_id);
        self.composer_citations = self.composer_citation_drafts.remove(&thread_id).unwrap_or_default();
        self.composer_menu_index = 0;
        self.composer_menu_dismissed_text = None;

        if switch_to_chat_tab {
            self.record_nav_transition(prev_nav, NavEntry::Thread(thread_id.clone()));
        }
        self.selected_thread = Some(thread_id.clone());
        self.clear_active_tooltip();
        self.dismiss_pr_link_hover_card();
        self.side_chat_model_picker_thread = None;
        self.clear_error_banner();
        self.model_picker_open = false;
        self.model_picker_permissions_open = false;
        self.minimap_hovered_turn = None;
        self.minimap_rail_hovered = false;
        self.minimap_scrubbing = false;
        self.minimap_visible_turns.clear();
        self.visible_user_prompts.clear();
        self.sticky_prompt_expanded_turn = None;
        self.minimap_active_turn_id = None;
        let saved_scroll = self.thread_scroll_positions.borrow().get(&thread_id).cloned();
        let turn_count = self
            .timelines
            .get(&thread_id)
            .map(|items| {
                items
                    .iter()
                    .filter(|it| matches!(it, TimelineItem::UserMessage { .. }))
                    .count()
            })
            .unwrap_or(0);
        self.active_timeline_row_height_hint = match saved_scroll {
            Some(saved) if saved.content_h > 100.0 && turn_count > 0 => {
                (saved.content_h / turn_count as f32).clamp(160.0, 1200.0)
            }
            _ => 260.0,
        };
        self.restore_thread_scroll(&thread_id);
        self.timeline_near_top = false;
        self.pending_keep_on_screen = None;
        self.pending_scroll_to_subkey = None;
        self.pending_instant_commit = false;
        self.thread_card_menu = None;
        self.sidebar_snooze_menu_thread = None;
        self.sidebar_thread_menu = None;
        self.draft_hero_project_menu_open = false;
        self.draft_hero_base_menu_open = false;
        self.composer_drop_hover = false;
        self.composer_stash_menu_open = false;
        self.prompt_history_cursor = None;
        self.prompt_history_saved_draft.clear();
        self.open_returned_message(&thread_id);
        self.thread_find_active_idx = 0;
        self.reset_thread_find_server_state();
        self.activity_expanded = false;
        self.hovered_timeline_item = None;
        self.selected_assistant_quote = None;
        self.stop_citation_speech_if_active();
        self.citation_editor = None;
        self.mark_thread_opened(&thread_id);
        if self.bridge.is_some() {
            self.recap_activity_at(jiff::Zoned::now());
        }
        self.sync_worktree_setup_subscription(&thread_id);
        self.sync_prompt_suggestion_subscription();
        if switch_to_chat_tab {
            self.request_focus_composer();
        }
        self.sync_right_panel_pane();
        self.item_details.clear_in_diff();
        self.mark_diff_dirty();
        self.ensure_active_workspace_snapshot(false);
        self.refresh_active_thread_linked_prs(Instant::now());
        let is_local_draft = self.draft_threads.contains(&thread_id);
        let cached_seq = if !is_local_draft {
            self.try_hydrate_thread_from_cache(&thread_id).or_else(|| {
                self.timelines.contains_key(&thread_id).then(|| {
                    self.thread_sequences
                        .get(&thread_id)
                        .copied()
                        .or_else(|| {
                            self.cached_thread_pages
                                .get(&thread_id)
                                .map(|d| d.snapshot_sequence)
                        })
                })
                .flatten()
            })
        } else {
            None
        };
        if self.timelines.contains_key(&thread_id) {
            self.touch_timeline_lru(&thread_id);
            self.prune_timelines();
            self.prefetch_thread_media(&thread_id);
            self.ensure_scheduled_tasks_for_timeline(&thread_id);
        }
        if self.connection.is_live() && !is_local_draft {
            if !self.timelines.contains_key(&thread_id) {
                self.loading_threads.insert(thread_id.clone());
            }
            self.send_live(if let Some(after_sequence) = cached_seq {
                ClientCommand::SelectThreadWithCursor {
                    thread_id,
                    after_sequence: Some(after_sequence),
                }
            } else {
                ClientCommand::SelectThread(thread_id)
            });
            if let Some(stid) = self.active_right_panel_thread_id().map(str::to_owned) {
                self.subscribe_side_thread(&stid, false);
            }
            if self.is_master_surface_visible() {
                self.ensure_master_subscribed();
            }
        }
        self.sync_active_workspace();
    }

    /// Opens another thread in place of the selected one, which has left the list. The page on
    /// screen stays, as the user may be on another one.
    pub(super) fn leave_removed_thread(&mut self) {
        self.stow_composer();
        self.selected_thread = None;
        self.selected_draft_was_listed = false;
        if let Some(next) = self
            .threads
            .iter()
            .find(|t| !self.is_master_thread(&t.id))
            .or_else(|| self.threads.first())
            .map(|t| t.id.clone())
        {
            let page = self.active_tab;
            let recorded = std::mem::replace(&mut self.nav_suppress_record, true);
            self.select_thread(next);
            self.nav_suppress_record = recorded;
            self.active_tab = page;
        } else {
            self.set_composer(ComposerContent::default());
        }
        self.sync_right_panel_pane();
        self.sync_active_workspace();
    }

    /// Tells the thread a plan belongs to to go ahead with it. Whatever is being written to any
    /// thread stays where it is.
    pub fn implement_proposed_plan(&mut self, thread_id: &str, plan_id: &str) {
        let ready = self.timelines.get(thread_id).is_some_and(|items| {
            items.iter().any(|item| {
                matches!(item, TimelineItem::ProposedPlan { id, streaming: false, .. } if id == plan_id)
            })
        });
        if !ready || !self.can_respond() {
            return;
        }
        // Plan mode would only have the agent plan again.
        self.set_thread_interaction_mode(thread_id, "default");
        let composer = if self.selected_thread.as_deref() == Some(thread_id) {
            self.timeline_away_from_bottom = false;
            self.pending_scroll_to_bottom = true;
            ComposerKind::Main
        } else if self.popout_threads.contains_key(thread_id) {
            ComposerKind::Popout
        } else if self.is_master_conversation_shown() && self.is_master_thread(thread_id) {
            self.master.away_from_bottom = false;
            self.master.pending_scroll_bottom = true;
            ComposerKind::Master
        } else {
            self.side_chat_away_from_bottom.remove(thread_id);
            self.pending_side_chat_scroll_bottom = Some(thread_id.to_owned());
            ComposerKind::SideChat
        };
        self.send_text_to_thread(
            thread_id,
            Words::User("Proceed with implementing the proposed plan above.".to_owned()),
            composer,
        );
    }

    pub fn delete_project(&mut self, project_id: String, force: bool) {
        if self.scoped_project_id.as_deref() == Some(project_id.as_str()) {
            self.scoped_project_id = None;
        }
        if self.connection.is_live() {
            self.send_live(ClientCommand::DeleteProject { project_id, force });
        } else {
            self.projects.retain(|p| p.id != project_id);
            self.threads.retain(|t| t.project_id != project_id);
            if self
                .selected_thread
                .as_deref()
                .is_some_and(|tid| self.thread_by_id(tid).is_none())
            {
                self.selected_thread = self
                    .threads
                    .iter()
                    .find(|t| !self.is_master_thread(&t.id))
                    .or_else(|| self.threads.first())
                    .map(|t| t.id.clone());
            }
            self.notice_banner = Some("Project removed (Demo)".to_owned());
        }
    }

    pub fn can_share_guest_link(&self) -> bool {
        self.can("access:write") && self.can("orchestration:read")
    }

    /// Lists valid destination projects (plus `None` for "No project" / scratch) that `thread`
    /// can be moved to via `threads.moveWorkspace`.
    pub fn move_thread_destinations(&self, thread: &ThreadShell) -> Vec<(Option<String>, String)> {
        let mut out: Vec<(Option<String>, String)> = self
            .projects
            .iter()
            .filter(|p| {
                p.archived_at.is_none()
                    && p.id != thread.project_id
                    && !self.is_project_scratch(p)
            })
            .map(|p| {
                let label = if p.title.trim().is_empty() {
                    p.workspace_root.clone()
                } else {
                    p.title.clone()
                };
                (Some(p.id.clone()), label)
            })
            .collect();
        let already_scratch = self
            .project_for(&thread.project_id)
            .is_some_and(|p| self.is_project_scratch(p));
        if self.scratch_workspace_root.is_some() && !already_scratch {
            out.push((None, "No project".to_owned()));
        }
        out
    }

    pub fn can_move_thread_workspace(&self, thread: &ThreadShell) -> bool {
        self.can("orchestration:operate")
            && !self.draft_threads.contains(&thread.id)
            && !thread.is_archived()
            && !thread.is_subagent()
            && !thread.is_side_chat()
            && !thread.is_busy()
            && (!self.connection.is_live()
                || self.environment.capabilities.thread_workspace_moves == Some(true))
            && !self.move_thread_destinations(thread).is_empty()
    }

    pub fn move_thread_workspace(&mut self, thread_id: &str, project_id: Option<String>) {
        self.close_thread_context_menu();
        let Some(thread) = self.thread_by_id(thread_id).cloned() else {
            return;
        };
        if !self.can_move_thread_workspace(&thread) {
            return;
        }
        let destination_label = match project_id.as_deref() {
            Some(pid) => self
                .project_for(pid)
                .map(|p| {
                    if p.title.trim().is_empty() {
                        p.workspace_root.clone()
                    } else {
                        p.title.clone()
                    }
                })
                .unwrap_or_else(|| pid.to_owned()),
            None => "No project".to_owned(),
        };
        if self.connection.is_live() {
            let target = match project_id {
                Some(pid) => ThreadMoveTarget::Project(pid),
                None => ThreadMoveTarget::Scratch,
            };
            self.send_live(ClientCommand::MoveThreadWorkspace {
                thread_id: thread_id.to_owned(),
                target,
                destination_label,
            });
        } else {
            let new_pid = project_id.unwrap_or_else(|| {
                self.projects
                    .iter()
                    .find(|p| self.is_project_scratch(p))
                    .map(|p| p.id.clone())
                    .unwrap_or_else(|| "scratch".to_owned())
            });
            self.finish_thread_workspace_moved(
                thread_id,
                &destination_label,
                Ok((new_pid, String::new())),
            );
        }
    }

    pub(super) fn finish_thread_workspace_moved(
        &mut self,
        thread_id: &str,
        destination_label: &str,
        result: Result<(String, String), String>,
    ) {
        match result {
            Ok((project_id, _cwd)) => {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.project_id = project_id;
                }
                if self.selected_thread.as_deref() == Some(thread_id) {
                    self.sync_active_workspace();
                }
                self.set_notice_banner(format!("Thread moved · {destination_label}"));
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub fn can_handoff_thread(&self, thread: &ThreadShell) -> bool {
        self.can("orchestration:operate")
            && !self.draft_threads.contains(&thread.id)
            && !thread.is_archived()
            && !thread.is_subagent()
            && !thread.is_side_chat()
            && thread.handoff_blocked != Some(true)
            && !thread.handoff_closes_composer()
            && (!self.connection.is_live() || self.environment.capabilities.peer_links == Some(true))
    }

    pub fn open_thread_handoff_dialog(
        &mut self,
        thread_id: &str,
        turn_item_id: Option<String>,
    ) {
        self.close_thread_context_menu();
        self.clear_active_tooltip();
        let Some(thread) = self.thread_by_id(thread_id).cloned() else {
            return;
        };
        if turn_item_id.is_none() && !self.can_handoff_thread(&thread) {
            return;
        }
        self.composer.focused = false;
        self.pending_focus_composer = false;
        let live = self.connection.is_live();
        self.thread_handoff_dialog = Some(super::ThreadHandoffDialogState {
            thread_id: thread_id.to_owned(),
            turn_item_id,
            loading: live,
            submitting: false,
            error: None,
            options: if live {
                Vec::new()
            } else {
                vec![crate::protocol::ThreadHandoffOption {
                    environment_id: "env-demo-peer".to_owned(),
                    label: "Studio (Demo)".to_owned(),
                    project_id: Some(thread.project_id.clone()),
                    reason: None,
                    project_selection_required: Some(false),
                    project_choices: Vec::new(),
                }]
            },
            selected_env_id: (!live).then(|| "env-demo-peer".to_owned()),
            selected_project_id: (!live).then_some(thread.project_id),
        });
        if live {
            self.send_live(ClientCommand::LoadThreadHandoffOptions {
                thread_id: thread_id.to_owned(),
            });
        }
    }

    pub fn close_thread_handoff_dialog(&mut self) {
        self.thread_handoff_dialog = None;
    }

    pub fn select_handoff_environment(&mut self, env_id: &str) {
        let Some(dialog) = self.thread_handoff_dialog.as_mut() else {
            return;
        };
        let Some(opt) = dialog
            .options
            .iter()
            .find(|o| o.environment_id == env_id && o.reason.is_none())
            .cloned()
        else {
            return;
        };
        dialog.selected_env_id = Some(opt.environment_id);
        dialog.selected_project_id = opt.project_id.or_else(|| {
            (opt.project_selection_required != Some(true))
                .then(|| opt.project_choices.first().map(|c| c.id.clone()))
                .flatten()
        });
        dialog.error = None;
    }

    pub fn select_handoff_project(&mut self, project_id: &str) {
        if let Some(dialog) = self.thread_handoff_dialog.as_mut() {
            dialog.selected_project_id = Some(project_id.to_owned());
            dialog.error = None;
        }
    }

    pub fn confirm_thread_handoff(&mut self) {
        let Some(dialog) = self.thread_handoff_dialog.as_mut() else {
            return;
        };
        if dialog.loading || dialog.submitting {
            return;
        }
        let Some(env_id) = dialog.selected_env_id.clone() else {
            return;
        };
        let Some(opt) = dialog
            .options
            .iter()
            .find(|o| o.environment_id == env_id && o.reason.is_none())
            .cloned()
        else {
            return;
        };
        let project_id = dialog.selected_project_id.clone().or(opt.project_id);
        if opt.project_selection_required == Some(true)
            && project_id.as_deref().is_none_or(|p| p.trim().is_empty())
        {
            dialog.error = Some("Pick a destination project first.".to_owned());
            return;
        }
        let thread_id = dialog.thread_id.clone();
        let turn_item_id = dialog.turn_item_id.clone();
        let target_label = opt.label.clone();
        dialog.error = None;
        if self.connection.is_live() {
            dialog.submitting = true;
            self.send_live(ClientCommand::StartThreadHandoff {
                thread_id,
                environment_id: env_id,
                project_id,
                turn_item_id,
            });
        } else {
            self.finish_thread_handoff_started(
                &thread_id,
                Ok(crate::protocol::ThreadHandoff {
                    state: Some("departing".to_owned()),
                    handoff_id: Some(format!("ho-{}", Uuid::new_v4())),
                    environment_id: Some(env_id),
                    label: Some(target_label),
                    project_id,
                    thread_id: None,
                    last_error: None,
                }),
            );
        }
    }

    pub fn cancel_thread_handoff(&mut self, thread_id: &str, handoff_id: Option<String>) {
        if !self.can("orchestration:operate") || self.cancelling_handoff_threads.contains(thread_id) {
            return;
        }
        if self.connection.is_live() {
            self.cancelling_handoff_threads.insert(thread_id.to_owned());
            self.send_live(ClientCommand::CancelThreadHandoff {
                thread_id: thread_id.to_owned(),
                handoff_id,
            });
        } else {
            self.finish_thread_handoff_cancelled(thread_id, Ok(()));
        }
    }

    pub fn adopt_thread_handoff(&mut self, thread_id: &str) {
        if !self.can("orchestration:operate") || self.adopting_handoff_threads.contains(thread_id) {
            return;
        }
        if self.connection.is_live() {
            self.adopting_handoff_threads.insert(thread_id.to_owned());
            self.send_live(ClientCommand::AdoptThreadHandoff {
                thread_id: thread_id.to_owned(),
            });
        } else {
            self.finish_thread_handoff_adopted(thread_id, Ok(()));
        }
    }

    pub fn open_departed_handoff_thread(&mut self, environment_id: &str, remote_thread_id: &str) {
        if self.focus_environment(environment_id, Some(remote_thread_id.to_owned())) {
            return;
        }
        self.pending_open_thread = Some(super::PendingOpen {
            server: environment_id.to_owned(),
            thread_id: remote_thread_id.to_owned(),
        });
        if let Some(saved) = self
            .persisted
            .saved_environments
            .iter()
            .find(|e| e.id == environment_id)
            .cloned()
        {
            self.connect_saved_environment(saved);
        } else {
            self.set_notice_banner(format!(
                "Connect to {environment_id} to open the continued thread"
            ));
        }
    }

    pub(super) fn finish_thread_handoff_options(
        &mut self,
        thread_id: &str,
        result: Result<crate::protocol::ThreadHandoffOptionsResult, String>,
    ) {
        if self
            .thread_handoff_dialog
            .as_ref()
            .is_none_or(|d| d.thread_id != thread_id)
        {
            return;
        }
        let humanized_err = result.as_ref().err().map(|e| self.humanize_server_error(e));
        let Some(dialog) = self.thread_handoff_dialog.as_mut() else {
            return;
        };
        dialog.loading = false;
        match result {
            Ok(res) => {
                dialog.error = None;
                dialog.options = res.options;
                if let Some(first_ready) = dialog
                    .options
                    .iter()
                    .find(|o| o.reason.is_none())
                    .cloned()
                {
                    dialog.selected_env_id = Some(first_ready.environment_id);
                    dialog.selected_project_id = first_ready.project_id.or_else(|| {
                        (first_ready.project_selection_required != Some(true))
                            .then(|| first_ready.project_choices.first().map(|c| c.id.clone()))
                            .flatten()
                    });
                }
            }
            Err(_) => {
                dialog.error = humanized_err;
            }
        }
    }

    pub(super) fn finish_thread_handoff_started(
        &mut self,
        thread_id: &str,
        result: Result<crate::protocol::ThreadHandoff, String>,
    ) {
        match result {
            Ok(handoff) => {
                let target = handoff
                    .label
                    .clone()
                    .unwrap_or_else(|| "linked machine".to_owned());
                let pending_wait = handoff.state.as_deref() == Some("pending");
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.handoff = Some(Box::new(handoff));
                }
                if self
                    .thread_handoff_dialog
                    .as_ref()
                    .is_some_and(|d| d.thread_id == thread_id)
                {
                    self.thread_handoff_dialog = None;
                }
                self.set_notice_banner(if pending_wait {
                    format!("Will move to {target} when this turn ends")
                } else {
                    format!("Moving thread to {target}")
                });
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                let in_dialog = self
                    .thread_handoff_dialog
                    .as_ref()
                    .is_some_and(|d| d.thread_id == thread_id);
                if let Some(dialog) = self.thread_handoff_dialog.as_mut()
                    && dialog.thread_id == thread_id
                {
                    dialog.submitting = false;
                    dialog.error = Some(msg.clone());
                }
                if !in_dialog {
                    self.set_error_banner(msg);
                }
            }
        }
    }

    pub(super) fn finish_thread_handoff_cancelled(
        &mut self,
        thread_id: &str,
        result: Result<(), String>,
    ) {
        self.cancelling_handoff_threads.remove(thread_id);
        match result {
            Ok(()) => {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.handoff = None;
                }
                self.set_notice_banner("Thread move cancelled");
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub(super) fn finish_thread_handoff_adopted(
        &mut self,
        thread_id: &str,
        result: Result<(), String>,
    ) {
        self.adopting_handoff_threads.remove(thread_id);
        match result {
            Ok(()) => {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id)
                    && let Some(origin) = thr.link_origin.as_deref_mut()
                {
                    origin.adopted = Some(true);
                }
                self.set_notice_banner("Thread is now a normal thread on this machine");
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                self.set_error_banner(msg);
            }
        }
    }

    pub fn refresh_guest_shares(&mut self) {
        if !self.connection.is_live()
            || self.environment.capabilities.guest_share_list != Some(true)
        {
            self.guest_shares_loading = false;
            return;
        }
        self.guest_shares_loading = true;
        self.guest_shares_error = None;
        self.send_live(ClientCommand::ListGuestShares);
    }

    pub fn revoke_guest_share_entry(&mut self, thread_id: &str, share_id: &str) {
        if !self.can_revoke_guest_link() || self.revoking_guest_shares.contains(thread_id) {
            return;
        }
        let tid = thread_id.to_owned();
        if self.connection.is_live() && !self.draft_threads.contains(&tid) {
            self.revoking_guest_shares.insert(tid.clone());
            let sent = self.bridge.as_ref().is_some_and(|bridge| {
                bridge.try_send(ClientCommand::CloseGuestShareById {
                    thread_id: tid.clone(),
                    share_id: share_id.to_owned(),
                })
            });
            if !sent {
                self.finish_guest_share_closed(
                    &tid,
                    Err("Could not reach the server to revoke the guest link.".to_owned()),
                );
            }
        } else {
            self.guest_shares.retain(|entry| entry.thread_id != tid);
            self.guest_share_urls.remove(&tid);
            if let Some(thr) = self.threads.iter_mut().find(|t| t.id == tid) {
                thr.guest_share = None;
            }
            self.set_notice_banner("Guest share link revoked (Demo)");
        }
    }

    pub fn can_revoke_guest_link(&self) -> bool {
        self.can("orchestration:operate")
    }

    pub fn guest_share_url(&self, thread_id: &str) -> Option<&str> {
        self.guest_share_urls.get(thread_id).map(String::as_str)
    }

    pub fn thread_has_guest_share(&self, thread_id: &str) -> bool {
        self.guest_share_urls.contains_key(thread_id)
            || self
                .thread_by_id(thread_id)
                .and_then(|t| t.guest_share.as_ref())
                .is_some()
    }

    pub fn ask_guest_share_for_thread(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        self.clear_active_tooltip();
        let can_manage = self.can_share_guest_link()
            || (self.thread_has_guest_share(thread_id) && self.can_revoke_guest_link());
        if !can_manage
            || self.draft_threads.contains(thread_id)
            || self.thread_by_id(thread_id).is_none()
        {
            return;
        }
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pending_guest_share = Some(super::PendingGuestShare {
            thread_id: thread_id.to_owned(),
            creating: false,
            error: None,
        });
    }

    pub fn ask_guest_share_for_active_thread(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        self.ask_guest_share_for_thread(&tid);
    }

    pub fn cancel_guest_share(&mut self) {
        self.pending_guest_share = None;
    }

    pub fn confirm_create_guest_share(&mut self) {
        let Some(thread_id) = self
            .pending_guest_share
            .as_ref()
            .filter(|p| !p.creating)
            .map(|p| p.thread_id.clone())
        else {
            return;
        };
        if !self.can_share_guest_link() {
            return;
        }
        if let Some(pending) = self.pending_guest_share.as_mut() {
            pending.error = None;
            if self.connection.is_live() && !self.draft_threads.contains(&thread_id) {
                pending.creating = true;
            }
        }
        self.create_guest_share_for_thread(&thread_id);
    }

    pub fn create_guest_share_for_thread(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        if !self.can_share_guest_link() {
            return;
        }
        let tid = thread_id.to_owned();
        if self.connection.is_live() && !self.draft_threads.contains(&tid) {
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.try_send(ClientCommand::CreateGuestShare(tid.clone())));
            if !sent {
                self.finish_guest_share_created(
                    tid,
                    Err("Could not reach the server to create a guest link.".to_owned()),
                );
            }
        } else {
            let url = format!("https://demo.t3.codes/guest?share={tid}");
            self.guest_share_urls.insert(tid.clone(), url);
            if let Some(pending) = self.pending_guest_share.as_mut()
                && pending.thread_id == tid
            {
                pending.creating = false;
                pending.error = None;
            }
            self.set_notice_banner("Created guest share link (Demo)");
        }
    }

    pub fn revoke_guest_share_for_thread(&mut self, thread_id: &str) {
        if !self.can_revoke_guest_link() || self.revoking_guest_shares.contains(thread_id) {
            return;
        }
        let tid = thread_id.to_owned();
        if let Some(pending) = self.pending_guest_share.as_mut()
            && pending.thread_id == tid
        {
            pending.error = None;
        }
        if self.connection.is_live() && !self.draft_threads.contains(&tid) {
            self.revoking_guest_shares.insert(tid.clone());
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.try_send(ClientCommand::CloseGuestShare(tid.clone())));
            if !sent {
                self.finish_guest_share_closed(
                    &tid,
                    Err("Could not reach the server to revoke the guest link.".to_owned()),
                );
            }
        } else {
            self.guest_share_urls.remove(&tid);
            if let Some(thr) = self.threads.iter_mut().find(|t| t.id == tid) {
                thr.guest_share = None;
            }
            if self
                .pending_guest_share
                .as_ref()
                .is_some_and(|p| p.thread_id == tid)
            {
                self.pending_guest_share = None;
            }
            self.set_notice_banner("Guest share link revoked (Demo)");
        }
    }

    pub(super) fn finish_guest_share_created(
        &mut self,
        thread_id: String,
        result: Result<crate::protocol::GuestShareResult, String>,
    ) {
        match result {
            Ok(res) => {
                self.guest_share_urls.insert(thread_id.clone(), res.url);
                if let Some(pending) = self.pending_guest_share.as_mut()
                    && pending.thread_id == thread_id
                {
                    pending.creating = false;
                    pending.error = None;
                }
                self.set_notice_banner("Guest share link created");
                if self.active_modal == ActiveModal::Settings {
                    self.refresh_guest_shares();
                }
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                let in_dialog = self
                    .pending_guest_share
                    .as_ref()
                    .is_some_and(|p| p.thread_id == thread_id);
                if let Some(pending) = self.pending_guest_share.as_mut()
                    && pending.thread_id == thread_id
                {
                    pending.creating = false;
                    pending.error = Some(msg.clone());
                }
                if !in_dialog {
                    self.set_error_banner(msg);
                }
            }
        }
    }

    pub(super) fn finish_guest_share_closed(
        &mut self,
        thread_id: &str,
        result: Result<(), String>,
    ) {
        self.revoking_guest_shares.remove(thread_id);
        match result {
            Ok(()) => {
                self.guest_share_urls.remove(thread_id);
                self.guest_shares.retain(|entry| entry.thread_id != thread_id);
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.guest_share = None;
                }
                if self
                    .pending_guest_share
                    .as_ref()
                    .is_some_and(|p| p.thread_id == thread_id)
                {
                    self.pending_guest_share = None;
                }
                self.set_notice_banner("Guest share link revoked");
                if self.active_modal == ActiveModal::Settings {
                    self.refresh_guest_shares();
                }
            }
            Err(err) => {
                let msg = self.humanize_server_error(&err);
                let in_dialog = self
                    .pending_guest_share
                    .as_ref()
                    .is_some_and(|p| p.thread_id == thread_id);
                if let Some(pending) = self.pending_guest_share.as_mut()
                    && pending.thread_id == thread_id
                {
                    pending.error = Some(msg.clone());
                }
                if !in_dialog {
                    self.set_error_banner(msg);
                }
            }
        }
    }

    pub fn create_pairing_code(&mut self) {
        if !self.can("access:write") {
            return;
        }
        let label = self.pairing_label_input.text.trim().to_owned();
        let read_only = self.pairing_read_only;
        self.pairing_label_input = TextEdit::new("");
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::CreatePairingCredential { label, read_only });
        } else {
            let code = format!(
                "{}-DEMO8K4M9Q2X",
                if read_only { "READ" } else { "FULL" }
            );
            self.last_created_pairing = Some(AuthPairingCredentialResult {
                id: format!("pair-{}", Uuid::new_v4()),
                credential: code,
                label: (!label.is_empty()).then_some(label),
                expires_at: "2026-12-18T05:00:00Z".to_owned(),
                purpose: None,
                access: None,
            });
            self.notice_banner = Some("Minted one-time pairing code (Demo)".to_owned());
        }
    }

    pub fn revoke_client_session(&mut self, session_id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::RevokeClientSession(session_id));
        } else {
            self.auth_access
                .client_sessions
                .retain(|s| s.session_id != session_id);
            self.notice_banner = Some("Client session revoked (Demo)".to_owned());
        }
    }

    pub fn revoke_other_clients(&mut self) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::RevokeOtherClients);
        } else {
            self.auth_access.client_sessions.retain(|s| s.current);
            self.notice_banner = Some("Revoked all other client sessions (Demo)".to_owned());
        }
    }

    pub fn revoke_pairing_link(&mut self, id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::RevokePairingLink(id));
        } else {
            self.auth_access.pairing_links.retain(|l| l.id != id);
            self.notice_banner = Some("Pairing link revoked (Demo)".to_owned());
        }
    }

    pub fn approve_connect_device(&mut self, pairing_link_id: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::ApproveConnectDevice(pairing_link_id));
        } else {
            self.auth_access
                .pairing_links
                .retain(|l| l.id != pairing_link_id);
            self.notice_banner = Some("T3 Connect device approved (Demo)".to_owned());
        }
    }

    pub fn revoke_connect_device(&mut self, thumbprint: String) {
        if self.connection.is_live() {
            self.send_live(ClientCommand::RevokeConnectDevice(thumbprint));
        } else {
            self.auth_access
                .connect_devices
                .retain(|d| d.proof_key_thumbprint != thumbprint);
            self.notice_banner = Some("T3 Connect device revoked (Demo)".to_owned());
        }
    }

    pub fn prefill_side_chat_composer(&mut self, side_thread_id: &str, prompt: String) {
        let mut ed = crate::composer_md::new_edit(&prompt);
        ed.focused = true;
        self.side_chat_composers
            .insert(side_thread_id.to_owned(), ed);
        self.pending_focus_key = Some(format!("side-chat-input/{side_thread_id}"));
    }

    /// Finds Side Chats associated with a pull request — directly PR-linked Side Chats first,
    /// followed by Side Chats referencing `#number` or belonging to a linked parent thread.
    pub fn side_chats_linked_to_pr(
        &self,
        pr: &PullRequestEntry,
        linked_parents: &[&ThreadShell],
    ) -> Vec<&ThreadShell> {
        let num_hash = format!("#{}", pr.number);
        let num_word = format!("pr {}", pr.number);
        let num_slash = format!("/pull/{}", pr.number);
        let parent_ids: HashSet<&str> = linked_parents.iter().map(|t| t.id.as_str()).collect();
        let mut ranked: Vec<(u8, &ThreadShell)> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();

        for thr in self.all_threads_iter() {
            if thr.deleted_at.is_some() || !thr.is_side_chat() || !seen.insert(thr.id.as_str()) {
                continue;
            }
            let direct_pr_link = thr.active_pull_requests().iter().any(|p| {
                p.number == pr.number
                    && (p.repository.is_empty()
                        || pr.repository.is_empty()
                        || p.repository.eq_ignore_ascii_case(&pr.repository))
            });
            let title_lc = thr.title.to_ascii_lowercase();
            let draft_lc = self
                .side_chat_composers
                .get(&thr.id)
                .map(|e| e.text.to_ascii_lowercase())
                .unwrap_or_default();
            let first_msg_lc = self
                .timelines
                .get(&thr.id)
                .and_then(|tl| {
                    tl.iter().find_map(|it| match it {
                        TimelineItem::UserMessage { text, .. } => Some(text.to_ascii_lowercase()),
                        _ => None,
                    })
                })
                .unwrap_or_default();
            let mentions_pr = title_lc.contains(&num_hash)
                || title_lc.contains(&num_word)
                || draft_lc.contains(&num_hash)
                || draft_lc.contains(&num_slash)
                || first_msg_lc.contains(&num_hash)
                || first_msg_lc.contains(&num_slash);
            let child_of_linked_parent = thr
                .lineage
                .as_ref()
                .and_then(|l| l.parent_thread_id.as_deref())
                .is_some_and(|pid| parent_ids.contains(pid));

            let rank = if direct_pr_link {
                0
            } else if mentions_pr && (child_of_linked_parent || pr.project_id.is_empty() || thr.project_id == pr.project_id) {
                1
            } else if child_of_linked_parent {
                2
            } else {
                continue;
            };
            ranked.push((rank, thr));
        }

        ranked.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.1.is_busy().cmp(&a.1.is_busy()))
                .then_with(|| b.1.updated_at.cmp(&a.1.updated_at))
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        ranked.into_iter().map(|(_, t)| t).collect()
    }

    pub fn prefill_composer(&mut self, prompt: String) {
        let stashed = !self.composer_is_empty() && self.stash_composer();
        if let Some(tid) = self.selected_thread.clone() {
            self.composer_drafts.remove(&tid);
            self.composer_citation_drafts.remove(&tid);
        }
        self.composer_attachments.clear();
        self.composer_citations.clear();
        let mut ed = crate::composer_md::new_edit(&prompt);
        ed.focused = true;
        self.composer = ed;
        if stashed {
            self.set_notice_banner("Previous draft stashed");
        }
        self.request_focus_composer();
    }

    fn pr_link_host_and_url(pr: &ResolvedThreadPr) -> (String, String) {
        let host = pr
            .host
            .clone()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| "github.com".to_owned());
        let url = if !pr.url.trim().is_empty() {
            pr.url.clone()
        } else {
            format!("https://{host}/{}/pull/{}", pr.repository, pr.number)
        };
        (host, url)
    }

    pub(super) fn apply_pr_link_local_only(&mut self, thread_id: &str, pr: ResolvedThreadPr) {
        let (host, url) = Self::pr_link_host_and_url(&pr);
        if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id)
            && !thr
                .pull_requests
                .iter()
                .any(|existing| existing.number == pr.number && existing.repository == pr.repository)
        {
            thr.pull_requests.insert(
                0,
                crate::protocol::ThreadPullRequestLink {
                    host,
                    repository: pr.repository,
                    number: pr.number,
                    url,
                    source: "manual".to_owned(),
                    linked_at: now_iso8601_utc(),
                    snapshot: Some(Box::new(crate::protocol::ThreadPullRequestSnapshot {
                        state: pr.state,
                        title: pr.title,
                        head_branch: pr.head_branch,
                        base_branch: pr.base_branch,
                        is_draft: Some(pr.is_draft),
                        additions: pr.additions,
                        deletions: pr.deletions,
                        changed_files: None,
                        review_decision: pr.review_decision,
                        checks_state: pr.checks_state,
                        mergeability: pr.mergeability,
                        rebase_required: pr.rebase_required,
                    })),
                },
            );
        }
    }

    pub(super) fn apply_pr_link_to_thread(&mut self, thread_id: &str, pr: ResolvedThreadPr) {
        let (host, url) = Self::pr_link_host_and_url(&pr);
        self.apply_pr_link_local_only(thread_id, pr.clone());
        if !pr.repository.trim().is_empty() && pr.number > 0 {
            self.send_live_for_thread(
                thread_id,
                ClientCommand::LinkThreadPullRequest {
                    thread_id: thread_id.to_owned(),
                    host,
                    repository: pr.repository,
                    number: pr.number,
                    url,
                },
            );
        }
    }

    pub fn open_thread_with_prefill(
        &mut self,
        thread_id: String,
        prefill: Option<String>,
        tx: &mut Tx,
    ) {
        if self.thread_by_id(&thread_id).is_none()
            && let Some(env_id) = self
                .other_servers
                .find_thread(&thread_id)
                .filter(|(o, _)| o.reach == super::Reach::Live)
                .map(|(o, _)| o.id.clone())
        {
            self.focus_environment(&env_id, Some(thread_id.clone()));
            self.active_tab = WorkspaceTab::Chat;
        } else {
            self.select_thread(thread_id);
        }
        if let Some(prompt) = prefill {
            self.prefill_composer(prompt);
        } else {
            self.composer.focused = true;
            self.request_focus_composer();
        }
        self.apply_pending_layout_effects(tx);
        tx.focus("composer-input", false);
    }

    /// Reuses an existing remembered/linked PR thread instead of spawning a new thread/worktree:
    /// unsettles it if settled, remembers it for future reviews, and prefills the composer.
    pub fn continue_thread_for_pr(
        &mut self,
        thread_id: String,
        prefill: String,
        pr_link: Option<ResolvedThreadPr>,
        tx: &mut Tx,
    ) {
        if self.thread_by_id(&thread_id).is_some_and(ThreadShell::is_settled) {
            self.set_thread_settled(&thread_id, false);
        }
        if let Some(pr) = pr_link {
            self.record_pr_quick_fix_thread(&pr, &thread_id);
            self.apply_pr_link_local_only(&thread_id, pr);
        }
        self.open_thread_with_prefill(thread_id, Some(prefill), tx);
    }

    /// Sends a follow-up PR fix/review prompt directly to an existing remembered/linked thread
    /// in the background without creating a new thread or leaving the PR page.
    pub fn send_pr_followup_in_background(
        &mut self,
        thread_id: String,
        prompt: String,
        pr_link: Option<ResolvedThreadPr>,
        action_label: &str,
    ) -> Option<String> {
        let prompt_clean = prompt.trim().to_owned();
        if prompt_clean.is_empty() {
            return None;
        }
        if self.needs_server_to_send() {
            return None;
        }
        let thr_snapshot = self.thread_by_id(&thread_id).cloned()?;
        if thr_snapshot.is_settled() {
            self.set_thread_settled(&thread_id, false);
        }
        if let Some(pr) = pr_link.as_ref() {
            self.record_pr_quick_fix_thread(pr, &thread_id);
            self.apply_pr_link_local_only(&thread_id, pr.clone());
        }
        let thread_title = if thr_snapshot.title.trim().is_empty() {
            "linked thread".to_owned()
        } else {
            thr_snapshot.title.clone()
        };
        if thr_snapshot.is_busy() {
            self.set_notice_banner(format!("Agent is already working in \"{thread_title}\""));
            return Some(thread_id);
        }

        let msg_id = Uuid::new_v4().to_string();
        let now = now_iso8601_utc();
        let waiting = self.take_waiting_launch(&thread_id, true, pr_link.clone());
        let is_draft = waiting.as_ref().is_some_and(|w| w.was_draft);
        let title_seed = super::composer_state::derive_title_seed(&prompt_clean, &[], 60);

        if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            if is_draft
                && !super::composer_state::has_explicit_thread_title(&t.title)
                && let Some(ref seed) = title_seed
            {
                t.title = seed.clone();
            }
            let opt_status = if waiting.is_some() && self.connection.is_live() {
                "starting"
            } else {
                "running"
            };
            t.set_optimistic_runtime_status(opt_status);
            t.item_count = t.item_count.saturating_add(1);
            t.updated_at = now;
        }
        self.optimistic_running_threads
            .insert(thread_id.clone(), Instant::now());
        self.timelines
            .entry(thread_id.clone())
            .or_default()
            .push(Self::local_user_message(
                msg_id.clone(),
                prompt_clean.clone(),
                Vec::new(),
            ));

        if self.connection.is_live() {
            let draft = MessageDraft::text_only(ComposerKind::Main, prompt_clean);
            if let Some(launch) = waiting {
                self.background_launched_threads.insert(thread_id.clone());
                self.launch_waiting_thread(thr_snapshot, launch, msg_id, draft, title_seed, None);
            } else {
                let model_selection = (!thr_snapshot.model_selection.model.is_empty())
                    .then(|| thr_snapshot.model_selection.clone());
                self.send_live(ClientCommand::SendMessage {
                    thread_id: thread_id.clone(),
                    message_id: msg_id,
                    draft: Box::new(draft),
                    model_selection,
                    title_seed,
                    dispatch_mode: None,
                    target_run_id: None,
                });
            }
        }

        let notice = if let Some(pr) = pr_link.as_ref() {
            format!("Sent follow-up on PR #{} to \"{thread_title}\"", pr.number)
        } else {
            format!("Sent {action_label} to \"{thread_title}\"")
        };
        self.set_notice_banner(notice);
        Some(thread_id)
    }

    /// Opens a fresh isolated worktree thread grouped under the PR's linked parent thread
    /// (with parent thread context attached), so quick fixes never reuse or dirty the parent
    /// worktree and always respond immediately in 0ms.
    pub fn fork_thread_for_pr(
        &mut self,
        parent_thread_id: String,
        title: String,
        prefill: String,
        pr_link: Option<ResolvedThreadPr>,
        tx: &mut Tx,
    ) {
        if self.thread_by_id(&parent_thread_id).is_none() {
            if let Some(pr) = pr_link.as_ref() {
                self.start_thread_for_pr_with_prefill(
                    pr.project_id.clone(),
                    title,
                    prefill,
                    pr_link,
                    tx,
                );
            }
            return;
        }
        self.start_worktree_draft_in_parent_group(&parent_thread_id, title, prefill, pr_link);
        self.apply_pending_layout_effects(tx);
        tx.focus("composer-input", false);
    }

    /// Immediately launches an isolated worktree thread (grouped under `parent_thread_id` when
    /// provided) and starts the turn in the background without navigating away from the current
    /// view or thread. Triggered by `⌘+Click` (`Ctrl+Click` on non-macOS) on PR quick actions.
    pub fn launch_pr_thread_in_background(
        &mut self,
        parent_thread_id: Option<String>,
        project_id: String,
        title: String,
        prompt: String,
        pr_link: Option<ResolvedThreadPr>,
        action_label: &str,
    ) -> Option<String> {
        let prompt_clean = prompt.trim().to_owned();
        if prompt_clean.is_empty() {
            return None;
        }
        if self.needs_server_to_send() {
            return None;
        }
        let parent = parent_thread_id
            .as_deref()
            .and_then(|pid| self.thread_by_id(pid).cloned());
        let project = parent
            .as_ref()
            .and_then(|p| self.project_for(&p.project_id).cloned())
            .or_else(|| self.project_for(&project_id).cloned())
            .or_else(|| self.projects.first().cloned())?;

        let (group, model_selection, runtime_mode, lineage, context_threads) =
            if let Some(ref p) = parent {
                let grp = self.ensure_parent_thread_group(p);
                let ms = if !p.model_selection.model.is_empty() {
                    (*p.model_selection).clone()
                } else {
                    self.preferred_new_thread_model(&project)
                };
                let ctx: Vec<_> = self.parent_context_ref(p).into_iter().collect();
                (
                    Some(grp),
                    ms,
                    p.runtime_mode.clone(),
                    Some(ThreadLineage::fork_of(p)),
                    ctx,
                )
            } else {
                // Nobody sees this one start, so it may do what new threads may, whatever the
                // thread that happens to be open is allowed.
                let ms = self.preferred_new_thread_model(&project);
                (None, ms, self.new_thread_runtime_mode.clone(), None, Vec::new())
            };
        // A pull request's code never lands in the main checkout. Anything else goes where new
        // threads do.
        let use_worktree = pr_link.is_some()
            || parent.is_some()
            || (self.new_thread_worktree && !self.is_project_scratch(&project));

        let live = self.connection.is_live();
        let id = self.new_local_thread_id();
        let msg_id = Uuid::new_v4().to_string();
        let worktree_base_ref = use_worktree
            .then(|| self.resolve_worktree_base_ref(&project.id, None, pr_link.as_ref()));
        let has_explicit_title = super::composer_state::has_explicit_thread_title(&title);
        let launch_title = if has_explicit_title {
            title.trim().to_owned()
        } else {
            super::composer_state::derive_title_seed(&prompt_clean, &[], 60)
                .unwrap_or_else(|| "New thread".to_owned())
        };

        self.spawn_optimistic_thread(OptimisticThreadSpec {
            id: id.clone(),
            project_id: project.id,
            title: launch_title,
            generate_title: !has_explicit_title,
            model_selection,
            runtime_mode,
            interaction_mode: "default".to_owned(),
            use_worktree,
            worktree_base_ref,
            branch: (!live).then(|| {
                pr_link
                    .as_ref()
                    .and_then(|p| p.head_branch.clone())
                    .filter(|b| !b.is_empty())
                    .unwrap_or_else(|| {
                        if use_worktree { "worktree/pr-fix" } else { "main" }.to_owned()
                    })
            }),
            worktree_path: (!live && use_worktree)
                .then(|| format!("{}-wt", project.workspace_root)),
            group,
            lineage,
            link_pr: pr_link.clone(),
            msg_id,
            shown_prompt: prompt_clean.clone(),
            draft: MessageDraft {
                context_threads,
                ..MessageDraft::text_only(ComposerKind::Main, prompt_clean)
            },
            background: true,
        });
        if let Some(pr) = pr_link.as_ref() {
            self.record_pr_quick_fix_thread(pr, &id);
        }

        let notice = if let Some(pr) = pr_link.as_ref() {
            format!("Started an agent on PR #{} in the background", pr.number)
        } else {
            format!("Started {action_label} in background")
        };
        self.set_notice_banner(notice);
        Some(id)
    }

    /// Creates an instant isolated-worktree draft thread sharing the parent's sidebar thread group
    /// and attaching the parent thread as conversation context.
    pub(super) fn start_worktree_draft_in_parent_group(
        &mut self,
        parent_thread_id: &str,
        title: String,
        prefill: String,
        pr_link: Option<ResolvedThreadPr>,
    ) {
        let Some(parent) = self.thread_by_id(parent_thread_id).cloned() else {
            return;
        };
        let Some(project) = self
            .project_for(&parent.project_id)
            .cloned()
            .or_else(|| self.projects.first().cloned())
        else {
            return;
        };
        let group = self.ensure_parent_thread_group(&parent);
        let model_selection = if !parent.model_selection.model.is_empty() {
            (*parent.model_selection).clone()
        } else {
            self.preferred_new_thread_model(&project)
        };
        let created_id = self.create_or_launch_thread(
            project,
            title,
            model_selection,
            parent.runtime_mode.clone(),
            true,
            Some(group),
            None,
            Some(prefill),
            pr_link.clone(),
        );
        if let Some(tid) = created_id.as_deref() {
            if let Some(thr) = self.threads.iter_mut().find(|t| t.id == tid) {
                if !self.connection.is_live()
                    && let Some(head) = pr_link
                        .as_ref()
                        .and_then(|p| p.head_branch.as_deref())
                        .filter(|b| !b.is_empty())
                {
                    thr.branch = Some(Box::<str>::from(head));
                }
                thr.lineage = Some(Box::new(ThreadLineage::fork_of(&parent)));
            }
            if let Some(pr) = pr_link.as_ref() {
                self.record_pr_quick_fix_thread(pr, tid);
            }
            // Carry the parent thread's conversation context into the fresh worktree thread
            // without inheriting the parent's `worktreePath` (which would skip new worktree creation).
            if self.selected_thread.as_deref() == Some(tid)
                && let Some(ctx) = self.parent_context_ref(&parent)
            {
                self.composer_context_threads.push(ctx);
            }
        }
    }

    pub fn start_thread_for_pr_with_prefill(
        &mut self,
        project_id: String,
        title: String,
        prefill: String,
        pr_link: Option<ResolvedThreadPr>,
        tx: &mut Tx,
    ) {
        let Some(project) = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .or_else(|| self.projects.first())
            .cloned()
        else {
            self.set_error_banner("Add a project first before creating a thread.");
            return;
        };
        let model_selection = self.preferred_new_thread_model(&project);
        let runtime_mode = self.new_thread_runtime_mode.clone();
        // PR review/action threads always launch into a fresh isolated worktree so checking out
        // or editing PR code never dirties the main checkout.
        let created_id = self.create_or_launch_thread(
            project,
            title,
            model_selection,
            runtime_mode,
            true,
            None,
            None,
            Some(prefill),
            pr_link.clone(),
        );
        if let (Some(tid), Some(pr)) = (created_id.as_deref(), pr_link.as_ref()) {
            self.record_pr_quick_fix_thread(pr, tid);
        }
        self.apply_pending_layout_effects(tx);
        tx.focus("composer-input", false);
    }

    /// The project that something from a list belongs to, or `None` after saying that it isn't on
    /// this server: another project's code is the wrong place for it.
    fn project_to_start_in(&mut self, project_id: &str) -> Option<ProjectShell> {
        let is_open = |p: &&ProjectShell| p.id == project_id && p.archived_at.is_none();
        let project = self.projects.iter().find(is_open).cloned();
        if project.is_none() {
            self.set_error_banner(
                "The project this belongs to isn’t on this server. Add it, then start the thread.",
            );
        }
        project
    }

    /// Opens a new thread in that project with `prompt` written in its chat, for the user to
    /// change, pick a model for and send.
    pub fn prefill_thread_from_prompt(
        &mut self,
        project_id: &str,
        title: String,
        prompt: String,
        tx: &mut Tx,
    ) {
        let Some(project) = self.project_to_start_in(project_id) else {
            return;
        };
        let model_selection = self.preferred_new_thread_model(&project);
        let runtime_mode = self.new_thread_runtime_mode.clone();
        let use_worktree = self.new_thread_worktree && !self.is_project_scratch(&project);
        self.create_or_launch_thread(
            project,
            title,
            model_selection,
            runtime_mode,
            use_worktree,
            None,
            None,
            Some(prompt),
            None,
        );
        self.apply_pending_layout_effects(tx);
        tx.focus("composer-input", false);
    }

    /// Starts a thread on `prompt` in that project straight away, without leaving the page.
    pub fn launch_thread_from_prompt(&mut self, project_id: &str, title: String, prompt: String) {
        if let Some(project) = self.project_to_start_in(project_id) {
            let started = format!("“{title}”");
            self.launch_pr_thread_in_background(None, project.id, title, prompt, None, &started);
        }
    }
}

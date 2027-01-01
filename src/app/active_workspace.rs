#![forbid(unsafe_code)]

//! What belongs to the workspace on screen: its open file, its Git state and its terminal.
//!
//! The open thread decides which workspace that is, so all of it goes when another thread opens
//! or the thread moves to another folder. `sync_active_workspace` is the one place that notices.

use super::*;
use crate::client::ClientCommand;
use crate::protocol::VcsRef;

/// The thread and folder that the file viewer, the Git panel and the terminal were last set up for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveWorkspace {
    pub thread: Option<String>,
    pub cwd: Option<String>,
}

/// A change to the repository that the server has not finished.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VcsAction {
    /// A commit, and what follows it, with the message typed for it.
    Commit { message: Option<String> },
    CreateBranch(String),
    SwitchBranch,
    Pull,
}

/// What was typed in one repository's Git panel.
#[derive(Clone, Debug, Default)]
pub struct GitDraft {
    pub commit_message: String,
    pub new_branch_name: String,
}

/// How the patch of the open thread stands with the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DiffLoad {
    #[default]
    Settled,
    /// `again` asks for it once more afterwards, as files changed meanwhile.
    Loading { again: bool },
    Failed(String),
}

impl AppState {
    /// Whether nothing ever comes from a server: the fixtures of previews and tests.
    fn is_demo(&self) -> bool {
        self.bridge.is_none()
    }

    /// Follows the open thread to its workspace. Everything shown for the last one is put away
    /// first, so that nothing of it can be read, edited or typed into from here.
    pub fn sync_active_workspace(&mut self) {
        let now = ActiveWorkspace {
            thread: self.selected_thread.clone(),
            cwd: self.active_workspace_cwd(),
        };
        if self.shown_workspace == now {
            return;
        }
        // The dialog is about the folder left, and so is what was written in it.
        self.cancel_commit();
        let before = std::mem::replace(&mut self.shown_workspace, now);
        if before.cwd != self.shown_workspace.cwd {
            self.leave_workspace_files(before.cwd.as_deref());
            self.swap_git_draft(before.cwd);
            self.branch_filter = TextEdit::new("");
            self.details_branch_filter = TextEdit::new("");
        }
        self.detach_terminal();
        if before.thread != self.shown_workspace.thread {
            self.diff_load = DiffLoad::Settled;
            self.pending_diff_file = None;
            self.branch_filter = TextEdit::new("");
            self.details_branch_filter = TextEdit::new("");
        }
        if !self.is_demo() {
            self.vcs_status = None;
            self.vcs_error = None;
            self.vcs_refs.clear();
        }
        self.load_visible_workspace();
    }

    /// Asks for what the open thread shows of its workspace.
    pub(super) fn load_visible_workspace(&mut self) {
        // From here on the server says when the repository changes.
        self.send_live(ClientCommand::WatchRepo { cwd: self.active_workspace_cwd() });
        self.refresh_vcs();
        self.list_browser_tabs();
        self.load_visible_surface();
    }

    /// Fills the tab that just came on screen, and the terminal.
    pub(super) fn load_visible_surface(&mut self) {
        if self.is_diff_visible() {
            self.refresh_active_diff();
        }
        if self.is_files_visible() {
            self.show_workspace_files();
        }
        self.attach_visible_terminal();
    }

    pub fn is_diff_visible(&self) -> bool {
        self.is_right_panel_open()
            && self
                .active_right_panel_surface()
                .is_some_and(|s| s.kind == RightPanelSurfaceKind::Diff)
    }

    pub fn is_files_visible(&self) -> bool {
        self.is_right_panel_open()
            && self
                .active_right_panel_surface()
                .is_some_and(|s| s.kind == RightPanelSurfaceKind::Files)
    }

    /// Keeps the open edit, then closes the file and the search results of the workspace left.
    fn leave_workspace_files(&mut self, left: Option<&str>) {
        if self.selected_file_cwd.is_none() {
            self.selected_file_cwd = left.map(str::to_owned);
        }
        self.set_file_edit_aside();
        if let (Some(cwd), Some(path)) = (&self.selected_file_cwd, &self.selected_file)
            && left == Some(cwd.as_str())
        {
            self.last_open_files.insert(cwd.clone(), path.clone());
        }
        self.close_workspace_file();
        self.clear_file_search_results();
        if !self.is_demo() {
            if self.file_entries.capacity() > 1024 {
                self.file_entries = Vec::new();
            } else {
                self.file_entries.clear();
            }
            self.file_entries_cwd = None;
        }
        self.file_index_requested = None;
    }

    /// Closes the open file. An edit of it has to be put aside before.
    pub(super) fn close_workspace_file(&mut self) {
        self.close_files_find();
        self.selected_file = None;
        self.selected_file_cwd = None;
        self.selected_file_contents = Rc::from("");
        self.file_editor = TextEdit::new("");
        self.selected_file_loading = false;
        self.selected_file_error = None;
        self.selected_file_truncated = false;
        self.selected_file_read_only = false;
        self.selected_file_highlight_lines = None;
        self.pending_file_scroll_line = None;
    }

    /// Fills the Files tab for the workspace on screen: its tree, the file last open in it, and
    /// what the search box asks for.
    pub(super) fn show_workspace_files(&mut self) {
        self.ensure_workspace_files();
        if self.selected_file.is_none()
            && let Some(cwd) = self.active_workspace_cwd()
            && let Some(path) = self.last_open_files.get(&cwd).cloned()
            && (self.connection.is_live() || self.is_demo())
        {
            self.open_workspace_file(path);
        }
        if !self.showing_file_search() {
            self.run_file_search();
        }
    }

    /// Whether the paths in `file_entries` are those of the workspace on screen.
    pub fn has_file_index(&self) -> bool {
        self.is_demo()
            || self.file_entries_cwd.is_some()
                && self.file_entries_cwd == self.active_workspace_cwd()
    }

    /// Asks for the paths the `@` menu searches, unless they are here or on their way.
    pub fn ensure_file_index(&mut self) {
        if self.has_file_index() || !self.connection.is_live() {
            return;
        }
        let Some(cwd) = self.active_workspace_cwd() else {
            return;
        };
        if self.file_index_requested.as_deref() == Some(cwd.as_str()) {
            return;
        }
        if self.send_live(ClientCommand::ListProjectEntries {
            cwd: cwd.clone(),
            directory_path: None,
        }) {
            self.file_index_requested = Some(cwd);
        }
    }

    /// Edits that quitting would lose.
    pub fn unsaved_file_count(&self) -> usize {
        let open = self.file_editing && *self.file_editor.text != *self.selected_file_contents;
        self.unsaved_files.len() + usize::from(open)
    }

    // --- Git ---

    /// Keeps what was typed for the repository left, and brings back what was typed for this one.
    pub(super) fn swap_git_draft(&mut self, left: Option<String>) {
        let typed = GitDraft {
            commit_message: std::mem::take(&mut self.commit_message.text),
            new_branch_name: std::mem::take(&mut self.new_branch_name.text),
        };
        if let Some(cwd) = left
            && !(typed.commit_message.trim().is_empty() && typed.new_branch_name.trim().is_empty())
        {
            self.git_drafts.insert(cwd, typed);
        }
        let draft = self
            .shown_workspace
            .cwd
            .as_ref()
            .and_then(|cwd| self.git_drafts.remove(cwd))
            .unwrap_or_default();
        self.commit_message = TextEdit::new(draft.commit_message);
        self.new_branch_name = TextEdit::new(draft.new_branch_name);
    }

    pub fn refresh_vcs(&mut self) {
        let cwd = self.active_workspace_cwd();
        let live = self.connection.is_live() && cwd.is_some() && self.bridge.is_some();
        self.start_refresh_spin(super::RefreshTarget::Vcs, live);
        if let Some(cwd) = cwd
            && self.send_live(ClientCommand::RefreshVcsStatus { cwd: cwd.clone() })
        {
            self.send_live(ClientCommand::ListVcsRefs { cwd });
        }
    }

    /// The change under way in the repository on screen.
    pub fn vcs_action_in_flight(&self) -> Option<&VcsAction> {
        self.vcs_in_flight.get(&self.active_workspace_cwd()?)
    }

    /// Whether a commit, pull or branch change can start: the sign-in allows it, this is a
    /// repository, and nothing else is changing it.
    pub fn can_change_repo(&self) -> bool {
        self.can("source-control:write")
            && self.vcs_status.as_ref().is_some_and(|s| s.is_repo)
            && self.vcs_action_in_flight().is_none()
    }

    /// Notes that `action` starts, and says where. `None` when it may not.
    pub(super) fn begin_vcs_action(&mut self, action: VcsAction) -> Option<String> {
        if !self.can_change_repo() {
            return None;
        }
        let cwd = self.active_workspace_cwd()?;
        if self.connection.is_live() && self.bridge.is_some() {
            self.vcs_in_flight.insert(cwd.clone(), action);
        }
        Some(cwd)
    }

    /// A change ended. What was typed for it goes only now that it worked.
    pub(super) fn finish_vcs_action(&mut self, cwd: &str, result: Result<String, String>) {
        let action = self.vcs_in_flight.remove(cwd);
        let notice = match result {
            Ok(notice) => notice,
            Err(error) => {
                self.set_error_banner(error);
                return;
            }
        };
        self.set_notice_banner(notice);
        let on_screen = self.shown_workspace.cwd.as_deref() == Some(cwd);
        if let Some(action) = action {
            let mut kept = self.git_drafts.remove(cwd).unwrap_or_default();
            if on_screen {
                kept.commit_message.clone_from(&self.commit_message.text);
                kept.new_branch_name.clone_from(&self.new_branch_name.text);
            }
            match action {
                VcsAction::Commit { message: Some(sent) } if kept.commit_message.trim() == sent => {
                    kept.commit_message.clear();
                    if on_screen {
                        self.commit_message = TextEdit::new("");
                    }
                }
                VcsAction::CreateBranch(sent) if kept.new_branch_name.trim() == sent => {
                    kept.new_branch_name.clear();
                    if on_screen {
                        self.new_branch_name = TextEdit::new("");
                    }
                }
                _ => {}
            }
            if !on_screen && !(kept.commit_message.is_empty() && kept.new_branch_name.is_empty()) {
                self.git_drafts.insert(cwd.to_owned(), kept);
            }
        }
        if on_screen && self.is_diff_visible() {
            self.refresh_active_diff();
        }
    }

    /// The socket closed, so whatever it carried has no answer coming.
    pub(super) fn forget_requests_in_flight(&mut self) {
        self.file_index_requested = None;
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        self.master_feed
            .new_work
            .file_index_requested
            .retain(|(e, _)| *e != focused_env);
        self.file_names = FileNameSearch::default();
        self.browser.forget_opening();
        if matches!(self.diff_load, DiffLoad::Loading { .. }) {
            self.diff_load =
                DiffLoad::Failed("The connection dropped before the changes loaded.".to_owned());
        }
        if !self.vcs_in_flight.is_empty() {
            self.vcs_in_flight.clear();
            self.set_error_banner(
                "Connection lost during a Git action. Check the repository before trying again.",
            );
        }
    }

    pub fn switch_vcs_branch(&mut self, branch: String) {
        let Some(cwd) = self.begin_vcs_action(VcsAction::SwitchBranch) else {
            return;
        };
        if self.connection.is_live() {
            self.send_live(ClientCommand::SwitchVcsRef { cwd, ref_name: branch });
            return;
        }
        for r in &mut self.vcs_refs {
            r.current = r.name == branch;
        }
        if let Some(status) = self.vcs_status.as_mut() {
            status.ref_name = Some(branch.clone());
        }
        if let Some(thr) = self.active_thread_mut() {
            thr.branch = Some(Box::<str>::from(branch.as_str()));
        }
        self.set_notice_banner(format!("Switched branch to {branch}"));
    }

    pub fn create_vcs_branch(&mut self) {
        let name = self.new_branch_name.text.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let Some(cwd) = self.begin_vcs_action(VcsAction::CreateBranch(name.clone())) else {
            return;
        };
        if self.connection.is_live() {
            self.send_live(ClientCommand::CreateVcsRef { cwd, ref_name: name });
            return;
        }
        self.new_branch_name = TextEdit::new("");
        for r in &mut self.vcs_refs {
            r.current = false;
        }
        self.vcs_refs.insert(
            0,
            VcsRef {
                name: name.clone(),
                current: true,
                is_default: false,
                is_remote: Some(false),
            },
        );
        if let Some(status) = self.vcs_status.as_mut() {
            status.ref_name = Some(name.clone());
        }
        self.set_notice_banner(format!("Created branch {name}"));
    }

    pub fn pull_vcs(&mut self) {
        let Some(cwd) = self.begin_vcs_action(VcsAction::Pull) else {
            return;
        };
        if self.connection.is_live() {
            self.send_live(ClientCommand::PullVcs { cwd });
        } else {
            self.set_notice_banner("Up to date with remote (Demo)");
        }
    }
}

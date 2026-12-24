#![forbid(unsafe_code)]

//! Which changes the diff of the open thread shows: all of them, what isn't committed, one commit
//! or one turn.

use super::{AppState, ConnectionState, DiffLoad, RefreshTarget};
use crate::client::ClientCommand;
use crate::protocol::{BranchCommits, DiffScope, TimelineItem, is_cut_short};

/// The commits on the open thread's branch, for the menu that picks one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiffCommits {
    pub menu_open: bool,
    /// The folder the rest is about.
    cwd: Option<String>,
    pub list: Option<BranchCommits>,
    pub loading: bool,
    pub error: Option<String>,
}

impl AppState {
    pub fn checkpoint_turns(&self) -> Vec<u32> {
        let mut turns: Vec<_> = self
            .active_timeline()
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Checkpoint { turn_count, .. } if *turn_count > 0 => Some(*turn_count),
                _ => None,
            })
            .collect();
        turns.sort_unstable();
        turns.dedup();
        turns
    }

    /// Whether the thread's folder has commits to tell its changes apart by.
    pub fn has_git_diff_scopes(&self) -> bool {
        self.active_workspace_cwd().is_some() && self.vcs_status.as_ref().is_some_and(|s| s.is_repo)
    }

    /// Whether `scope` still names something in the open thread.
    pub(super) fn is_diff_scope_left(&self, scope: &DiffScope) -> bool {
        match scope {
            DiffScope::All => true,
            DiffScope::Turn(n) => self.checkpoint_turns().contains(n),
            // Until the server says so, it may well be a repository.
            DiffScope::Uncommitted | DiffScope::Commit(_) => {
                self.vcs_status.as_ref().is_none_or(|s| s.is_repo)
            }
        }
    }

    pub fn select_diff_scope(&mut self, scope: DiffScope) {
        self.diff_commits.menu_open = false;
        if self.diff_thread != self.selected_thread {
            self.rebuild_diff_state();
        }
        if self.diff_scope == scope || !self.is_diff_scope_left(&scope) {
            return;
        }
        self.close_diff_note();
        self.diff_files_menu = None;
        self.pending_diff_file = None;
        self.pending_diff_note = None;
        self.diff_load = DiffLoad::Settled;
        self.close_diff_find();
        self.diff_scope = scope;
        // Refresh rebuilds uncached scopes before dispatching the request.
        if self.active_diff_patch().is_some() {
            self.rebuild_diff_state();
        }
        self.refresh_active_diff();
    }

    /// Whether anything but all of the changes can be read right now.
    pub fn can_load_scoped_diff(&self) -> bool {
        matches!(self.connection, ConnectionState::Connected { ws_live: true, .. })
            && self.bridge.is_some()
    }

    /// A dropped socket cancels any in-flight diff request. Keep any cached patch
    /// for this server and use recorded changes until the socket returns.
    pub(super) fn scoped_diff_offline(&mut self) {
        self.diff_commits.loading = false;
        let scoped = self.diff_scope != DiffScope::All;
        if scoped || matches!(self.diff_load, DiffLoad::Loading { .. }) {
            self.diff_load = DiffLoad::Settled;
            self.finish_refresh_spin(RefreshTarget::Diff);
            if scoped && self.active_diff_patch().is_none() {
                self.rebuild_diff_state();
            }
        }
    }

    pub(super) fn active_diff_patch(&self) -> Option<&String> {
        match &self.diff_scope {
            DiffScope::All => self.thread_diffs.get(self.selected_thread.as_ref()?),
            scope => self.scoped_diffs.get(scope),
        }
    }

    /// Whether there is more to the changes on screen than the server sent.
    pub fn is_diff_cut_short(&self) -> bool {
        self.active_diff_patch().is_some_and(|patch| is_cut_short(patch))
    }

    pub(super) fn finish_scoped_diff(
        &mut self,
        thread_id: &str,
        scope: DiffScope,
        result: Result<String, String>,
    ) {
        if self.selected_thread.as_deref() != Some(thread_id)
            || self.diff_thread.as_deref() != Some(thread_id)
        {
            return;
        }
        let active = self.diff_scope == scope;
        if active {
            self.finish_refresh_spin(RefreshTarget::Diff);
        }
        match result {
            Ok(patch) => {
                let changed = self.scoped_diffs.get(&scope) != Some(&patch);
                self.scoped_diffs.insert(scope, patch);
                if active {
                    if changed {
                        self.rebuild_diff_state();
                    }
                    let load = std::mem::take(&mut self.diff_load);
                    if load == (DiffLoad::Loading { again: true }) && self.is_diff_visible() {
                        self.refresh_active_diff();
                    }
                }
            }
            Err(error) if active => self.diff_load = DiffLoad::Failed(error),
            Err(_) => {}
        }
    }

    pub fn toggle_diff_commits(&mut self) {
        self.clear_active_tooltip();
        self.diff_files_menu = None;
        self.diff_commits.menu_open = !self.diff_commits.menu_open;
        if self.diff_commits.menu_open {
            self.load_diff_commits();
        }
    }

    /// Asks for the commits on the branch. The ones known stay on screen meanwhile.
    pub fn load_diff_commits(&mut self) {
        let cwd = self.active_workspace_cwd();
        if self.diff_commits.cwd != cwd {
            self.diff_commits =
                DiffCommits { menu_open: self.diff_commits.menu_open, cwd, ..DiffCommits::default() };
        }
        let Some(cwd) = self.diff_commits.cwd.clone().filter(|_| !self.diff_commits.loading) else {
            return;
        };
        if !self.can_load_scoped_diff() {
            if self.diff_commits.list.is_none() {
                self.diff_commits.error = Some("Connect to the server to list the commits.".to_owned());
            }
            return;
        }
        self.diff_commits.error = None;
        self.diff_commits.loading = self.send_live(ClientCommand::LoadBranchCommits { cwd });
    }

    pub(super) fn finish_diff_commits(
        &mut self,
        cwd: &str,
        result: Result<BranchCommits, String>,
    ) {
        if self.diff_commits.cwd.as_deref() != Some(cwd) {
            return;
        }
        self.diff_commits.loading = false;
        match result {
            Ok(list) => {
                self.diff_commits.error = None;
                self.diff_commits.list = Some(list);
            }
            Err(error) => self.diff_commits.error = Some(error),
        }
    }
}

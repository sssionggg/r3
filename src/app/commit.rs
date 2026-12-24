#![forbid(unsafe_code)]

//! Committing and pushing: which files, on which branch, and asking first where a push lands on
//! the branch everyone else starts from.

use std::collections::BTreeSet;

use rune::TextEdit;

use super::{AppState, VcsAction};
use crate::client::ClientCommand;
use crate::protocol::VcsWorkingFile;

/// The field of the dialog that takes the commit message.
pub const COMMIT_MESSAGE_FIELD: &str = "confirm-commit-message";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitAction {
    Commit,
    CommitPush,
    CommitPushPr,
}

impl GitAction {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::CommitPush => "commit_push",
            Self::CommitPushPr => "commit_push_pr",
        }
    }

    pub fn from_wire(action: &str) -> Option<Self> {
        [Self::Commit, Self::CommitPush, Self::CommitPushPr]
            .into_iter()
            .find(|a| a.wire() == action)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Commit => "Commit",
            Self::CommitPush => "Commit & push",
            Self::CommitPushPr => "Commit, push & create PR",
        }
    }

    pub fn pushes(self) -> bool {
        self != Self::Commit
    }
}

/// An open commit dialog. Nothing is committed until [`AppState::confirm_commit`].
#[derive(Clone, Debug)]
pub struct PendingCommit {
    pub cwd: String,
    pub action: GitAction,
    /// The branch the user was shown, so nothing lands on another one that was switched to since.
    pub branch: Option<String>,
    pub message: TextEdit,
    /// Files that stay uncommitted, by path.
    pub left_out: BTreeSet<String>,
}

/// What the open commit dialog says, worked out from the repository as it is now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitPlan {
    pub title: &'static str,
    pub branch: Option<String>,
    pub on_default: bool,
    /// The folder is on another branch than when the dialog opened. The inner `None` is a commit
    /// without a branch.
    pub moved_to: Option<Option<String>>,
    pub dirty: bool,
    /// Something to know before pressing a button, when there is.
    pub warning: Option<(String, String)>,
    pub note: Option<String>,
    pub here_label: String,
    /// Why the commit can't happen on this branch.
    pub here_blocked: Option<String>,
    /// The button for a new branch, where one is worth offering.
    pub new_branch_label: Option<&'static str>,
    pub new_branch_blocked: Option<String>,
    /// The new branch is the better choice, so it gets the emphasis and the shortcut.
    pub prefers_new_branch: bool,
}

struct GitRequest {
    action: GitAction,
    message: String,
    branch: Option<String>,
    /// `None` commits everything there is.
    files: Option<Vec<String>>,
    new_branch: bool,
}

impl AppState {
    /// Whether the open workspace is on the branch that its repository calls the default.
    pub fn on_default_branch(&self) -> bool {
        let Some(status) = &self.vcs_status else {
            return false;
        };
        status.is_default_ref.unwrap_or_else(|| {
            let branch = status.ref_name.as_deref();
            self.vcs_refs.iter().any(|r| r.is_default && Some(r.name.as_str()) == branch)
        })
    }

    /// Commits everything with the message in the Git panel. Where that would push to the default
    /// branch, the default branch is unknown, or there is no branch to push, it asks first.
    pub fn run_git_action(&mut self, action: GitAction) {
        let Some(branch) = self.vcs_status.as_ref().map(|s| s.ref_name.clone()) else {
            return;
        };
        let default_unknown = self
            .vcs_status
            .as_ref()
            .is_some_and(|s| s.is_default_ref.is_none())
            && self.vcs_refs.is_empty();
        if action.pushes() && (branch.is_none() || self.on_default_branch() || default_unknown) {
            self.ask_commit(action);
            return;
        }
        let message = self.commit_message.text.to_string();
        self.send_git_action(GitRequest { action, message, branch, files: None, new_branch: false });
    }

    /// Opens the dialog with what `action` would commit, and where.
    pub fn ask_commit(&mut self, action: GitAction) {
        if !self.can_change_repo() {
            return;
        }
        let Some(cwd) = self.active_workspace_cwd() else {
            return;
        };
        self.clear_active_tooltip();
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.commit_message.focused = false;
        self.pending_commit = Some(PendingCommit {
            cwd,
            action,
            branch: self.vcs_status.as_ref().and_then(|s| s.ref_name.clone()),
            message: TextEdit::new(self.commit_message.text.to_string()),
            left_out: BTreeSet::new(),
        });
        self.pending_focus_key = Some(COMMIT_MESSAGE_FIELD.to_owned());
    }

    /// What is typed in the dialog. Without one, the Git panel's field.
    pub fn commit_dialog_message(&mut self) -> &mut TextEdit {
        match self.pending_commit.as_mut() {
            Some(pending) => &mut pending.message,
            None => &mut self.commit_message,
        }
    }

    /// Closes the dialog. What was written stays in the Git panel.
    pub fn cancel_commit(&mut self) {
        if let Some(pending) = self.pending_commit.take() {
            self.commit_message = TextEdit::new(pending.message.text.to_string());
        }
    }

    /// Goes on with the branch that the folder is on now.
    pub fn accept_moved_branch(&mut self) {
        let now = self.vcs_status.as_ref().and_then(|s| s.ref_name.clone());
        if let Some(pending) = self.pending_commit.as_mut() {
            pending.branch = now;
        }
    }

    pub fn toggle_commit_file(&mut self, path: &str) {
        if let Some(pending) = self.pending_commit.as_mut()
            && !pending.left_out.remove(path)
        {
            pending.left_out.insert(path.to_owned());
        }
    }

    /// Picks every file, or none when all are picked already.
    pub fn toggle_all_commit_files(&mut self) {
        let picked = self.picked_commit_files().len();
        let files: BTreeSet<String> =
            self.commit_files().iter().map(|file| file.path.clone()).collect();
        if let Some(pending) = self.pending_commit.as_mut() {
            pending.left_out = if picked == files.len() { files } else { BTreeSet::new() };
        }
    }

    /// The files there are to pick from. Empty when the server didn't list them.
    pub fn commit_files(&self) -> &[VcsWorkingFile] {
        self.vcs_status
            .as_ref()
            .filter(|status| status.working_tree.files_omitted != Some(true))
            .map_or(&[], |status| status.working_tree.files.as_slice())
    }

    /// The files the open dialog would commit.
    pub fn picked_commit_files(&self) -> Vec<&str> {
        let left_out = self.pending_commit.as_ref().map(|p| &p.left_out);
        self.commit_files()
            .iter()
            .map(|file| file.path.as_str())
            .filter(|path| left_out.is_none_or(|out| !out.contains(*path)))
            .collect()
    }

    pub fn commit_plan(&self) -> Option<CommitPlan> {
        let pending = self.pending_commit.as_ref()?;
        let action = pending.action;
        let status = self.vcs_status.as_ref();
        let dirty = status.is_some_and(|s| s.has_working_tree_changes);
        let now = status.map(|s| s.ref_name.clone());
        let moved_to = now.filter(|now| *now != pending.branch);
        let on_default = self.on_default_branch() && moved_to.is_none();
        let detached = pending.branch.is_none();
        let branch = pending.branch.as_deref().unwrap_or_default();

        let nothing_picked =
            dirty && !self.commit_files().is_empty() && self.picked_commit_files().is_empty();
        let blocked = if !self.can_change_repo() {
            Some(match (self.vcs_action_in_flight(), &self.vcs_error) {
                (Some(_), _) => "Another Git action is still running.".to_owned(),
                (None, Some(error)) => error.clone(),
                (None, None) if self.vcs_status.is_none() => "Reading the Git status…".to_owned(),
                (None, None) => "Source control is read-only on this connection.".to_owned(),
            })
        } else if moved_to.is_some() {
            Some("The branch changed.".to_owned())
        } else if nothing_picked {
            Some("Choose at least one file.".to_owned())
        } else {
            None
        };

        let here_blocked = blocked.clone().or_else(|| {
            if action.pushes() && detached {
                Some("There is no branch to push. Commit to a new branch instead.".to_owned())
            } else if action == GitAction::Commit && !dirty {
                Some("There is nothing to commit.".to_owned())
            } else {
                None
            }
        });
        let new_branch_blocked = blocked
            .or_else(|| (!dirty).then(|| "There are no changes to put on a new branch.".to_owned()));

        let here_label = match (action, dirty) {
            (GitAction::Commit, _) if on_default => format!("Commit to {branch}"),
            (GitAction::CommitPush, true) if on_default => format!("Commit & push to {branch}"),
            (GitAction::CommitPush, false) if on_default => format!("Push to {branch}"),
            (GitAction::CommitPushPr, _) if on_default => format!("Push to {branch} & create PR"),
            (GitAction::CommitPush, false) => "Push".to_owned(),
            (GitAction::CommitPushPr, false) => "Push & create PR".to_owned(),
            _ => action.label().to_owned(),
        };
        let offers_new = (on_default || detached) && moved_to.is_none();
        let new_branch_label = offers_new.then_some(match action {
            GitAction::Commit => "Commit to a new branch",
            GitAction::CommitPush => "Commit & push a new branch",
            GitAction::CommitPushPr => "Create PR from a new branch",
        });

        let warning = if let Some(now) = &moved_to {
            let was = pending.branch.as_deref().unwrap_or("a commit without a branch");
            let now = now.as_deref().unwrap_or("a commit without a branch");
            Some((
                "The branch changed".to_owned(),
                format!("This folder was on {was} when you opened this. It is on {now} now."),
            ))
        } else if detached {
            Some((
                "No branch is checked out".to_owned(),
                "Commits made here are easy to lose. A new branch keeps them.".to_owned(),
            ))
        } else if on_default && action.pushes() {
            Some((
                format!("{branch} is the default branch"),
                if dirty {
                    "Pushing here changes it for everyone, without a review. A new branch keeps \
                     your changes apart until they’re merged."
                } else {
                    "Pushing here changes it for everyone, without a review."
                }
                .to_owned(),
            ))
        } else {
            None
        };
        let ahead = status.map_or(0, |s| s.ahead_count);
        let note = (!dirty && action.pushes() && here_blocked.is_none()).then(|| {
            match ahead {
                0 => "Everything is committed already, so there is nothing new to commit.".to_owned(),
                1 => "Everything is committed already. This pushes the 1 commit that is not on the \
                      remote yet."
                    .to_owned(),
                n => format!(
                    "Everything is committed already. This pushes the {n} commits that are not on \
                     the remote yet."
                ),
            }
        });

        Some(CommitPlan {
            title: match action {
                GitAction::Commit => "Commit changes",
                GitAction::CommitPush => "Commit & push",
                GitAction::CommitPushPr => "Commit, push & create a pull request",
            },
            branch: pending.branch.clone(),
            on_default,
            moved_to,
            dirty,
            warning,
            note,
            here_label,
            here_blocked,
            prefers_new_branch: offers_new
                && new_branch_blocked.is_none()
                && (detached || action.pushes()),
            new_branch_label,
            new_branch_blocked,
        })
    }

    /// Commits what the dialog shows, on a branch of its own with `new_branch`.
    pub fn confirm_commit(&mut self, new_branch: bool) {
        let Some(plan) = self.commit_plan() else {
            return;
        };
        let allowed = if new_branch {
            plan.new_branch_label.is_some() && plan.new_branch_blocked.is_none()
        } else {
            plan.here_blocked.is_none()
        };
        if !allowed {
            return;
        }
        let picked = self.picked_commit_files();
        // Without a list the server commits all there is, which also keeps renames in one piece.
        let files = (picked.len() < self.commit_files().len())
            .then(|| picked.into_iter().map(str::to_owned).collect());
        let Some(pending) = self.pending_commit.take() else {
            return;
        };
        if self.active_workspace_cwd().as_deref() != Some(pending.cwd.as_str()) {
            return;
        }
        // It stays in the Git panel until the commit worked.
        self.commit_message = TextEdit::new(pending.message.text.to_string());
        self.send_git_action(GitRequest {
            action: pending.action,
            message: pending.message.text.to_string(),
            branch: pending.branch,
            files,
            new_branch,
        });
    }

    /// Does what the emphasized button of the dialog does.
    pub fn confirm_commit_default(&mut self) {
        if let Some(plan) = self.commit_plan() {
            self.confirm_commit(plan.prefers_new_branch);
        }
    }

    fn send_git_action(&mut self, request: GitRequest) {
        let trimmed = request.message.trim();
        let message = (!trimmed.is_empty()).then(|| trimmed.to_owned());
        let Some(cwd) = self.begin_vcs_action(VcsAction::Commit { message: message.clone() })
        else {
            return;
        };
        if self.connection.is_live() {
            let thread_id = self.selected_thread.clone();
            let project_id = self.active_thread().map(|t| t.project_id.clone());
            self.send_live(ClientCommand::RunGitStackedAction {
                cwd,
                action: request.action.wire().to_owned(),
                commit_message: message,
                thread_id,
                project_id,
                expected_branch: request.branch,
                new_branch: request.new_branch,
                files: request.files,
            });
        } else {
            self.commit_message = TextEdit::new("");
            let action = request.action.wire();
            self.set_notice_banner(format!("Demo git action `{action}` simulated"));
        }
    }
}

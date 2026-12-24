#![forbid(unsafe_code)]

//! Asking before something is deleted for good.

use rune::Tx;

use super::AppState;
use crate::protocol::ThreadShell;

/// What the open confirmation is about. Nothing is gone until [`AppState::confirm_delete`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteTarget {
    Thread(String),
    SideChat(String),
    Project(String),
    ScheduledTask(String),
}

/// The words on the confirmation, so the question names what goes and what stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletePrompt {
    pub title: String,
    pub body: String,
    /// What the button that goes ahead says, or `None` when it can't be done yet.
    pub action: Option<&'static str>,
}

fn quoted(name: Option<&str>, fallback: &str) -> String {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => format!("“{name}”"),
        None => fallback.to_owned(),
    }
}

impl AppState {
    /// Asks before deleting. Only untouched drafts can go without asking.
    pub fn ask_delete(&mut self, target: DeleteTarget, tx: &mut Tx) {
        self.close_thread_context_menu();
        self.clear_active_tooltip();
        if let DeleteTarget::Thread(id) = &target
            && self.draft_threads.contains(id)
            && !self.draft_has_stowed_content(id)
            && (self.selected_thread.as_ref() != Some(id)
                || (self.composer_is_empty()
                    && self.composer_aside.is_none()
                    && self.citation_editor.is_none()))
        {
            let id = id.clone();
            self.delete_thread_by_id(&id);
            self.apply_pending_layout_effects(tx);
            return;
        }
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pending_delete = Some(target);
    }

    /// What is lost along with the threads `ids`.
    pub fn what_deleting_takes<'a>(&self, ids: impl Iterator<Item = &'a str>) -> String {
        let threads: Vec<_> = ids.map(|id| self.thread_by_id(id)).collect();
        let has_worktree = |t: &&ThreadShell| {
            t.worktree_path.as_deref().is_some_and(|w| !w.trim().is_empty())
        };
        let any_worktree = threads.iter().flatten().any(has_worktree);
        match (threads.len(), any_worktree) {
            (0 | 1, false) => "Its conversation is deleted for good.",
            (0 | 1, true) => {
                "Its conversation is deleted for good. If the server is set to clean up worktrees, \
                 its worktree goes too."
            }
            (_, false) => "Their conversations are deleted for good.",
            (_, true) => {
                "Their conversations are deleted for good. If the server is set to clean up \
                 worktrees, their worktrees go too."
            }
        }
        .to_owned()
    }

    pub fn cancel_delete(&mut self) {
        self.pending_delete = None;
    }

    pub fn confirm_delete(&mut self, tx: &mut Tx) {
        let Some(target) = self.pending_delete.take() else {
            return;
        };
        match target {
            DeleteTarget::Thread(id) => self.delete_thread_by_id(&id),
            DeleteTarget::SideChat(id) => self.delete_side_chat(&id),
            DeleteTarget::Project(id) => {
                let force = self
                    .threads
                    .iter()
                    .any(|t| t.project_id == id && t.deleted_at.is_none());
                self.delete_project(id, force);
            }
            DeleteTarget::ScheduledTask(id) => self.delete_scheduled_task(id),
        }
        self.apply_pending_layout_effects(tx);
    }

    pub fn delete_prompt(&self) -> Option<DeletePrompt> {
        Some(match self.pending_delete.as_ref()? {
            DeleteTarget::Thread(id) => {
                let thread = self.thread_by_id(id);
                DeletePrompt {
                    title: format!(
                        "Delete {}?",
                        quoted(thread.map(|t| t.title.as_str()), "this thread")
                    ),
                    body: if self.draft_threads.contains(id) {
                        "This draft and its unsent content will be discarded.".to_owned()
                    } else {
                        self.what_deleting_takes([id.as_str()].into_iter())
                    },
                    action: Some("Delete thread"),
                }
            }
            DeleteTarget::SideChat(id) => DeletePrompt {
                title: format!(
                    "Delete {}?",
                    quoted(self.thread_by_id(id).map(|t| t.title.as_str()), "this side chat")
                ),
                body: "Its conversation is deleted for good. The main thread stays.".to_owned(),
                action: Some("Delete side chat"),
            },
            DeleteTarget::Project(id) => {
                let name = quoted(self.project_for(id).map(|p| p.title.as_str()), "This project");
                let thread_count = self
                    .threads
                    .iter()
                    .filter(|t| &t.project_id == id && t.deleted_at.is_none())
                    .count();
                if thread_count > 0 {
                    let count_phrase = if thread_count == 1 {
                        "its 1 thread".to_owned()
                    } else {
                        format!("its {thread_count} threads")
                    };
                    let body = if thread_count == 1 {
                        "This permanently deletes 1 thread and its conversation history from T3 \
                         Code. The folder and its files stay on disk."
                            .to_owned()
                    } else {
                        format!(
                            "This permanently deletes all {thread_count} threads and their \
                             conversation history from T3 Code. The folder and its files stay on \
                             disk."
                        )
                    };
                    DeletePrompt {
                        title: format!("Remove {name} and {count_phrase}?"),
                        body,
                        action: Some(if thread_count == 1 {
                            "Delete project & thread"
                        } else {
                            "Delete project & threads"
                        }),
                    }
                } else {
                    DeletePrompt {
                        title: format!("Remove {name} from T3 Code?"),
                        body: "The folder and its files stay on disk.".to_owned(),
                        action: Some("Remove project"),
                    }
                }
            }
            DeleteTarget::ScheduledTask(id) => {
                let task = self.scheduled_tasks.iter().find(|t| &t.id == id);
                DeletePrompt {
                    title: format!("Delete {}?", quoted(task.map(|t| t.title.as_str()), "this task")),
                    body: "It won’t run again. Threads it already started stay.".to_owned(),
                    action: Some("Delete task"),
                }
            }
        })
    }
}

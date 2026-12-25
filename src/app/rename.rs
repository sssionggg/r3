#![forbid(unsafe_code)]

//! Renaming a thread or a group in place, in its own sidebar row.
//!
//! A rename holds back the composer and the workspace shortcuts, so it may only last while there
//! is a field on screen to type in. Starting one brings its row into view first, and one whose
//! field never turns up is dropped again.

use rune::{TextEdit, Tx};

use super::{AppState, ThreadFilter};
use crate::client::ClientCommand;
use crate::protocol::ThreadGroup;

/// How long a rename waits for its field, in polls. The sidebar may still be sliding in, or
/// scrolling to a row it has yet to build.
const RENAME_FIELD_WAIT: u8 = 12;

const GROUP_SECTIONS: [&str; 2] = ["pinned:", "active:"];

/// The field a thread is renamed in. The classic sidebar's rows name their own.
pub fn thread_rename_key(thread_id: &str) -> String {
    format!("rename/{thread_id}")
}

/// The field a group is renamed in. A group split between Pinned and Active has two headers, so
/// `collapse_id` says which one.
pub fn group_rename_key(collapse_id: &str) -> String {
    format!("group-rename-input/{collapse_id}")
}

fn group_id_of(collapse_id: &str) -> &str {
    GROUP_SECTIONS.iter().find_map(|s| collapse_id.strip_prefix(s)).unwrap_or(collapse_id)
}

fn name_to_edit(name: &str) -> TextEdit {
    let mut edit = TextEdit::new(name);
    edit.anchor = 0;
    edit.focus = edit.text.len();
    edit.focused = true;
    edit
}

impl AppState {
    pub fn start_rename_thread(&mut self, thread_id: String, current_title: String) {
        if !self.can("orchestration:operate") || self.is_renaming_thread(&thread_id) {
            return;
        }
        self.apply_open_renames();
        if !self.reveal_thread_row(&thread_id) {
            self.set_notice_banner("Only threads in the sidebar can be renamed.");
            return;
        }
        self.rename_input = name_to_edit(&current_title);
        self.renaming_thread = Some(thread_id);
        self.await_rename_field();
    }

    pub fn is_renaming_thread(&self, thread_id: &str) -> bool {
        self.renaming_thread.as_deref() == Some(thread_id)
    }

    /// Ends the rename without its new title. Returns the thread it was for.
    pub fn end_rename_thread(&mut self) -> Option<String> {
        self.rename_input.focused = false;
        self.renaming_thread.take()
    }

    pub fn commit_rename_thread(&mut self) {
        if self.renaming_thread.is_some() {
            self.apply_rename_thread();
            self.request_focus_composer();
        }
    }

    /// Keeps the title when the keyboard goes elsewhere, and leaves it there.
    pub fn blur_rename_thread(&mut self, thread_id: &str) {
        if self.is_renaming_thread(thread_id) {
            self.apply_rename_thread();
        }
    }

    fn apply_rename_thread(&mut self) {
        let title = self.rename_input.text.trim().to_owned();
        let Some(tid) = self.end_rename_thread() else {
            return;
        };
        let Some(thread) = self.thread_by_id_mut(&tid) else {
            return;
        };
        if title.is_empty() || title == thread.title {
            return;
        }
        thread.title = title.clone();
        self.send_live_for_thread(
            &tid,
            ClientCommand::RenameThread { thread_id: tid.clone(), title },
        );
    }

    /// Renames a group in the header `target` names. A bare group id takes its first header.
    pub fn start_rename_group(&mut self, target: &str) {
        self.close_group_menu();
        if !self.can("orchestration:operate") || self.renaming_group.as_deref() == Some(target) {
            return;
        }
        self.apply_open_renames();
        let Some(collapse_id) = self.reveal_group_header(target) else {
            return;
        };
        let group_id = group_id_of(&collapse_id);
        let name = self
            .threads
            .iter()
            .filter_map(|t| t.group.as_ref())
            .find(|g| g.id == group_id)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        self.rename_group_input = name_to_edit(&name);
        self.renaming_group = Some(collapse_id);
        self.await_rename_field();
    }

    /// Ends the rename without its new name. Returns the header it was for.
    pub fn end_rename_group(&mut self) -> Option<String> {
        self.rename_group_input.focused = false;
        self.renaming_group.take()
    }

    /// Keeps the name when the keyboard goes elsewhere.
    pub fn blur_rename_group(&mut self, collapse_id: &str) {
        if self.renaming_group.as_deref() == Some(collapse_id) {
            self.commit_rename_group();
        }
    }

    pub fn commit_rename_group(&mut self) {
        let name = self.rename_group_input.text.trim().to_owned();
        let Some(collapse_id) = self.end_rename_group() else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let updated = ThreadGroup { id: group_id_of(&collapse_id).to_owned(), name };
        self.record_recent_group(&updated.id);
        for entry in self
            .sidebar_group_undo_stack
            .iter_mut()
            .chain(self.sidebar_group_redo_stack.iter_mut())
        {
            for mv in &mut entry.moves {
                for g in [&mut mv.before, &mut mv.after].into_iter().flatten() {
                    if g.id == updated.id {
                        g.name = updated.name.clone();
                    }
                }
            }
        }
        for tid in self.group_member_ids(&updated.id) {
            let Some(thread) = self.threads.iter_mut().find(|t| t.id == tid) else {
                continue;
            };
            if thread.group.as_ref().is_some_and(|g| g.name == updated.name) {
                continue;
            }
            thread.group = Some(Box::new(updated.clone()));
            self.send_live_for_thread(
                &tid,
                ClientCommand::SetThreadGroup {
                    thread_id: tid.clone(),
                    group: Some(updated.clone()),
                },
            );
        }
    }

    /// Finishes whatever is being renamed, as moving on to something else does.
    fn apply_open_renames(&mut self) {
        self.apply_rename_thread();
        self.commit_rename_group();
    }

    fn await_rename_field(&mut self) {
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.pending_focus_key = None;
        self.composer.focused = false;
        self.rename_field_shown.set(false);
        self.rename_field_polls = 1;
    }

    /// Puts the keyboard in a new rename's field once that is on screen, and drops a rename whose
    /// field isn't there.
    pub fn poll_rename_field(&mut self, tx: &mut Tx) -> bool {
        let (field, row) = match (&self.renaming_thread, &self.renaming_group) {
            (Some(id), _) if self.boring_sidebar_enabled => {
                ("rename".to_owned(), format!("thread/{id}"))
            }
            (Some(id), _) => (thread_rename_key(id), format!("thread/{id}")),
            (None, Some(id)) => (group_rename_key(id), format!("group-row/{id}")),
            (None, None) => return false,
        };
        if self.rename_field_shown.get() {
            if std::mem::take(&mut self.rename_field_polls) == 0 {
                return false;
            }
            tx.focus(field, true);
            return true;
        }
        self.rename_field_polls = self.rename_field_polls.saturating_add(1);
        if self.rename_field_polls > RENAME_FIELD_WAIT {
            self.end_rename_thread();
            self.end_rename_group();
        } else {
            tx.scroll_into_view(row);
        }
        true
    }

    /// Opens whatever hides a thread's row: the sidebar, a filter, a shelf or a folded group.
    /// False for a thread the sidebar doesn't list.
    fn reveal_thread_row(&mut self, thread_id: &str) -> bool {
        let Some(thread) = self.thread_by_id(thread_id).filter(|t| t.is_listed()).cloned() else {
            return false;
        };
        self.reveal_thread_list(&thread.project_id);
        if self.boring_sidebar_enabled {
            let filter = if thread.is_archived() {
                ThreadFilter::Archived
            } else if thread.is_settled() {
                ThreadFilter::Settled
            } else {
                ThreadFilter::Active
            };
            if self.thread_filter != filter {
                self.set_thread_filter(filter);
            }
            let has_folder =
                self.project_for(&thread.project_id).is_some_and(|p| p.archived_at.is_none());
            self.collapsed_projects
                .remove(if has_folder { thread.project_id.as_str() } else { "__other__" });
        } else if thread.is_archived() {
            if !self.archived_shelf_open {
                self.toggle_archived_shelf();
            }
        } else if thread.is_settled() {
            self.settled_shelf_open = true;
            let place =
                self.partition_lab_threads().settled.iter().position(|t| t.id == thread_id);
            if let Some(i) = place {
                self.settled_visible_limit = self.settled_visible_limit.max(i + 1);
            }
        } else if thread.is_snoozed() {
            self.snoozed_shelf_open = true;
        } else if !thread.is_pinned() && self.is_in_working_shelf(&thread) {
            self.working_shelf_open = true;
        } else if let Some(group) = thread.group.as_ref() {
            for section in GROUP_SECTIONS {
                self.collapsed_groups.remove(&format!("{section}{}", group.id));
            }
        }
        true
    }

    /// Finds the header a group is renamed in and opens whatever hides it. Only Pinned and Active
    /// have group headers, and the classic sidebar has none.
    fn reveal_group_header(&mut self, target: &str) -> Option<String> {
        if self.boring_sidebar_enabled {
            return None;
        }
        let group_id = group_id_of(target);
        let project_id = self
            .threads
            .iter()
            .find(|t| t.group.as_ref().is_some_and(|g| g.id == group_id))?
            .project_id
            .clone();
        self.reveal_thread_list(&project_id);
        let parts = self.partition_lab_threads();
        let has_group = |threads: &[&crate::protocol::ThreadShell]| {
            threads.iter().any(|t| t.group.as_ref().is_some_and(|g| g.id == group_id))
        };
        let mut headers = GROUP_SECTIONS
            .into_iter()
            .zip([has_group(&parts.pinned), has_group(&parts.active)])
            .filter(|(_, shown)| *shown)
            .map(|(section, _)| format!("{section}{group_id}"));
        let first = headers.next()?;
        Some(headers.find(|id| id == target).unwrap_or(first))
    }

    fn reveal_thread_list(&mut self, project_id: &str) {
        self.show_thread_list();
        if self.search_history_open || !self.search.text.is_empty() {
            self.clear_sidebar_search();
        }
        self.search.focused = false;
        if self.scoped_project_id.as_deref().is_some_and(|scope| scope != project_id) {
            self.set_scoped_project(None);
        }
    }
}

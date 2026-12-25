#![forbid(unsafe_code)]

//! Editing a workspace file that agents edit too. The editor stays open until the server confirms
//! the save, and text that is not saved is kept, so neither side loses work without being asked.

use super::*;
use crate::client::{ClientCommand, FileSave, FileSaveFailure};
use crate::protocol::file_content_revision;

/// How the open edit stands with the file on disk.
#[derive(Clone, Debug, Default)]
pub struct FileEdit {
    /// Revisions of the texts a save may replace.
    pub replaces: Vec<String>,
    pub saving: bool,
    /// The file has another text by now, so the user has to choose one.
    pub changed_on_disk: bool,
}

/// Edited text of a file that is not open, until it is opened again.
#[derive(Clone, Debug)]
pub struct UnsavedFile {
    pub text: String,
    pub replaces: Vec<String>,
}

impl AppState {
    /// The open file as `(cwd, relative path)`.
    fn open_file_key(&self) -> Option<(String, String)> {
        let cwd = self
            .selected_file_cwd
            .clone()
            .or_else(|| self.active_workspace_cwd())?;
        Some((cwd, self.selected_file.clone()?))
    }

    pub fn start_editing_file(&mut self) {
        if self.selected_file.is_none()
            || self.selected_file_read_only
            || self.selected_file_truncated
            || !self.can("filesystem:write")
        {
            return;
        }
        self.file_editor = TextEdit::new(self.selected_file_contents.as_ref());
        self.file_editor.focused = true;
        self.file_editing = true;
        self.file_dirty = false;
        self.file_edit = FileEdit {
            replaces: vec![file_content_revision(&self.selected_file_contents)],
            ..FileEdit::default()
        };
        self.selected_file_highlight_lines = None;
    }

    /// Whether the open file is being edited and reads differently than it did.
    pub fn file_has_changes(&self) -> bool {
        self.file_editing && *self.file_editor.text != *self.selected_file_contents
    }

    pub fn discard_file_edits(&mut self) {
        // The save under way would still write what was discarded.
        if self.file_edit.saving {
            return;
        }
        let reload = std::mem::take(&mut self.file_edit).changed_on_disk;
        self.file_editing = false;
        self.file_dirty = false;
        self.file_editor = TextEdit::new("");
        if reload
            && let Some((cwd, relative_path)) = self.open_file_key()
            && let Some(bridge) = self.bridge.as_ref()
        {
            self.selected_file_contents = Rc::from("");
            self.selected_file_loading = true;
            bridge.send(ClientCommand::ReadProjectFile { cwd, relative_path });
        }
    }

    pub fn save_editing_file(&mut self) {
        if !self.file_edit.changed_on_disk {
            self.save_file(Some(self.file_edit.replaces.clone()));
        }
    }

    /// Replaces the text on disk with the user's, after they were told that it changed.
    pub fn overwrite_changed_file(&mut self) {
        self.save_file(None);
    }

    fn save_file(&mut self, replaces: Option<Vec<String>>) {
        if !self.file_editing || self.file_edit.saving {
            return;
        }
        let Some((cwd, relative_path)) = self.open_file_key() else {
            return;
        };
        if replaces.is_some() && *self.file_editor.text == *self.selected_file_contents {
            self.discard_file_edits();
            return;
        }
        if self.needs_server_to_send() {
            return;
        }
        let contents = self.file_editor.text.clone();
        if self.connection.is_live() {
            self.file_edit.saving = true;
            self.file_edit.changed_on_disk = false;
            if let Some(bridge) = self.bridge.as_ref() {
                bridge.send(ClientCommand::WriteProjectFile(FileSave {
                    cwd,
                    relative_path,
                    contents: Arc::from(contents),
                    replaces,
                }));
            }
        } else {
            self.selected_file_contents = Rc::from(contents.as_str());
            self.file_dirty = false;
            self.file_editing = false;
            self.set_notice_banner(format!("Saved {relative_path}"));
            #[cfg(any(test, debug_assertions))]
            self.demo_file_contents.insert(relative_path, contents);
        }
    }

    pub(super) fn finish_file_save(&mut self, save: FileSave) {
        let replaces = vec![file_content_revision(&save.contents)];
        let key = (save.cwd, save.relative_path);
        if let Some(unsaved) = self.unsaved_files.get_mut(&key) {
            if unsaved.text.as_str() == save.contents.as_ref() {
                self.unsaved_files.remove(&key);
            } else {
                unsaved.replaces.clone_from(&replaces);
            }
        }
        if self.open_file_key().as_ref() == Some(&key) && !self.selected_file_loading {
            // Text typed since the save keeps the editor open.
            self.file_dirty =
                self.file_editing && self.file_editor.text.as_str() != save.contents.as_ref();
            self.file_editing = self.file_dirty;
            if !self.file_editing {
                self.file_editor = TextEdit::new("");
            }
            self.file_edit = FileEdit {
                replaces,
                ..FileEdit::default()
            };
            self.selected_file_contents = Rc::from(save.contents.as_ref());
        }
    }

    pub(super) fn fail_file_save(&mut self, save: FileSave, failure: FileSaveFailure) {
        let path = save.relative_path.clone();
        let attempted = file_content_revision(&save.contents);
        let key = (save.cwd, save.relative_path);
        let is_open = self.file_editing && self.open_file_key().as_ref() == Some(&key);
        let replaces = if is_open {
            self.file_edit.saving = false;
            Some(&mut self.file_edit.replaces)
        } else {
            self.unsaved_files.get_mut(&key).map(|u| &mut u.replaces)
        };
        match failure {
            FileSaveFailure::ChangedOnDisk if is_open => self.file_edit.changed_on_disk = true,
            FileSaveFailure::ChangedOnDisk => self.set_error_banner(format!(
                "{path} changed on disk, so your edit wasn’t saved. Open it to choose which version to keep."
            )),
            FileSaveFailure::Other(error) => {
                // The write may have landed without its answer.
                if let Some(replaces) = replaces
                    && !replaces.contains(&attempted)
                {
                    replaces.push(attempted);
                }
                self.set_error_banner(if is_open {
                    error
                } else {
                    format!("{path} wasn’t saved. {error}")
                });
            }
        }
    }

    /// Drops what is kept for each workspace, as they belong to a server the user has left.
    pub(super) fn forget_workspaces(&mut self) {
        self.last_open_files.clear();
        self.git_drafts.clear();
        self.commit_message = TextEdit::new("");
        self.new_branch_name = TextEdit::new("");
        self.vcs_in_flight.clear();
        self.shown_workspace = ActiveWorkspace::default();
        self.file_editing = false;
        self.file_dirty = false;
        self.file_editor = TextEdit::new("");
        self.file_edit = FileEdit::default();
        self.unsaved_files.clear();
    }

    /// Keeps the open edit for the next time its file is opened, and closes it.
    pub(super) fn set_file_edit_aside(&mut self) {
        let edit = std::mem::take(&mut self.file_edit);
        self.file_dirty = false;
        if !std::mem::take(&mut self.file_editing) {
            self.file_editor = TextEdit::new("");
            return;
        }
        let text = std::mem::take(&mut self.file_editor.text);
        self.file_editor = TextEdit::new("");
        if *text != *self.selected_file_contents
            && let Some(key) = self.open_file_key()
        {
            self.set_notice_banner(format!("Your unsaved edit of {} is kept.", key.1));
            self.unsaved_files.insert(
                key,
                UnsavedFile {
                    text,
                    replaces: edit.replaces,
                },
            );
        }
    }

    /// Continues an edit that was kept, now that its file is loaded.
    pub(super) fn resume_unsaved_file(&mut self) {
        if self.selected_file_truncated || self.selected_file_read_only {
            return;
        }
        let Some(unsaved) = self.open_file_key().and_then(|key| self.unsaved_files.remove(&key))
        else {
            return;
        };
        if *unsaved.text == *self.selected_file_contents {
            return;
        }
        let on_disk = file_content_revision(&self.selected_file_contents);
        self.file_edit = FileEdit {
            changed_on_disk: !unsaved.replaces.contains(&on_disk),
            replaces: unsaved.replaces,
            saving: false,
        };
        self.file_editor = TextEdit::new(unsaved.text);
        self.file_editing = true;
        self.file_dirty = true;
    }
}

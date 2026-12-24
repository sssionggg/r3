#![forbid(unsafe_code)]

//! Asking before a thread goes back to a checkpoint, which drops everything that came after it.

use rune::Tx;

use super::AppState;
use crate::client::ClientCommand;

/// The checkpoint an open confirmation is about. Nothing changes until
/// [`AppState::confirm_rollback`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackTarget {
    /// The thread the checkpoint belongs to, which need not be the one that is selected.
    pub thread_id: String,
    pub scope_id: String,
    pub checkpoint_id: String,
    pub turn_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRollback {
    pub target: RollbackTarget,
    /// Asked in the thread's own window, so the question belongs there too.
    pub in_popout: bool,
}

/// The words on the confirmation, so the question names what goes and what stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackPrompt {
    pub title: String,
    pub body: String,
    pub files: String,
}

fn turn_name(turn_count: u32) -> String {
    if turn_count == 0 { "the start".to_owned() } else { format!("turn {turn_count}") }
}

impl AppState {
    /// Asks before rolling back. The server is only told once a choice is made.
    pub fn ask_rollback(&mut self, target: RollbackTarget, tx: &Tx) {
        if !self.can_respond() || self.thread_by_id(&target.thread_id).is_none() {
            return;
        }
        self.close_thread_context_menu();
        self.clear_active_tooltip();
        let in_popout = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            .is_some();
        if !in_popout {
            self.composer.focused = false;
            self.pending_focus_composer = false;
        }
        self.pending_rollback = Some(PendingRollback { target, in_popout });
    }

    /// Whether the open question sits over the main window.
    pub fn asks_rollback_in_main(&self) -> bool {
        self.pending_rollback.as_ref().is_some_and(|p| !p.in_popout)
    }

    pub fn cancel_rollback(&mut self) {
        self.pending_rollback = None;
    }

    /// Goes ahead with the open confirmation. `restore_files` also puts the files on disk back.
    pub fn confirm_rollback(&mut self, restore_files: bool) {
        if let Some(pending) = self.pending_rollback.take() {
            self.rollback_checkpoint(pending.target, restore_files);
        }
    }

    fn rollback_checkpoint(&mut self, target: RollbackTarget, restore_files: bool) {
        if !self.can_respond() {
            self.set_error_banner("Could not roll back. Reconnect and try again.");
            return;
        }
        // The demo has no server to roll anything back, and says nothing rather than pretend.
        let Some(bridge) = &self.bridge else {
            return;
        };
        let sent = bridge.try_send(ClientCommand::RollbackCheckpoint {
            thread_id: target.thread_id,
            scope_id: target.scope_id,
            checkpoint_id: target.checkpoint_id,
            restore_files,
        });
        if !sent {
            self.set_error_banner("Could not roll back. Reconnect and try again.");
        }
    }

    pub fn rollback_prompt(&self) -> Option<RollbackPrompt> {
        let target = &self.pending_rollback.as_ref()?.target;
        let turn = turn_name(target.turn_count);
        let thread = self.thread_by_id(&target.thread_id);
        let name = thread
            .map(|t| t.title.trim())
            .filter(|title| !title.is_empty())
            .map_or_else(|| "this thread".to_owned(), |title| format!("“{title}”"));
        let own_worktree = thread
            .and_then(|t| t.worktree_path.as_deref())
            .is_some_and(|path| !path.trim().is_empty());
        let mut files = format!(
            "You can keep the files on disk as they are now, or restore them to how they were at \
             {turn}. Restoring also undoes edits you made yourself."
        );
        if !own_worktree {
            files.push_str(
                " This thread shares its folder, so the server may refuse to restore files.",
            );
        }
        Some(RollbackPrompt {
            title: format!("Roll back to {turn}?"),
            body: format!("Every turn after {turn} in {name} will be undone."),
            files,
        })
    }
}

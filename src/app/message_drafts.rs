#![forbid(unsafe_code)]

//! Keeps what the user wrote when it cannot go where it was headed: a message that was not sent
//! goes back to its composer, and a draft waits while a queued message is edited in its place.

use super::*;
use crate::client::{ComposerKind, MessageDraft};
use super::line_notes::named;
use crate::protocol::{
    ChatAttachmentSummary, LineNote, QueuedRunItem, split_line_notes, with_line_notes,
};

/// Main drafts and the non-text parts of pop-out drafts live in separate namespaces.
/// Both participate in upload completion, unsaved-work checks and server changes. Opening
/// a main composer only takes its own draft, even when both windows show the same thread.
#[derive(Default)]
pub struct ComposerDrafts {
    main: crate::tracked::TrackedMap<String, ComposerContent>,
    pub(super) popouts: crate::tracked::TrackedMap<String, ComposerContent>,
}

impl ComposerDrafts {
    pub(super) fn main(&self) -> &crate::tracked::TrackedMap<String, ComposerContent> {
        &self.main
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &ComposerContent> {
        self.main.values().chain(self.popouts.values())
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut ComposerContent> {
        self.main.values_mut().chain(self.popouts.values_mut())
    }

    pub(super) fn clear(&mut self) {
        self.main.clear();
        self.popouts.clear();
    }

    pub(super) fn get(&self, id: &str) -> Option<&ComposerContent> {
        self.main.get(id).or_else(|| self.popouts.get(id))
    }

    pub(super) fn insert(&mut self, id: String, draft: ComposerContent) {
        self.main.insert(id, draft);
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<ComposerContent> {
        self.main.remove(id)
    }

    pub(super) fn remove_all(&mut self, id: &str) {
        self.main.remove(id);
        self.popouts.remove(id);
    }
}

#[cfg(test)]
impl std::ops::Index<&str> for ComposerDrafts {
    type Output = ComposerContent;

    fn index(&self, id: &str) -> &Self::Output {
        &self.main[id]
    }
}

/// Everything a composer holds besides its caret.
#[derive(Clone, Debug, Default)]
pub struct ComposerContent {
    pub markdown: String,
    pub attachments: Vec<ComposerAttachment>,
    pub context_threads: Vec<(String, String, String)>,
    /// Comments on lines of the diff.
    pub line_notes: Vec<LineNote>,
    /// The models picked in Compare.
    pub fanout_models: Vec<ModelSelection>,
}

impl ComposerContent {
    pub fn is_empty(&self) -> bool {
        self.markdown.trim().is_empty()
            && self.attachments.is_empty()
            && self.context_threads.is_empty()
            && self.line_notes.is_empty()
            && self.fanout_models.is_empty()
    }

    pub(super) fn above(mut self, below: Self) -> Self {
        self.markdown = text_above(self.markdown, &below.markdown);
        self.attachments.extend(below.attachments);
        for context in below.context_threads {
            if !self.context_threads.iter().any(|(_, id, _)| *id == context.1) {
                self.context_threads.push(context);
            }
        }
        self.line_notes.extend(below.line_notes);
        if self.fanout_models.is_empty() {
            self.fanout_models = below.fanout_models;
        }
        self
    }
}

pub(super) fn text_above(text: String, below: &str) -> String {
    match (text.trim().is_empty(), below.trim().is_empty()) {
        (true, _) => below.to_owned(),
        (false, true) => text,
        (false, false) => format!("{}\n\n{below}", text.trim_end()),
    }
}

impl AppState {
    pub(crate) fn composer_is_empty(&self) -> bool {
        self.composer.text.trim().is_empty()
            && self.composer_attachments.is_empty()
            && self.composer_context_threads.is_empty()
            && self.composer_line_notes.is_empty()
            && self.composer_fanout_models.is_empty()
            && self.composer_citations.is_empty()
            && (self.prompt_history_cursor.is_none() || self.prompt_history_saved_draft.trim().is_empty())
    }

    pub(super) fn take_composer(&mut self) -> ComposerContent {
        // While the user steps through sent prompts, their own draft is the saved one.
        let markdown = if self.prompt_history_cursor.take().is_some() {
            std::mem::take(&mut self.prompt_history_saved_draft)
        } else {
            crate::composer_md::to_markdown(&self.composer)
        };
        ComposerContent {
            markdown,
            attachments: std::mem::take(&mut self.composer_attachments),
            context_threads: std::mem::take(&mut self.composer_context_threads),
            line_notes: std::mem::take(&mut self.composer_line_notes),
            fanout_models: std::mem::take(&mut self.composer_fanout_models),
        }
    }

    /// Puts what the open thread's composer holds away for when the thread opens again.
    pub(super) fn stow_composer(&mut self) {
        if !self.dictating_master() && !self.dictating_master_new_work() && !self.dictating_pr() {
            self.stop_dictation();
        }
        self.close_diff_note();
        self.leave_queued_edit();
        let Some(thread_id) = self.selected_thread.clone() else {
            return;
        };
        let content = self.take_composer();
        if content.is_empty() {
            self.composer_drafts.remove(&thread_id);
        } else {
            self.composer_drafts.insert(thread_id, content);
        }
    }

    /// Fills the composer with what `thread_id`'s held last. Files attached before any thread was
    /// open come along.
    pub(super) fn open_composer(&mut self, thread_id: &str) {
        if self.selected_thread.as_deref() != Some(thread_id) {
            self.reset_panel_searches();
        }
        let waiting = self.composer_drafts.remove(thread_id).unwrap_or_default();
        let mut loose = self.take_composer();
        loose.markdown.clear();
        self.set_composer(loose.above(waiting));
    }

    pub(super) fn set_composer(&mut self, content: ComposerContent) {
        self.disarm_esc_stop();
        let focused = self.composer.focused;
        self.composer = crate::composer_md::new_edit(&content.markdown);
        self.composer.focused = focused;
        self.composer_attachments = content.attachments;
        self.composer_context_threads = content.context_threads;
        self.composer_line_notes = content.line_notes;
        self.place_line_notes();
        self.composer_fanout_models = content.fanout_models;
    }

    /// Rebuilds the composer's side of attachments the server already holds.
    pub(super) fn uploaded_attachments(&self, sent: &[ChatAttachmentSummary]) -> Vec<ComposerAttachment> {
        sent.iter()
            .map(|a| ComposerAttachment {
                local_id: a.id.clone(),
                kind: a.kind.clone(),
                name: a.name.clone(),
                mime_type: a.mime_type.clone(),
                size_bytes: a.size_bytes,
                status: ComposerAttachmentStatus::Ready(a.id.clone()),
                preview: self.attachment_previews.get(&a.id).cloned(),
                raw_bytes: self.attachment_raw_bytes.get(&a.id).cloned(),
            })
            .collect()
    }

    /// Finds an attachment by its upload, wherever its draft waits.
    pub fn draft_attachment(&self, local_id: &str) -> Option<&ComposerAttachment> {
        self.composer_attachments
            .iter()
            .chain(self.master.attachments.iter())
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .chain(self.cached_pr_views.values().flat_map(|v| &v.message_attachments))
            .chain(self.composer_stashes.iter().flat_map(|s| &s.content.attachments))
            .chain(self.composer_aside.iter().flat_map(|c| &c.attachments))
            .chain(self.returned_messages.values().flat_map(|c| &c.attachments))
            .chain(self.composer_drafts.values().flat_map(|c| &c.attachments))
            .find(|a| a.local_id == local_id)
    }

    /// Finds an attachment by its upload, wherever its draft waits.
    pub(super) fn draft_attachment_mut(
        &mut self,
        local_id: &str,
    ) -> Option<&mut ComposerAttachment> {
        self.composer_attachments
            .iter_mut()
            .chain(self.master.attachments.iter_mut())
            .chain(self.master_feed.new_work.attachments.iter_mut())
            .chain(self.active_pr_view.iter_mut().flat_map(|v| &mut v.message_attachments))
            .chain(self.cached_pr_views.values_mut().flat_map(|v| &mut v.message_attachments))
            .chain(self.composer_stashes.iter_mut().flat_map(|s| &mut s.content.attachments))
            .chain(self.composer_aside.iter_mut().flat_map(|c| &mut c.attachments))
            .chain(self.returned_messages.values_mut().flat_map(|c| &mut c.attachments))
            .chain(self.composer_drafts.values_mut().flat_map(|c| &mut c.attachments))
            .find(|a| a.local_id == local_id)
    }

    /// Puts a message that was not sent back where it was written, above anything typed since, and
    /// says why. One whose thread is not open waits for `open_returned_message`.
    pub(super) fn give_back_message(
        &mut self,
        thread_id: &str,
        mut draft: MessageDraft,
        error: String,
    ) {
        let own_words = crate::custom::fences::strip_context(&draft.text).to_owned();
        if own_words != draft.text {
            // Only reset UI-customization prompt memory when `<r3_ui_context>` was actually
            // attached (Master's `<r3_master_context>` is independent).
            if draft.text.contains(crate::custom::fences::CONTEXT_OPEN) {
                self.custom.forget_told(thread_id);
            }
            // It is to ask for a change again when it is sent again.
            let asked = crate::custom::guide::is_request(&draft.text);
            draft.text = if asked { format!("/ui {own_words}") } else { own_words };
        }
        if draft.fresh_context {
            self.fresh_session_armed_threads.insert(thread_id.to_owned());
        }
        let visible = match draft.composer {
            ComposerKind::SideChat => {
                let composer = self.side_chat_composer_mut(thread_id);
                let below = crate::composer_md::to_markdown(composer);
                let focused = composer.focused;
                *composer = crate::composer_md::new_edit(&text_above(draft.text, &below));
                composer.focused = focused;
                self.active_right_panel_side_chat_id() == Some(thread_id)
            }
            ComposerKind::Master => {
                let below = crate::composer_md::to_markdown(&self.master.input);
                let focused = self.master.input.focused;
                self.master.input =
                    crate::composer_md::new_edit(&text_above(draft.text, &below));
                self.master.input.focused = focused;
                if !draft.attachments.is_empty() {
                    let files = self.uploaded_attachments(&draft.attachments);
                    self.master.attachments.splice(..0, files);
                }
                for ctx in draft.context_threads {
                    if !self.master.attached_threads.iter().any(|(_, id, _)| *id == ctx.1) {
                        self.master.attached_threads.push(ctx);
                    }
                }
                self.is_master_conversation_shown()
            }
            ComposerKind::Popout
                if self.popout_threads.get(thread_id).is_some_and(|h| !h.is_closed()) =>
            {
                let composer = self.popout_composer_mut(thread_id);
                let below = crate::composer_md::to_markdown(composer);
                let focused = composer.focused;
                *composer = crate::composer_md::new_edit(&text_above(draft.text, &below));
                composer.focused = focused;
                if !draft.attachments.is_empty() {
                    let files = self.uploaded_attachments(&draft.attachments);
                    self.popout_attachments_mut(thread_id).splice(..0, files);
                }
                true
            }
            ComposerKind::Main | ComposerKind::Popout => {
                let (notes, markdown) = split_line_notes(&draft.text);
                let returned = ComposerContent {
                    attachments: self.uploaded_attachments(&draft.attachments),
                    markdown,
                    context_threads: draft.context_threads,
                    line_notes: named(notes),
                    fanout_models: Vec::new(),
                };
                let selected = self.selected_thread.as_deref() == Some(thread_id);
                if !selected {
                    let waiting = self.returned_messages.remove(thread_id).unwrap_or_default();
                    self.returned_messages
                        .insert(thread_id.to_owned(), returned.above(waiting));
                } else if self.editing_queued_run.is_some() {
                    let aside = self.composer_aside.take().unwrap_or_default();
                    self.composer_aside = Some(returned.above(aside));
                } else {
                    let below = self.take_composer();
                    self.set_composer(returned.above(below));
                }
                selected && self.active_tab == WorkspaceTab::Chat
            }
        };
        let title = (!visible)
            .then(|| self.thread_by_id(thread_id))
            .flatten()
            .map(|t| t.title.trim())
            .filter(|t| !t.is_empty());
        self.set_error_banner(match title {
            Some(title) => format!("{error} Your text is back in “{title}”."),
            None => error,
        });
    }

    /// Moves a message that came back while the thread was closed into its composer.
    pub(super) fn open_returned_message(&mut self, thread_id: &str) {
        if let Some(returned) = self.returned_messages.remove(thread_id) {
            let below = self.take_composer();
            self.set_composer(returned.above(below));
        }
    }

    pub fn begin_edit_queued_run(&mut self, run_id: &str) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if self.still_being_queued(run_id) {
            return;
        }
        let Some(entry) = self.queued_run(&tid, run_id).cloned() else {
            return;
        };
        self.stop_dictation();
        self.close_diff_note();
        let replaced = self.take_composer();
        if self.editing_queued_run.is_none() {
            self.composer_aside = Some(replaced);
        }
        let typed = self.as_typed(&tid, &entry.message_id, &entry.text);
        self.editing_queued_run = Some((tid, run_id.to_owned()));
        let (notes, markdown) = split_line_notes(&typed);
        self.set_composer(ComposerContent {
            attachments: self.uploaded_attachments(&entry.attachments),
            markdown,
            line_notes: named(notes),
            ..ComposerContent::default()
        });
        self.composer.focused = true;
        self.request_focus_composer();
    }

    pub fn cancel_edit_queued_run(&mut self) {
        if self.editing_queued_run.is_some() {
            self.end_queued_edit();
            self.request_focus_composer();
        }
    }

    /// Stops editing the queued message and puts the draft it replaced back.
    pub(super) fn end_queued_edit(&mut self) {
        self.stop_dictation();
        self.editing_queued_run = None;
        let aside = self.composer_aside.take().unwrap_or_default();
        self.set_composer(aside);
        self.composer.focused = true;
    }

    /// Whether a queued message has yet to reach the server, which cannot change it before that.
    fn still_being_queued(&mut self, run_id: &str) -> bool {
        let waits = self.connection.is_live() && run_id.starts_with("pending-");
        if waits {
            self.set_notice_banner("That message is still being sent. Try again in a moment.");
        }
        waits
    }

    /// Takes a message out of the open thread's queue to do something else with it.
    pub(super) fn take_queued_run(&mut self, run_id: &str) -> Option<(String, QueuedRunItem)> {
        let tid = self.selected_thread.clone()?;
        if self.needs_server_to_send() || self.still_being_queued(run_id) {
            return None;
        }
        self.end_queued_edit_of(&tid, run_id);
        let queue = self.queued_runs.get_mut(&tid)?;
        let run = queue.remove(queue.iter().position(|q| q.run_id == run_id)?);
        Some((tid, run))
    }

    /// Shows a message in the queue again, where its age puts it.
    pub(super) fn put_queued_run_back(&mut self, thread_id: &str, run: QueuedRunItem) {
        let queue = self.queued_runs.entry(thread_id.to_owned()).or_default();
        if queue.iter().all(|q| q.run_id != run.run_id) {
            let idx = queue.iter().take_while(|q| q.created_at <= run.created_at).count();
            queue.insert(idx, run);
        }
    }

    /// The queued message is leaving the queue, so there is nothing left to edit.
    pub(super) fn end_queued_edit_of(&mut self, thread_id: &str, run_id: &str) {
        if self
            .editing_queued_run
            .as_ref()
            .is_some_and(|(tid, rid)| tid == thread_id && rid == run_id)
        {
            self.end_queued_edit();
        }
    }

    /// Ends an edit before the composer moves to another thread. The draft wins; without one, text
    /// the user changed becomes the draft.
    pub(super) fn leave_queued_edit(&mut self) {
        let Some((tid, run_id)) = self.editing_queued_run.take() else {
            return;
        };
        let edited = self.take_composer();
        let changed = self.queued_run(&tid, &run_id).is_none_or(|q| {
            self.as_typed(&tid, &q.message_id, &q.text).trim()
                != with_line_notes(&edited.line_notes, &edited.markdown).trim()
        });
        let mut draft = self.composer_aside.take().unwrap_or_default();
        if draft.is_empty() && changed {
            draft.markdown = edited.markdown;
            draft.line_notes = edited.line_notes;
        }
        self.set_composer(draft);
    }

    pub(super) fn queued_run(
        &self,
        thread_id: &str,
        run_id: &str,
    ) -> Option<&QueuedRunItem> {
        self.queued_runs
            .get(thread_id)?
            .iter()
            .find(|q| q.run_id == run_id)
    }
}

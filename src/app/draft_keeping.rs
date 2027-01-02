#![forbid(unsafe_code)]

//! Keeps everything unsent on disk as it is written, and puts it back when r3 is with that server
//! again: after a restart, a crash, or a while with another server.

use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use rune::TextEdit;

use super::*;
use crate::client::{ClientCommand, ClientEvent};
use crate::composer_md::{new_edit, to_markdown};
use crate::protocol::AssistantCitation;
use crate::saved_drafts::{
    DraftFiles, SavedAttachment, SavedDraft, SavedNewThread, SavedStash, ServerDrafts,
};
use crate::ui::theme::FastHasher;

use super::ATTACHMENT_FILE_GONE as FILE_GONE;

/// How long typing goes on before it is written down.
const SAVE_DELAY: Duration = Duration::from_millis(800);

/// How long quitting waits for the server to confirm a message it was just sent.
const CONFIRM_WAIT: Duration = Duration::from_secs(1);

/// How long quitting waits to get back what the server never confirmed.
const HAND_BACK_WAIT: Duration = Duration::from_millis(500);

#[derive(Debug, Default)]
pub struct DraftKeeper {
    pub files: DraftFiles,
    /// The server the drafts in memory belong to, once those on disk were put with them.
    pub(super) server: Option<String>,
    /// What the server calls each upload, and when it got it.
    uploaded_at: HashMap<String, i64>,
    seen: u64,
    due: Option<Instant>,
}

/// Empties disk-backed drafts after saving them away, without discarding memory-only state that
/// `ClientEvent::Connected` moves back into focus when the same origin reconnects.
fn forget_pooled_drafts(server: &mut super::other_servers::OtherServer) {
    let live = server.live.as_mut();
    let drafts = std::mem::take(&mut live.draft_threads);
    server.threads.retain(|t| !drafts.contains(&t.id));
    live.draft_thread_worktree.clear();
    live.draft_thread_base_ref.clear();
    live.draft_thread_pr_links.clear();
    live.in_flight_launches.clear();
    live.pending_worktree_base.clear();
    live.forked_worktree_pending.clear();
    live.composer_content = ComposerContent::default();
    live.composer_drafts.clear();
    live.composer_citations.clear();
    live.composer_citation_drafts.clear();
    live.composer_aside = None;
    live.composer_stashes.clear();
    live.returned_messages.clear();
    live.popout_composers.clear();
    live.side_chat_composers.clear();
    live.side_chat_citations.clear();
    live.queued_runs.clear();
    live.prompt_history.clear();
    live.draft_uploaded_at.clear();
    live.drafts_hydrated = false;
    live.timelines.clear();
    live.timeline_lru.clear();
    live.timeline_run_ids.clear();
    live.cached_thread_pages.clear();
    live.cached_thread_page_order.clear();
    live.thread_sequences.clear();
    live.stale_timeline_threads.clear();
}

/// Empties all sensitive/memory-only state (secrets, runtime requests, unsaved files, PR/git/task
/// drafts, Hub composer) when a different verified origin takes over the same environment ID.
fn forget_pooled_origin_state(server: &mut super::other_servers::OtherServer) {
    forget_pooled_drafts(server);
    let live = server.live.as_mut();
    live.runtime_requests = Default::default();
    live.secret_inputs.clear();
    live.secret_field_inputs.clear();
    live.unsaved_files.clear();
    live.git_drafts.clear();
    live.pr_reply = rune::TextEdit::new("");
    live.pr_comment = rune::TextEdit::new("");
    live.pr_reply_drafts.clear();
    live.pr_reviews = Default::default();
    live.task_drafts.clear();
    live.workflow_replies.clear();
    live.master.attachments.clear();
    live.master.input = crate::composer_md::new_edit("");
}

impl AppState {
    /// Whether unsent messages survive leaving the server and quitting.
    pub fn keeps_drafts(&self) -> bool {
        self.draft_keeper.files.keeps() && self.draft_keeper.server.is_some()
    }

    /// Writes down what changed, a moment after it did.
    pub fn poll_drafts(&mut self, tx: &mut rune::Tx) {
        if self.draft_keeper.server.is_none() {
            return;
        }
        let now = Instant::now();
        if let Some(due) = self.draft_keeper.due {
            if now >= due {
                self.save_drafts();
            }
            return;
        }
        if self.drafts_fingerprint() != self.draft_keeper.seen {
            self.draft_keeper.due = Some(now + SAVE_DELAY);
            tx.wake_after(SAVE_DELAY);
        }
    }

    pub(super) fn save_drafts(&mut self) {
        let Some(server) = self.draft_keeper.server.clone() else {
            return;
        };
        self.draft_keeper.due = None;
        self.draft_keeper.seen = self.drafts_fingerprint();
        let drafts = self.unsent();
        self.draft_keeper.files.save(&server, drafts);
    }

    /// Leaves the server's drafts to the disk. What is in memory is about to go.
    pub(super) fn put_drafts_away(&mut self) {
        self.save_drafts();
        self.draft_keeper.server = None;
        self.draft_keeper.uploaded_at.clear();
        self.draft_keeper.due = None;
    }

    /// Flushes the currently focused environment's drafts to disk and returns its `DraftKeeper`
    /// binding so it can be parked inside `EnvironmentSessionData` during an environment hot-swap.
    pub(super) fn take_draft_keeper_binding(&mut self) -> (Option<String>, HashMap<String, i64>) {
        self.save_drafts();
        self.draft_keeper.due = None;
        (
            self.draft_keeper.server.take(),
            std::mem::take(&mut self.draft_keeper.uploaded_at),
        )
    }

    /// Rebinds `DraftKeeper` to the newly focused environment, hydrating its disk drafts once on
    /// first focus and synchronizing `seen` so `poll_drafts` never cross-writes between environments.
    pub(super) fn restore_draft_keeper_binding(
        &mut self,
        server: Option<String>,
        uploaded_at: HashMap<String, i64>,
        already_hydrated: bool,
    ) {
        let needs_disk = !already_hydrated || server.is_none();
        // `restore_drafts` takes a server it is already bound to as one whose drafts are in memory.
        self.draft_keeper.server = server.filter(|_| !needs_disk);
        self.draft_keeper.uploaded_at = uploaded_at;
        self.draft_keeper.due = None;
        if needs_disk {
            self.restore_drafts();
            self.upload_restored_files();
        }
        self.draft_keeper.seen = self.drafts_fingerprint();
    }

    /// Persists unsent drafts for every pooled background environment to disk under its own server key.
    pub(super) fn save_pooled_drafts(&mut self) {
        if !self.draft_keeper.files.keeps() {
            return;
        }
        let now = self.adjusted_epoch_ms();
        for server in self.other_servers.list_mut() {
            // Only write disk state for environments whose drafts were put back in memory, so an
            // unvisited background environment never clobbers its on-disk drafts!
            if !server.live.drafts_hydrated {
                continue;
            }
            let Some(key) = Self::pooled_scope_key(&self.persisted, server) else { continue };
            let drafts = Self::unsent_for_pooled(server, now);
            self.draft_keeper.files.save(&key, drafts);
        }
    }

    /// Whose drafts the ones in a background server's memory are. The same as `draft_server_key`
    /// was for it while it was open.
    fn pooled_scope_key(
        persisted: &crate::storage::PersistedState,
        server: &super::other_servers::OtherServer,
    ) -> Option<String> {
        let live = &server.live;
        if let Some(key) = live.draft_server_key.as_ref().or(live.last_connected_server_key.as_ref()) {
            return Some(key.clone());
        }
        let key = Self::server_scope_key(
            persisted,
            &server.id,
            live.connected_via_t3_connect,
            live.active_ssh_tunnel.as_ref(),
            &live.connection,
        )?;
        let is_reached = matches!(live.connection, ConnectionState::Connected { .. });
        if key != server.id || is_reached {
            return Some(key);
        }
        // Nothing says how it was reached, and its bare ID would make it a server on this computer.
        Some(Self::saved_scope_keys(persisted, &server.id).into_iter().next().unwrap_or(key))
    }

    /// Binds a background server that just answered to the drafts and cached threads of the origin
    /// that did. Drafts from another origin with the same ID are put away first, as they are when
    /// the open server changes.
    pub(super) fn bind_pooled_server_key(&mut self, id: &str) {
        let now = self.adjusted_epoch_ms();
        let Some(server) = self.other_servers.get_mut(id) else { return };
        let Some(key) = Self::server_scope_key(
            &self.persisted,
            &server.id,
            server.live.connected_via_t3_connect,
            server.live.active_ssh_tunnel.as_ref(),
            &server.live.connection,
        ) else {
            return;
        };
        let before = server
            .live
            .draft_server_key
            .clone()
            .or_else(|| server.live.last_connected_server_key.clone());
        let mut scope_changed = false;
        if let Some(before) = before.filter(|before| *before != key) {
            if server.live.drafts_hydrated {
                let drafts = Self::unsent_for_pooled(server, now);
                self.draft_keeper.files.save(&before, drafts);
            }
            forget_pooled_origin_state(server);
            scope_changed = true;
        }
        server.live.last_connected_server_key = Some(key.clone());
        server.live.draft_server_key = Some(key);
        if scope_changed {
            // A different origin claiming the same environment ID must never inherit pending
            // Hub attachments queued for the prior origin.
            let norm = super::master_feed::norm_env_id(id);
            self.master_feed.attachment_envs.retain(|_, owner| owner != &norm);
            self.fail_hub_attachments_without_server();
        }
    }

    /// Leaves the drafts of a background server that is about to be dropped to the disk, if they
    /// are kept there.
    pub(super) fn put_pooled_drafts_away(&mut self, server: &mut super::other_servers::OtherServer) {
        if !server.live.drafts_hydrated || !self.draft_keeper.files.keeps() {
            return;
        }
        let now = self.adjusted_epoch_ms();
        if let Some(key) = Self::pooled_scope_key(&self.persisted, server) {
            let drafts = Self::unsent_for_pooled(server, now);
            self.draft_keeper.files.save(&key, drafts);
            forget_pooled_drafts(server);
        }
    }

    fn unsent_for_pooled(server: &mut super::other_servers::OtherServer, now: i64) -> ServerDrafts {
        let live = server.live.as_mut();
        let mut live_ready_ids = HashSet::new();
        for attachment in live
            .composer_content
            .attachments
            .iter()
            .chain(live.composer_aside.iter().flat_map(|c| &c.attachments))
            .chain(live.composer_drafts.values().flat_map(|c| &c.attachments))
            .chain(live.returned_messages.values().flat_map(|c| &c.attachments))
            .chain(live.composer_stashes.iter().flat_map(|s| &s.content.attachments))
        {
            if let ComposerAttachmentStatus::Ready(id) = &attachment.status {
                live_ready_ids.insert(id.clone());
                live.draft_uploaded_at.entry(id.clone()).or_insert(now);
            }
        }
        live.draft_uploaded_at
            .retain(|id, _| live_ready_ids.contains(id));

        let save_content = |uploaded_at: &HashMap<String, i64>,
                            content: &ComposerContent,
                            citations: &[AssistantCitation]|
         -> SavedDraft {
            SavedDraft {
                markdown: content.markdown.clone(),
                attachments: content
                    .attachments
                    .iter()
                    .map(|a| SavedAttachment {
                        local_id: a.local_id.clone(),
                        kind: a.kind.clone(),
                        name: a.name.clone(),
                        mime_type: a.mime_type.clone(),
                        size_bytes: a.size_bytes,
                        uploaded: match &a.status {
                            ComposerAttachmentStatus::Ready(id) => {
                                Some((id.clone(), *uploaded_at.get(id).unwrap_or(&0)))
                            }
                            _ => None,
                        },
                    })
                    .collect(),
                context_threads: content.context_threads.clone(),
                line_notes: content.line_notes.clone(),
                fanout_models: content.fanout_models.clone(),
                citations: citations.to_vec(),
            }
        };

        let mut unsent = ServerDrafts::default();
        for (thread_id, content) in live.composer_drafts.main() {
            unsent
                .composers
                .insert(thread_id.clone(), save_content(&live.draft_uploaded_at, content, &[]));
        }
        for (thread_id, citations) in &live.composer_citation_drafts {
            unsent.composers.entry(thread_id.clone()).or_default().citations = citations.clone();
        }
        if let Some(thread_id) = &live.selected_thread {
            let open = save_content(
                &live.draft_uploaded_at,
                &live.composer_content,
                &live.composer_citations,
            );
            unsent.composers.insert(thread_id.clone(), open);
        }
        for (thread_id, returned) in &live.returned_messages {
            let mut returned = save_content(&live.draft_uploaded_at, returned, &[]);
            let below = unsent.composers.remove(thread_id).unwrap_or_default();
            returned.markdown = super::message_drafts::text_above(returned.markdown, &below.markdown);
            returned.attachments.extend(below.attachments);
            returned.context_threads.extend(below.context_threads);
            returned.line_notes.extend(below.line_notes);
            returned.citations = below.citations;
            unsent.composers.insert(thread_id.clone(), returned);
        }
        for (thread_id, content) in &live.composer_drafts.popouts {
            unsent
                .popouts
                .insert(thread_id.clone(), save_content(&live.draft_uploaded_at, content, &[]));
        }
        for (thread_id, edit) in &live.popout_composers {
            unsent.popouts.entry(thread_id.clone()).or_default().markdown = to_markdown(edit);
        }
        for (thread_id, edit) in &live.side_chat_composers {
            unsent.side_chats.entry(thread_id.clone()).or_default().markdown = to_markdown(edit);
        }
        for (thread_id, citations) in &live.side_chat_citations {
            unsent.side_chats.entry(thread_id.clone()).or_default().citations = citations.clone();
        }
        for drafts in [&mut unsent.composers, &mut unsent.popouts, &mut unsent.side_chats] {
            drafts.retain(|_, draft| !draft.is_empty());
        }
        unsent.stashes = live
            .composer_stashes
            .iter()
            .map(|stash| SavedStash {
                id: stash.id.clone(),
                preview: stash.preview.clone(),
                draft: save_content(&live.draft_uploaded_at, &stash.content, &stash.citations),
            })
            .collect();
        unsent.new_threads = server
            .threads
            .iter()
            .filter(|t| live.draft_threads.contains(&t.id))
            .filter(|t| {
                unsent.composers.contains_key(&t.id)
                    || unsent.popouts.contains_key(&t.id)
                    || live.draft_thread_pr_links.contains_key(&t.id)
            })
            .map(|t| SavedNewThread {
                thread: t.clone(),
                use_worktree: live.draft_thread_worktree.get(&t.id).copied(),
                base_ref: live.draft_thread_base_ref.get(&t.id).cloned(),
                pull_request: live.draft_thread_pr_links.get(&t.id).cloned(),
            })
            .collect();
        unsent
    }

    fn has_any_unconfirmed_messages(&self) -> bool {
        if self.has_unconfirmed_messages() {
            return true;
        }
        self.other_servers.list().iter().any(|s| {
            s.live
                .timelines
                .values()
                .flatten()
                .any(|item| item.id().starts_with("local-"))
                || s.live
                    .queued_runs
                    .values()
                    .flatten()
                    .any(|run| run.run_id.starts_with("pending-"))
        })
    }

    /// Disconnects focused and pooled environments before quitting. Messages on their way get a
    /// moment to arrive under one shared deadline, and become drafts again if unconfirmed.
    pub(super) fn leave_server_for_good(&mut self) {
        let keeps = self.draft_keeper.files.keeps();
        let is_sending = |s: &Self| keeps && s.has_any_unconfirmed_messages();
        let any_socket_live = |s: &Self| {
            s.socket_is_live()
                || s.other_servers
                    .list()
                    .iter()
                    .any(|o| o.reach == super::other_servers::Reach::Live && o.bridge.is_some())
        };
        let until = Instant::now() + CONFIRM_WAIT;
        while is_sending(self) && any_socket_live(self) && Instant::now() < until {
            self.poll_bridge();
            let pooled_events: Vec<(String, Vec<ClientEvent>)> = self
                .other_servers
                .list()
                .iter()
                .filter_map(|o| {
                    let evs = o.bridge.as_ref()?.drain();
                    (!evs.is_empty()).then(|| (o.id.clone(), evs))
                })
                .collect();
            for (id, evs) in pooled_events {
                for ev in evs {
                    self.hear_other_server(&id, ev);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let mut waiting_focused = self.bridge.is_some();
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::Disconnect);
        }
        let mut waiting_pooled: HashSet<String> = HashSet::new();
        for other in self.other_servers.list() {
            if let Some(bridge) = other.bridge.as_ref() {
                bridge.send(ClientCommand::Disconnect);
                waiting_pooled.insert(other.id.clone());
            }
        }
        if let Some(bridge) = self.pending_additive_bridge.take() {
            bridge.send(ClientCommand::CancelConnect);
            bridge.retire();
        }

        let until = Instant::now() + HAND_BACK_WAIT;
        while is_sending(self)
            && (waiting_focused || !waiting_pooled.is_empty())
            && Instant::now() < until
        {
            if waiting_focused {
                for event in self.bridge.as_ref().map(|b| b.drain()).unwrap_or_default() {
                    if matches!(event, ClientEvent::Disconnected) {
                        waiting_focused = false;
                        break;
                    }
                    self.apply_event(event);
                }
            }
            if !waiting_pooled.is_empty() {
                let pooled_events: Vec<(String, Vec<ClientEvent>)> = self
                    .other_servers
                    .list()
                    .iter()
                    .filter(|o| waiting_pooled.contains(&o.id))
                    .filter_map(|o| {
                        let evs = o.bridge.as_ref()?.drain();
                        (!evs.is_empty()).then(|| (o.id.clone(), evs))
                    })
                    .collect();
                for (id, evs) in pooled_events {
                    for ev in evs {
                        if matches!(ev, ClientEvent::Disconnected) {
                            waiting_pooled.remove(&id);
                            break;
                        }
                        self.hear_other_server(&id, ev);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.save_drafts();
        self.save_pooled_drafts();
    }

    fn has_unconfirmed_messages(&self) -> bool {
        self.timelines.values().flatten().any(|item| item.id().starts_with("local-"))
            || self.queued_runs.values().flatten().any(|run| run.run_id.starts_with("pending-"))
    }

    pub(super) fn keep_attached_file(&mut self, local_id: &str, bytes: Arc<[u8]>) {
        self.draft_keeper.files.keep_file(local_id, bytes);
    }

    fn unsent(&mut self) -> ServerDrafts {
        let now = self.adjusted_epoch_ms();
        let mut live_ready_ids = HashSet::new();
        for attachment in self
            .composer_attachments
            .iter()
            .chain(self.composer_aside.iter().flat_map(|c| &c.attachments))
            .chain(self.composer_drafts.values().flat_map(|c| &c.attachments))
            .chain(self.returned_messages.values().flat_map(|c| &c.attachments))
            .chain(self.composer_stashes.iter().flat_map(|s| &s.content.attachments))
        {
            if let ComposerAttachmentStatus::Ready(id) = &attachment.status {
                live_ready_ids.insert(id.clone());
                self.draft_keeper.uploaded_at.entry(id.clone()).or_insert(now);
            }
        }
        self.draft_keeper
            .uploaded_at
            .retain(|id, _| live_ready_ids.contains(id));

        let mut unsent = ServerDrafts::default();
        for (thread_id, content) in self.composer_drafts.main() {
            unsent.composers.insert(thread_id.clone(), self.saved(content, &[]));
        }
        for (thread_id, citations) in &self.composer_citation_drafts {
            unsent.composers.entry(thread_id.clone()).or_default().citations = citations.clone();
        }
        if let Some(thread_id) = &self.selected_thread {
            let open = self.saved(&self.open_draft(), &self.composer_citations);
            unsent.composers.insert(thread_id.clone(), open);
        }
        for (thread_id, returned) in &self.returned_messages {
            let mut returned = self.saved(returned, &[]);
            let below = unsent.composers.remove(thread_id).unwrap_or_default();
            returned.markdown = super::message_drafts::text_above(returned.markdown, &below.markdown);
            returned.attachments.extend(below.attachments);
            returned.context_threads.extend(below.context_threads);
            returned.line_notes.extend(below.line_notes);
            returned.citations = below.citations;
            unsent.composers.insert(thread_id.clone(), returned);
        }
        for (thread_id, content) in &self.composer_drafts.popouts {
            unsent.popouts.insert(thread_id.clone(), self.saved(content, &[]));
        }
        for (thread_id, edit) in &self.popout_composers {
            unsent.popouts.entry(thread_id.clone()).or_default().markdown = to_markdown(edit);
        }
        for (thread_id, edit) in &self.side_chat_composers {
            unsent.side_chats.entry(thread_id.clone()).or_default().markdown = to_markdown(edit);
        }
        for (thread_id, citations) in &self.side_chat_citations {
            unsent.side_chats.entry(thread_id.clone()).or_default().citations = citations.clone();
        }
        for drafts in [&mut unsent.composers, &mut unsent.popouts, &mut unsent.side_chats] {
            drafts.retain(|_, draft| !draft.is_empty());
        }
        unsent.stashes = self
            .composer_stashes
            .iter()
            .map(|stash| SavedStash {
                id: stash.id.clone(),
                preview: stash.preview.clone(),
                draft: self.saved(&stash.content, &stash.citations),
            })
            .collect();
        unsent.new_threads = self
            .threads
            .iter()
            .filter(|t| self.draft_threads.contains(&t.id))
            .filter(|t| {
                unsent.composers.contains_key(&t.id)
                    || unsent.popouts.contains_key(&t.id)
                    || self.draft_thread_pr_links.contains_key(&t.id)
            })
            .map(|t| SavedNewThread {
                thread: t.clone(),
                use_worktree: self.draft_thread_worktree.get(&t.id).copied(),
                base_ref: self.draft_thread_base_ref.get(&t.id).cloned(),
                pull_request: self.draft_thread_pr_links.get(&t.id).cloned(),
            })
            .collect();
        unsent
    }

    /// The open composer's own draft, which isn't always what it shows.
    fn open_draft(&self) -> ComposerContent {
        let shown = || ComposerContent {
            markdown: to_markdown(&self.composer),
            attachments: self.composer_attachments.clone(),
            context_threads: self.composer_context_threads.clone(),
            line_notes: self.line_notes_to_keep(),
            fanout_models: self.composer_fanout_models.clone(),
        };
        if self.editing_queued_run.is_some() {
            // An unfinished edit of a queued message is only the draft when there is no other.
            let aside = self.composer_aside.clone().unwrap_or_default();
            return if aside.is_empty() { shown() } else { aside };
        }
        let mut open = shown();
        if self.prompt_history_cursor.is_some() {
            open.markdown = self.prompt_history_saved_draft.clone();
        }
        open
    }

    fn saved(&self, content: &ComposerContent, citations: &[AssistantCitation]) -> SavedDraft {
        SavedDraft {
            markdown: content.markdown.clone(),
            attachments: content
                .attachments
                .iter()
                .map(|a| SavedAttachment {
                    local_id: a.local_id.clone(),
                    kind: a.kind.clone(),
                    name: a.name.clone(),
                    mime_type: a.mime_type.clone(),
                    size_bytes: a.size_bytes,
                    uploaded: match &a.status {
                        ComposerAttachmentStatus::Ready(id) => {
                            Some((id.clone(), *self.draft_keeper.uploaded_at.get(id).unwrap_or(&0)))
                        }
                        _ => None,
                    },
                })
                .collect(),
            context_threads: content.context_threads.clone(),
            line_notes: content.line_notes.clone(),
            fanout_models: content.fanout_models.clone(),
            citations: citations.to_vec(),
        }
    }

    /// Changes whenever `unsent` may. It runs on every poll, so it only looks at what the user
    /// types into, and at the size of the rest.
    fn drafts_fingerprint(&self) -> u64 {
        fn files(attachments: &[ComposerAttachment], h: &mut FastHasher) {
            for a in attachments {
                a.local_id.hash(h);
                std::mem::discriminant(&a.status).hash(h);
            }
        }
        fn content(c: &ComposerContent, h: &mut FastHasher) {
            c.markdown.len().hash(h);
            files(&c.attachments, h);
            (c.context_threads.len(), c.fanout_models.len()).hash(h);
            c.line_notes.hash(h);
        }
        fn unordered<'a, T: 'a>(
            entries: impl IntoIterator<Item = (&'a String, T)>,
            h: &mut FastHasher,
            each: impl Fn(T, &mut FastHasher),
        ) {
            let mut all = 0_u64;
            for (key, value) in entries {
                let mut one = FastHasher::new();
                key.hash(&mut one);
                each(value, &mut one);
                all = all.wrapping_add(one.finish());
            }
            all.hash(h);
        }
        let mut h = FastHasher::new();
        self.selected_thread.hash(&mut h);
        self.composer.hash(&mut h);
        self.prompt_history_cursor.is_some().hash(&mut h);
        self.editing_queued_run.is_some().hash(&mut h);
        files(&self.composer_attachments, &mut h);
        (self.composer_context_threads.len(), self.composer_fanout_models.len()).hash(&mut h);
        self.composer_citations.hash(&mut h);
        self.composer_line_notes.hash(&mut h);
        self.diff_note.as_ref().map(|open| &open.body.text).hash(&mut h);
        self.composer_drafts
            .main()
            .cached_hash(1, |m| {
                let mut h = FastHasher::new();
                unordered(m, &mut h, content);
                h.finish()
            })
            .hash(&mut h);
        self.composer_drafts
            .popouts
            .cached_hash(2, |m| {
                let mut h = FastHasher::new();
                unordered(m, &mut h, content);
                h.finish()
            })
            .hash(&mut h);
        unordered(&self.returned_messages, &mut h, content);
        unordered(&self.popout_composers, &mut h, |edit: &TextEdit, h| edit.hash(h));
        unordered(&self.side_chat_composers, &mut h, |edit: &TextEdit, h| edit.hash(h));
        unordered(&self.composer_citation_drafts, &mut h, |c, h| c.hash(h));
        unordered(&self.side_chat_citations, &mut h, |c, h| c.hash(h));
        for stash in &self.composer_stashes {
            stash.id.hash(&mut h);
            files(&stash.content.attachments, &mut h);
        }
        unordered(self.draft_threads.iter().map(|id| (id, ())), &mut h, |(), _| {});
        unordered(&self.draft_thread_worktree, &mut h, |on, h| on.hash(h));
        unordered(&self.draft_thread_base_ref, &mut h, |base, h| base.hash(h));
        h.finish()
    }

    /// Puts what was unsent on this server back where it was written.
    pub(super) fn restore_drafts(&mut self) {
        let Some(server) = self.draft_server_key() else {
            return;
        };
        if self.draft_keeper.server.as_ref() == Some(&server) {
            return;
        }
        let mut kept = self.draft_keeper.files.of(&server);
        // Transparent one-time migration from pre-multi-route URL/SSH-scoped draft keys.
        if kept.is_empty()
            && let Some(legacy_key) = self.legacy_draft_server_key()
            && legacy_key != server
        {
            let legacy = self.draft_keeper.files.of(&legacy_key);
            if !legacy.is_empty() {
                self.draft_keeper.files.save(&server, legacy.clone());
                self.draft_keeper
                    .files
                    .forget_matching(|k| k == legacy_key);
                kept = legacy;
            }
        }
        self.draft_keeper.server = Some(server);
        for new in kept.new_threads {
            let id = new.thread.id.clone();
            if self.thread_by_id(&id).is_some() {
                continue;
            }
            self.threads.insert(0, new.thread);
            self.timelines.insert(id.clone(), Vec::new());
            if let Some(use_worktree) = new.use_worktree {
                self.draft_thread_worktree.insert(id.clone(), use_worktree);
            }
            if let Some(base_ref) = new.base_ref {
                self.draft_thread_base_ref.insert(id.clone(), base_ref);
            }
            if let Some(pr) = new.pull_request {
                self.draft_thread_pr_links.insert(id.clone(), pr);
            }
            self.draft_threads.insert(id);
        }
        for (thread_id, draft) in kept.composers {
            let (content, citations) = self.restored(draft);
            if !content.is_empty() {
                let typed = self.composer_drafts.remove(&thread_id).unwrap_or_default();
                self.composer_drafts.insert(thread_id.clone(), content.above(typed));
            }
            if !citations.is_empty() {
                self.composer_citation_drafts.entry(thread_id).or_default().splice(..0, citations);
            }
        }
        for (thread_id, draft) in kept.popouts {
            let (mut content, _) = self.restored(draft);
            let markdown = std::mem::take(&mut content.markdown);
            self.popout_composers.entry(thread_id.clone()).or_insert_with(|| new_edit(&markdown));
            if !content.is_empty() {
                self.composer_drafts.popouts.entry(thread_id).or_insert(content);
            }
        }
        for (thread_id, draft) in kept.side_chats {
            if !draft.markdown.is_empty() {
                self.side_chat_composers
                    .entry(thread_id.clone())
                    .or_insert_with(|| new_edit(&draft.markdown));
            }
            if !draft.citations.is_empty() {
                self.side_chat_citations.entry(thread_id).or_insert(draft.citations);
            }
        }
        for stash in kept.stashes {
            let (content, citations) = self.restored(stash.draft);
            self.composer_stashes.push(ComposerStashEntry {
                id: stash.id,
                content,
                citations,
                preview: stash.preview,
            });
        }
        self.show_kept_draft();
        self.draft_keeper.seen = self.drafts_fingerprint();
        self.upload_restored_files();
    }

    /// Moves what was kept for the open thread into its composer, when that thread was opened in
    /// another way than `select_thread`.
    pub(super) fn show_kept_draft(&mut self) {
        let Some(thread_id) = self.selected_thread.clone() else { return };
        if let Some(kept) = self.composer_drafts.remove(&thread_id) {
            let typed = self.take_composer();
            self.set_composer(kept.above(typed));
        }
        if let Some(kept) = self.composer_citation_drafts.remove(&thread_id) {
            self.composer_citations.splice(..0, kept);
        }
    }

    fn restored(&mut self, draft: SavedDraft) -> (ComposerContent, Vec<AssistantCitation>) {
        let now = self.adjusted_epoch_ms();
        let mut attachments = Vec::new();
        for file in draft.attachments {
            let on_server = file.on_server(now).map(str::to_owned);
            let is_image = file.kind == "image";
            let bytes = (is_image || on_server.is_none())
                .then(|| self.draft_keeper.files.read_file(&file.local_id))
                .flatten();
            let is_gone = on_server.is_none() && bytes.is_none();
            let bytes: Option<Arc<[u8]>> =
                bytes.filter(|_| is_image || on_server.is_none()).map(Arc::from);
            let preview = is_image
                .then(|| {
                    bytes.as_ref().map(|bytes| {
                        let preview = self.image_cache.load_scaled(Arc::clone(bytes), 96.0, 2.0);
                        for key in std::iter::once(&file.local_id).chain(&on_server) {
                            self.cache_attachment_preview(key.clone(), preview.clone());
                            self.cache_attachment_raw_bytes(key.clone(), Arc::clone(bytes));
                        }
                        preview
                    })
                })
                .flatten();
            if let (Some(id), Some((_, at))) = (&on_server, file.uploaded) {
                self.draft_keeper.uploaded_at.insert(id.clone(), at);
            }
            attachments.push(ComposerAttachment {
                local_id: file.local_id,
                kind: file.kind,
                name: file.name,
                mime_type: file.mime_type,
                size_bytes: file.size_bytes,
                status: match on_server {
                    Some(id) => ComposerAttachmentStatus::Ready(id),
                    None if is_gone => ComposerAttachmentStatus::Failed(FILE_GONE.to_owned()),
                    None => ComposerAttachmentStatus::Waiting,
                },
                preview,
                raw_bytes: bytes,
            });
        }
        let content = ComposerContent {
            markdown: draft.markdown,
            attachments,
            context_threads: draft.context_threads,
            line_notes: draft.line_notes,
            fanout_models: draft.fanout_models,
        };
        (content, draft.citations)
    }

    /// Uploads files again that the server no longer has, or never got.
    pub(super) fn upload_restored_files(&mut self) {
        let _ = self.upload_pending_attachments(false);
    }

    /// Uploads queued (`Waiting`) attachments and, when `retry_failed` is true (on reconnect),
    /// also retries retryable failed uploads across every draft surface. Returns `true` if any
    /// previously failed upload was retried.
    ///
    /// The Hub's composers hold files for whichever server they were attached for. Only those of
    /// the open server go to it. `upload_pending_hub_attachments` sends the others to theirs.
    pub(super) fn upload_pending_attachments(&mut self, retry_failed: bool) -> bool {
        if !self.connection.is_live() || self.connection.is_offline_or_reconnecting() {
            return false;
        }
        self.fail_hub_attachments_without_server();
        let env_id = super::master_feed::norm_env_id(&self.environment.environment_id);
        let pending: Vec<PendingUpload> = self
            .composer_attachments
            .iter()
            .chain(self.hub_attachments_of(&env_id))
            .chain(self.composer_drafts.values().flat_map(|c| &c.attachments))
            .chain(self.composer_aside.iter().flat_map(|c| &c.attachments))
            .chain(self.returned_messages.values().flat_map(|c| &c.attachments))
            .chain(self.composer_stashes.iter().flat_map(|s| &s.content.attachments))
            .filter_map(|a| pending_upload(a, retry_failed))
            .collect();
        self.start_uploads(pending, Self::send_live)
    }

    /// Uploads what the Hub's composers hold for background server `id`, and to no other, now that
    /// it is there again.
    pub(super) fn upload_pending_hub_attachments(&mut self, id: &str) {
        let is_live = self.other_servers.get(id).is_some_and(|o| {
            o.reach == super::other_servers::Reach::Live && o.bridge.is_some()
        });
        if !is_live {
            return;
        }
        let pending: Vec<PendingUpload> = self
            .hub_attachments_of(&super::master_feed::norm_env_id(id))
            .filter_map(|a| pending_upload(a, true))
            .collect();
        if pending.is_empty() {
            return;
        }
        let retried_failed = self.start_uploads(pending, |s, cmd| s.send_to_env(id, cmd));
        if retried_failed
            && self
                .error_banner
                .as_deref()
                .is_some_and(|e| e.starts_with("Attachment upload failed"))
        {
            self.clear_error_banner();
        }
        self.master_feed.bump();
    }

    /// The files in the Hub's composers (focused and parked) that were attached for `env_id`.
    fn hub_attachments_of(&self, env_id: &str) -> impl Iterator<Item = &ComposerAttachment> {
        self.master
            .attachments
            .iter()
            .chain(&self.master_feed.new_work.attachments)
            .chain(
                self.other_servers
                    .list()
                    .iter()
                    .flat_map(|s| s.live.master.attachments.iter()),
            )
            .filter(move |a| {
                self.master_feed
                    .attachment_envs
                    .get(&a.local_id)
                    .is_some_and(|owner| owner == env_id)
            })
    }

    /// A file whose server was forgotten (or changed verified origin) must not go to another one
    /// on automatic or manual retry.
    pub(super) fn fail_hub_attachments_without_server(&mut self) {
        let envs = &self.master_feed.attachment_envs;
        let mut changed = false;
        for file in self
            .master
            .attachments
            .iter_mut()
            .chain(&mut self.master_feed.new_work.attachments)
            .chain(
                self.other_servers
                    .list_mut()
                    .iter_mut()
                    .flat_map(|s| s.live.master.attachments.iter_mut()),
            )
        {
            if !envs.contains_key(&file.local_id)
                && !matches!(file.status, ComposerAttachmentStatus::Ready(_))
            {
                file.status =
                    ComposerAttachmentStatus::Failed(super::ATTACHMENT_REATTACH_ON_ENV.to_owned());
                changed = true;
            }
        }
        if changed {
            self.master_feed.bump();
        }
    }

    fn start_uploads(
        &mut self,
        pending: Vec<PendingUpload>,
        send: impl Fn(&Self, ClientCommand) -> bool,
    ) -> bool {
        let mut retried_any_failed = false;
        for PendingUpload { file, was_failed } in pending {
            let bytes = file
                .raw_bytes
                .clone()
                .or_else(|| self.draft_keeper.files.read_file(&file.local_id).map(Arc::from));
            if let Some(attachment) = self.draft_attachment_mut(&file.local_id) {
                attachment.status = match &bytes {
                    Some(b) => {
                        if attachment.is_image() || attachment.raw_bytes.is_none() {
                            attachment.raw_bytes = Some(Arc::clone(b));
                        }
                        ComposerAttachmentStatus::Uploading
                    }
                    None => ComposerAttachmentStatus::Failed(FILE_GONE.to_owned()),
                };
            }
            if let Some(bytes) = bytes {
                self.hide_attachment_tooltips(&file.local_id);
                if was_failed {
                    retried_any_failed = true;
                }
                send(
                    self,
                    ClientCommand::UploadAttachment {
                        local_id: file.local_id,
                        kind: file.kind,
                        name: file.name,
                        mime_type: file.mime_type,
                        bytes,
                    },
                );
            }
        }
        retried_any_failed
    }
}

struct PendingUpload {
    file: ComposerAttachment,
    was_failed: bool,
}

fn pending_upload(file: &ComposerAttachment, retry_failed: bool) -> Option<PendingUpload> {
    let was_failed = match &file.status {
        ComposerAttachmentStatus::Waiting => false,
        ComposerAttachmentStatus::Failed(err)
            if retry_failed && super::is_auto_retryable_attachment_error(err) =>
        {
            true
        }
        _ => return None,
    };
    Some(PendingUpload { file: file.clone(), was_failed })
}

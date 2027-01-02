#![forbid(unsafe_code)]

use super::composer_menu::{AppCommand, ComposerMenu, detect_trigger_in_edit};
use super::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Instant;

use rune::{ClipboardContent, ClipboardImage, CopyError, CopyImageError, TextEdit, Tx};
use uuid::Uuid;

use crate::client::{
    ClientCommand, ComposerKind, LaunchThreadRequest, MessageDraft, QueueChange,
};
use crate::protocol::{
    ChatAttachmentSummary, MAX_FILE_ATTACHMENT_BYTES, MAX_IMAGE_ATTACHMENT_BYTES,
    ModelSelection, ProviderOptionDescriptor, ResolvedThreadPr,
    ThreadLineage, ThreadShell, TimelineItem, infer_mime_type_for_name, is_supported_image_mime,
    now_iso8601_utc,
};

/// How a thread that has yet to start on the server should start.
pub(super) struct WaitingLaunch {
    /// Never sent anything, as opposed to a fork whose worktree is made with its first message.
    pub(super) was_draft: bool,
    pub(super) use_worktree: bool,
    pub(super) base_ref: Option<String>,
    pub(super) link_pr: Option<ResolvedThreadPr>,
}

/// Whether a thread already has an explicit title (as opposed to the default `"New thread"`
/// placeholder).
pub(super) fn has_explicit_thread_title(title: &str) -> bool {
    let trimmed = title.trim();
    !trimmed.is_empty() && trimmed != "New thread"
}

/// Short single-line title seed derived from the shown prompt text and its attachments, used both
/// as the optimistic frame-0 title and as the server's `titleSeed` / `launchThread.title`.
pub(super) fn derive_title_seed(
    shown_text: &str,
    attachments: &[ChatAttachmentSummary],
    max_chars: usize,
) -> Option<String> {
    let clean = crate::protocol::truncate_title_seed(
        &crate::protocol::clean_user_message_text(shown_text),
        max_chars,
    );
    if !clean.is_empty() {
        return Some(clean);
    }
    let image_count = attachments.iter().filter(|a| a.is_image()).count();
    if image_count == 1 {
        return Some("Attached image".to_owned());
    }
    if image_count > 1 {
        return Some("Attached images".to_owned());
    }
    if let Some(first) = attachments.first() {
        let name = crate::protocol::single_line_title(first.name.trim());
        let name = name.trim();
        if !name.is_empty() {
            return Some(crate::protocol::truncate_title_seed(
                &format!("File: {name}"),
                max_chars,
            ));
        }
    }
    None
}

/// A selection, marked as a quote.
fn quote_block(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty())
        .then(|| trimmed.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n"))
}

/// A draft with a quote under it, ready for a reply.
fn with_quote(draft: &str, quoted: &str) -> String {
    if draft.trim().is_empty() {
        format!("{quoted}\n\n")
    } else {
        format!("{}\n\n{quoted}\n\n", draft.trim_end())
    }
}

fn place_caret_at_end(edit: &mut TextEdit) {
    let end = edit.text.len();
    edit.anchor = end;
    edit.focus = end;
    edit.focused = true;
}

fn write_speech_into_edit(
    edit: &mut TextEdit,
    place: Option<(usize, usize)>,
    spoken: &str,
) -> (usize, usize) {
    let end = edit.text.len();
    let (from, to) = place.unwrap_or((end, end));
    let spaced =
        place.is_none() && !edit.text.is_empty() && !edit.text.ends_with(char::is_whitespace);
    let (anchor, focus) = (edit.anchor, edit.focus);
    edit.set_selection(from, to);
    if spaced {
        edit.insert(&format!(" {spoken}"));
    } else {
        edit.insert(spoken);
    }
    // A caret after the dictated words stays after them; one before them stays put.
    let grown = edit.text.len();
    let tail = end - to;
    let moved = |at: usize| if at >= to { at + grown - end } else { at.min(from) };
    edit.set_selection(moved(anchor), moved(focus));
    if place.is_none() {
        edit.focused = true;
    }
    (grown.saturating_sub(tail + spoken.len()), tail)
}

/// The most models one message can be sent to at once.
const MAX_COMPARE_MODELS: usize = 4;

fn attachment_limit(mime_type: &str) -> u64 {
    if is_supported_image_mime(mime_type) {
        MAX_IMAGE_ATTACHMENT_BYTES
    } else {
        MAX_FILE_ATTACHMENT_BYTES
    }
}

fn over_limit_message(name: &str, limit: u64) -> String {
    format!("`{name}` exceeds the {} limit.", crate::protocol::format_byte_size(limit))
}

impl AppState {
    pub fn toggle_speech_dictation(&mut self) {
        self.toggle_speech_dictation_for(None);
    }

    pub fn toggle_master_speech_dictation(&mut self) {
        self.toggle_speech_dictation_for(Some(SpeechDestination::MasterComposer));
    }

    pub fn toggle_master_new_work_speech_dictation(&mut self) {
        self.toggle_speech_dictation_for(Some(SpeechDestination::MasterNewWork));
    }

    pub fn toggle_pr_composer_speech_dictation(&mut self) {
        self.toggle_speech_dictation_for(Some(SpeechDestination::PrComposer));
    }

    fn toggle_speech_dictation_for(&mut self, forced: Option<SpeechDestination>) {
        if self.speech_listening {
            let switching_target = forced.is_some_and(|want| {
                self.dictation.as_ref().is_none_or(|s| s.destination != want)
            });
            // The last words still arrive, so the thread keeps the dictation until they do.
            self.speech.stop();
            self.speech_listening = false;
            self.speech_level = 0.0;
            if !switching_target {
                return;
            }
            self.end_dictation();
        }
        if !self.speech.is_available() {
            self.set_error_banner("Speech recognition is not available on this Mac.");
            return;
        }
        match self.speech.start(self.persisted.dictation_on_device_only) {
            Ok(id) => self.begin_dictation_for(id, forced),
            Err(err) => self.set_error_banner(err),
        }
    }

    #[cfg(test)]
    pub(super) fn begin_dictation(&mut self, id: u64) {
        self.begin_dictation_for(id, None);
    }

    pub(super) fn begin_dictation_for(&mut self, id: u64, forced: Option<SpeechDestination>) {
        self.speech_partial.clear();
        self.speech_settled_words = 0;
        self.speech_listening = true;
        self.speech_level = 0.0;
        let destination = forced.unwrap_or_else(|| {
            if self.citation_editor.is_some() {
                SpeechDestination::CitationEditor
            } else if self.is_master_new_work_active()
                && (self.master_feed.new_work.input.focused
                    || self.is_master_new_work_popup_visible())
            {
                SpeechDestination::MasterNewWork
            } else if self.is_master_surface_visible() && self.master.input.focused {
                SpeechDestination::MasterComposer
            } else if self.is_active_pr_on_screen()
                && (self
                    .active_pr_view
                    .as_ref()
                    .is_some_and(|v| v.message_input.focused)
                    || !self.is_chat_composer_on_screen())
            {
                SpeechDestination::PrComposer
            } else {
                SpeechDestination::MainComposer
            }
        });
        if destination == SpeechDestination::MasterComposer {
            self.master.input.focused = true;
        } else if destination == SpeechDestination::MasterNewWork {
            self.master_feed.new_work.input.focused = true;
        } else if destination == SpeechDestination::PrComposer
            && let Some(view) = self.active_pr_view.as_mut()
        {
            view.message_input.focused = true;
        }
        self.dictation = Some(DictationSession {
            id,
            thread: self.selected_thread.clone(),
            destination,
        });
    }

    pub fn dictating_citation(&self) -> bool {
        self.dictation.as_ref().is_some_and(|s| s.destination == SpeechDestination::CitationEditor)
    }

    pub fn dictating_master(&self) -> bool {
        self.dictation.as_ref().is_some_and(|s| s.destination == SpeechDestination::MasterComposer)
    }

    pub fn dictating_master_new_work(&self) -> bool {
        self.dictation
            .as_ref()
            .is_some_and(|s| s.destination == SpeechDestination::MasterNewWork)
    }

    pub fn dictating_pr(&self) -> bool {
        self.dictation
            .as_ref()
            .is_some_and(|s| s.destination == SpeechDestination::PrComposer)
    }

    /// Sending, saving or abandoning the destination invalidates even a pending final result.
    pub fn stop_dictation(&mut self) {
        if self.dictation.is_some() {
            self.speech.stop();
            self.end_dictation();
        }
    }

    fn end_dictation(&mut self) {
        self.speech_listening = false;
        self.speech_level = 0.0;
        self.speech_partial.clear();
        self.speech_settled_words = 0;
        self.dictation = None;
    }

    /// Writes what was heard so far. Each transcript repeats the ones before it, so it replaces the
    /// words written last and leaves the rest of the message alone. Words the user has changed
    /// since are theirs: only what was said after them is added.
    pub(super) fn apply_speech_transcript(&mut self, transcript: &str) {
        let Some(session) = &self.dictation else { return };
        let destination = session.destination;
        if !matches!(
            destination,
            SpeechDestination::MasterComposer
                | SpeechDestination::MasterNewWork
                | SpeechDestination::PrComposer
        ) && session.thread != self.selected_thread
        {
            return;
        }
        let written = std::mem::take(&mut self.speech_partial);
        // An edit before the dictated words keeps their distance to the end, one after them keeps
        // their start.
        let text = match destination {
            SpeechDestination::CitationEditor => {
                if self.citation_editor.is_none() {
                    return;
                }
                &self.citation_comment_input.text
            }
            SpeechDestination::MasterComposer => &self.master.input.text,
            SpeechDestination::MasterNewWork => &self.master_feed.new_work.input.text,
            SpeechDestination::PrComposer => {
                let Some(view) = self.active_pr_view.as_ref() else {
                    return;
                };
                &view.message_input.text
            }
            SpeechDestination::MainComposer => &self.composer.text,
        };
        let (start, tail) = self.speech_written_at;
        let place = [Some(start), text.len().checked_sub(tail + written.len())]
            .into_iter()
            .flatten()
            .map(|at| (at, at + written.len()))
            .find(|&(from, to)| !written.is_empty() && text.get(from..to) == Some(&written));
        if place.is_none() {
            self.speech_settled_words += written.split_whitespace().count();
        }
        let spoken: Vec<&str> =
            transcript.split_whitespace().skip(self.speech_settled_words).collect();
        let spoken = spoken.join(" ");
        if spoken.is_empty() && place.is_none() {
            return;
        }
        let edit = match destination {
            SpeechDestination::CitationEditor => &mut self.citation_comment_input,
            SpeechDestination::MasterComposer => &mut self.master.input,
            SpeechDestination::MasterNewWork => &mut self.master_feed.new_work.input,
            SpeechDestination::PrComposer => {
                let Some(view) = self.active_pr_view.as_mut() else {
                    return;
                };
                &mut view.message_input
            }
            SpeechDestination::MainComposer => &mut self.composer,
        };
        self.speech_written_at = write_speech_into_edit(edit, place, &spoken);
        self.speech_partial = spoken;
    }

    pub fn poll_speech(&mut self) -> bool {
        let events = self.speech.drain();
        if events.is_empty() {
            return false;
        }
        for (id, ev) in events {
            if self.dictation.as_ref().is_none_or(|session| session.id != id) {
                continue;
            }
            match ev {
                crate::speech::SpeechEvent::Started => {}
                crate::speech::SpeechEvent::Error(err) => {
                    if self.speech_listening {
                        self.set_error_banner(err);
                    }
                    self.end_dictation();
                }
                crate::speech::SpeechEvent::Partial(text) => {
                    self.apply_speech_transcript(&text);
                }
                crate::speech::SpeechEvent::Final(text) => {
                    self.apply_speech_transcript(&text);
                    self.end_dictation();
                }
                crate::speech::SpeechEvent::Level(lvl) => {
                    self.speech_level = lvl;
                }
                crate::speech::SpeechEvent::Stopped => self.end_dictation(),
            }
        }
        true
    }

    pub fn open_image_annotation(&mut self, local_id: &str) -> bool {
        let Some(att) = self
            .composer_attachments
            .iter()
            .chain(self.master.attachments.iter())
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .find(|a| a.local_id == local_id && a.is_image()
                && a.status != ComposerAttachmentStatus::Uploading)
        else {
            return false;
        };
        let Some(raw) = att.raw_bytes.as_deref() else {
            self.set_error_banner("Original PNG bytes unavailable for annotation.");
            return false;
        };
        let preview = self.image_cache.load_scaled(raw.to_vec(), 960.0, 2.0);
        match crate::ui::annotate::ImageAnnotationSession::from_png_bytes(
            att.local_id.clone(),
            att.name.clone(),
            raw,
            preview,
        ) {
            Ok(session) => {
                self.annotating_image = Some(session);
                true
            }
            Err(err) => {
                self.set_error_banner(err);
                false
            }
        }
    }

    pub fn cancel_image_annotation(&mut self) {
        self.annotating_image = None;
    }

    pub fn cache_attachment_raw_bytes(
        &mut self,
        cache_key: String,
        bytes: impl Into<Arc<[u8]>>,
    ) {
        const MAX_RAW_ENTRIES: usize = 32;
        const MAX_RAW_BYTES: usize = 48 * 1024 * 1024;

        let bytes: Arc<[u8]> = bytes.into();
        if bytes.is_empty() {
            return;
        }
        self.attachment_raw_order.retain(|k| k != &cache_key);
        self.attachment_raw_order.push_back(cache_key.clone());
        self.attachment_raw_bytes.insert(cache_key, bytes);

        loop {
            let unique_bytes: usize = {
                let mut seen_ptrs = HashSet::new();
                self.attachment_raw_bytes
                    .values()
                    .filter(|arc| seen_ptrs.insert(Arc::as_ptr(arc) as *const () as usize))
                    .map(|arc| arc.len())
                    .sum()
            };
            if self.attachment_raw_bytes.len() <= MAX_RAW_ENTRIES
                && (unique_bytes <= MAX_RAW_BYTES || self.attachment_raw_bytes.len() <= 1)
            {
                break;
            }
            let Some(evict) = self.attachment_raw_order.pop_front() else {
                break;
            };
            self.attachment_raw_bytes.remove(&evict);
        }
    }

    pub fn cache_attachment_preview(&mut self, cache_key: String, image: Image) {
        const MAX_ATTACHMENT_PREVIEWS: usize = 96;

        self.attachment_preview_order.retain(|k| k != &cache_key);
        self.attachment_preview_order.push_back(cache_key.clone());
        self.attachment_previews.insert(cache_key.clone(), image);
        if self.attachment_previews.len() <= MAX_ATTACHMENT_PREVIEWS {
            return;
        }

        let mut pinned: HashSet<String> = HashSet::new();
        pinned.insert(cache_key);
        if let Some(key) = self.selected_file_image_key.as_ref() {
            pinned.insert(key.clone());
        }
        if let Some(lb) = self.image_lightbox.as_ref() {
            pinned.insert(lb.cache_key.clone());
        }
        for att in self
            .composer_attachments
            .iter()
            .chain(self.master.attachments.iter())
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .chain(self.cached_pr_views.values().flat_map(|v| &v.message_attachments))
            .chain(self.composer_aside.iter().flat_map(|c| &c.attachments))
            .chain(self.composer_drafts.values().flat_map(|c| &c.attachments))
            .chain(self.returned_messages.values().flat_map(|c| &c.attachments))
            .chain(self.composer_stashes.iter().flat_map(|s| &s.content.attachments))
        {
            pinned.insert(att.local_id.clone());
            if let ComposerAttachmentStatus::Ready(id) = &att.status {
                pinned.insert(id.clone());
            }
        }
        let mut active_tids: Vec<String> = Vec::new();
        if let Some(tid) = self.selected_thread.as_ref() {
            active_tids.push(tid.clone());
        }
        active_tids.extend(self.popout_threads.keys().cloned());
        if let Some(rp_tid) = self.active_right_panel_thread_id() {
            active_tids.push(rp_tid.to_owned());
        }
        for tid in &active_tids {
            if let Some(items) = self.timelines.get(tid) {
                for item in items {
                    match item {
                        TimelineItem::UserMessage { attachments, .. } => {
                            for att in attachments {
                                if !att.id.is_empty() {
                                    pinned.insert(att.id.clone());
                                }
                            }
                        }
                        TimelineItem::ToolCall {
                            viewed_image_path: Some(path),
                            ..
                        } => {
                            pinned.insert(Self::media_preview_key(tid, path));
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut idx = 0;
        while self.attachment_previews.len() > MAX_ATTACHMENT_PREVIEWS
            && idx < self.attachment_preview_order.len()
        {
            if pinned.contains(&self.attachment_preview_order[idx]) {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.attachment_preview_order.remove(idx) {
                self.attachment_previews.remove(&evict);
                self.requested_asset_previews.remove(&evict);
                if self.attachment_raw_bytes.remove(&evict).is_some() {
                    self.attachment_raw_order.retain(|k| k != &evict);
                }
            }
        }
    }

    pub(super) fn evict_attachment_cache_key(&mut self, key: &str) {
        self.attachment_previews.remove(key);
        self.attachment_preview_order.retain(|k| k != key);
        self.attachment_raw_bytes.remove(key);
        self.attachment_raw_order.retain(|k| k != key);
        self.requested_asset_previews.remove(key);
    }

    pub fn active_thread_lightbox_images(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let active_tid = self.selected_thread.as_deref().unwrap_or("");
        for item in self.active_timeline() {
            match item {
                TimelineItem::UserMessage { attachments, .. } => {
                    for att in attachments {
                        if att.is_image()
                            && !att.id.is_empty()
                            && self.attachment_previews.contains_key(&att.id)
                            && seen.insert(att.id.clone())
                        {
                            let title = if att.name.trim().is_empty() {
                                "Image".to_owned()
                            } else {
                                att.name.clone()
                            };
                            out.push((att.id.clone(), title));
                        }
                    }
                }
                TimelineItem::ToolCall {
                    viewed_image_path: Some(path),
                    ..
                } if !active_tid.is_empty() => {
                    let key = Self::media_preview_key(active_tid, path);
                    if self.attachment_previews.contains_key(&key) && seen.insert(key.clone()) {
                        let name = std::path::Path::new(path)
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(path.as_str())
                            .to_owned();
                        out.push((key, name));
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn open_image_lightbox(&mut self, cache_key: &str, title: &str) -> bool {
        let attachment = self
            .composer_attachments
            .iter()
            .chain(self.master.attachments.iter())
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .find(|a| {
                a.local_id == cache_key
                    || matches!(&a.status, ComposerAttachmentStatus::Ready(id) if id == cache_key)
            });
        let hi_res = self
            .attachment_raw_bytes
            .get(cache_key)
            .or_else(|| attachment.and_then(|a| a.raw_bytes.as_ref()))
            .map(|raw| self.image_cache.load_scaled(Arc::clone(raw), 1600.0, 2.0));
        let image = hi_res
            .or_else(|| self.attachment_previews.get(cache_key).cloned())
            .or_else(|| attachment.and_then(|a| a.preview.clone()));
        let Some(image) = image else {
            return false;
        };
        self.clear_active_tooltip();
        self.image_lightbox = Some(ImageLightboxState {
            cache_key: cache_key.to_owned(),
            title: if title.trim().is_empty() {
                "Image".to_owned()
            } else {
                title.to_owned()
            },
            image,
            zoom: 1.0,
            pan: [0.0; 2],
        });
        true
    }

    pub fn close_image_lightbox(&mut self) {
        self.image_lightbox = None;
    }

    pub fn step_image_lightbox(&mut self, delta: isize) -> bool {
        let Some(cur_key) = self.image_lightbox.as_ref().map(|lb| lb.cache_key.clone()) else {
            return false;
        };
        let list = self.active_thread_lightbox_images();
        if list.len() < 2 {
            return false;
        }
        let Some(pos) = list.iter().position(|(k, _)| k == &cur_key) else {
            return false;
        };
        let next = (pos as isize + delta).rem_euclid(list.len() as isize) as usize;
        let (next_key, next_title) = list[next].clone();
        self.open_image_lightbox(&next_key, &next_title)
    }

    pub fn adjust_image_lightbox_zoom(&mut self, delta: f32) {
        if let Some(lb) = self.image_lightbox.as_mut() {
            lb.zoom = (lb.zoom + delta).clamp(0.5, 3.0);
            if lb.zoom <= 1.0 {
                lb.pan = [0.0; 2];
            }
        }
    }

    pub fn reset_image_lightbox_zoom(&mut self) {
        if let Some(lb) = self.image_lightbox.as_mut() {
            lb.zoom = 1.0;
            lb.pan = [0.0; 2];
        }
    }

    /// Copies the image identified by `cache_key` to the OS clipboard as a PNG, preferring
    /// full-resolution lossless PNG bytes when cached and falling back to off-thread encoding
    /// of the best already-decoded `rune::Image`.
    pub fn copy_image_to_clipboard(&mut self, cache_key: &str, tx: &mut Tx) -> bool {
        let attachment = self.composer_attachments.iter().find(|a| {
            a.local_id == cache_key
                || matches!(&a.status, ComposerAttachmentStatus::Ready(id) if id == cache_key)
        });
        let raw = self
            .attachment_raw_bytes
            .get(cache_key)
            .or_else(|| attachment.and_then(|a| a.raw_bytes.as_ref()))
            .cloned();
        if let Some(raw_bytes) = raw
            && let Some(clip_img) = ClipboardImage::from_png(raw_bytes)
        {
            tx.copy_rich_then(
                ClipboardContent::new("").with_image(clip_img),
                |s: &mut AppState, res, _| match res {
                    Ok(()) => s.set_notice_banner("Copied image"),
                    Err(CopyError::Superseded) => {}
                    Err(err) => {
                        s.set_error_banner(format!("Could not copy image: {err}"));
                    }
                },
            );
            return true;
        }

        let decoded = self
            .image_lightbox
            .as_ref()
            .filter(|lb| lb.cache_key == cache_key)
            .map(|lb| lb.image.clone())
            .or_else(|| self.attachment_previews.get(cache_key).cloned())
            .or_else(|| attachment.and_then(|a| a.preview.clone()));
        let Some(image) = decoded else {
            return false;
        };
        tx.copy_image_then(&image, |s: &mut AppState, res, _| match res {
            Ok(()) => s.set_notice_banner("Copied image"),
            Err(CopyImageError::Superseded) => {}
            Err(err) => s.set_error_banner(format!("Could not copy image: {err}")),
        });
        true
    }

    pub fn save_image_annotation(&mut self) -> bool {
        let Some(sess) = self.annotating_image.as_ref() else {
            return false;
        };
        let baked: Arc<[u8]> = match sess.bake_png() {
            Ok(bytes) => Arc::from(bytes),
            Err(err) => {
                self.set_error_banner(err);
                return false;
            }
        };
        let old_local_id = sess.local_id.clone();
        let owner_env = self.master_feed.attachment_envs.get(&old_local_id).cloned();
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        let remote_target = owner_env.as_deref().filter(|env| *env != focused_env).map(str::to_owned);
        let Some((att_name, old_server_id)) = self
            .composer_attachments
            .iter()
            .chain(self.master.attachments.iter())
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .find(|a| a.local_id == old_local_id)
            .map(|att| {
                let old_server_id = match &att.status {
                    ComposerAttachmentStatus::Ready(id) => Some(id.clone()),
                    _ => None,
                };
                (att.name.clone(), old_server_id)
            })
        else {
            self.set_error_banner("The original attachment is no longer in the composer.");
            return false;
        };
        // local_id is the upload correlation token echoed by the worker. Rotate it for
        // each replacement so a delayed completion cannot update this image or its cache.
        let local_id = format!("annotated-{}", Uuid::new_v4());
        let (connected, socket_live) = if let Some(ref rem) = remote_target {
            let live = self.can_operate_in_env(rem) && self.bridge_for_env(rem).is_some();
            (live, live)
        } else {
            let conn = self.connection.is_live() && self.bridge.is_some();
            (conn, conn && !self.connection.is_offline_or_reconnecting())
        };
        if socket_live {
            let upload = ClientCommand::UploadAttachment {
                local_id: local_id.clone(),
                kind: "image".to_owned(),
                name: att_name,
                mime_type: "image/png".to_owned(),
                bytes: Arc::clone(&baked),
            };
            if let Some(ref rem) = remote_target {
                if !self.send_to_env(rem, upload) {
                    self.set_error_banner("Could not upload the annotation. Reconnect and try again.");
                    return false;
                }
                if let Some(old_server_id) = old_server_id.as_ref() {
                    let _ = self.send_to_env(
                        rem,
                        ClientCommand::DeletePendingAttachment(old_server_id.clone()),
                    );
                }
            } else if let Some(bridge) = self.bridge.as_ref() {
                if !bridge.try_send(upload) {
                    self.set_error_banner("Could not upload the annotation. Reconnect and try again.");
                    return false;
                }
                if let Some(old_server_id) = old_server_id.as_ref() {
                    bridge.send(ClientCommand::DeletePendingAttachment(old_server_id.clone()));
                }
            }
        }
        let preview = self.image_cache.load_scaled(Arc::clone(&baked), 96.0, 2.0);
        self.annotating_image = None;
        if let Some(env) = owner_env {
            self.master_feed.attachment_envs.remove(&old_local_id);
            self.master_feed.attachment_envs.insert(local_id.clone(), env);
        }
        if let Some(att) = self
            .composer_attachments
            .iter_mut()
            .chain(self.master.attachments.iter_mut())
            .chain(self.master_feed.new_work.attachments.iter_mut())
            .chain(self.active_pr_view.iter_mut().flat_map(|v| &mut v.message_attachments))
            .find(|a| a.local_id == old_local_id)
        {
            att.local_id = local_id.clone();
            att.size_bytes = baked.len() as u64;
            att.mime_type = "image/png".to_owned();
            att.preview = Some(preview.clone());
            att.raw_bytes = Some(Arc::clone(&baked));
            att.status = if socket_live {
                ComposerAttachmentStatus::Uploading
            } else if connected {
                ComposerAttachmentStatus::Waiting
            } else {
                ComposerAttachmentStatus::Ready(local_id.clone())
            };
        }
        self.evict_attachment_cache_key(&old_local_id);
        self.hide_attachment_tooltips(&old_local_id);
        if let Some(old_server_id) = old_server_id.as_deref() {
            self.evict_attachment_cache_key(old_server_id);
        }
        self.cache_attachment_preview(local_id.clone(), preview);
        self.keep_attached_file(&local_id, Arc::clone(&baked));
        self.cache_attachment_raw_bytes(local_id, baked);
        if !connected {
            self.set_notice_banner("Saved annotated screenshot");
        }
        true
    }

    pub fn toggle_fanout_model(&mut self, selection: ModelSelection) {
        if let Some(pos) = self.composer_fanout_models.iter().position(|m| {
            m.provider_label() == selection.provider_label() && m.model == selection.model
        }) {
            self.composer_fanout_models.remove(pos);
        } else {
            // Seed with the currently active thread's model if this is the first comparison model.
            if self.composer_fanout_models.is_empty()
                && let Some(cur) = self.active_thread().map(|t| t.model_selection.clone())
                && !cur.model.is_empty()
                && (cur.provider_label() != selection.provider_label()
                    || cur.model != selection.model)
            {
                self.composer_fanout_models.push(*cur);
            }
            if self.composer_fanout_models.len() < MAX_COMPARE_MODELS {
                self.composer_fanout_models.push(selection);
            }
        }
    }

    /// Whether Compare has room for one more model.
    pub fn can_compare_more_models(&self) -> bool {
        self.composer_fanout_models.len() < MAX_COMPARE_MODELS
    }

    pub fn remove_fanout_model(&mut self, provider: &str, model: &str) {
        self.composer_fanout_models
            .retain(|m| !(m.provider_label() == provider && m.model == model));
    }

    pub fn clear_fanout_models(&mut self) {
        self.composer_fanout_models.clear();
    }

    pub fn child_subagent_threads(&self, parent_thread_id: &str) -> Vec<&ThreadShell> {
        let mut out: Vec<&ThreadShell> = self
            .threads
            .iter()
            .filter(|t| {
                t.id != parent_thread_id
                    && t.is_subagent()
                    && !t.is_archived()
                    && t.lineage.as_ref().is_some_and(|l| {
                        l.parent_thread_id.as_deref() == Some(parent_thread_id)
                            || l.root_thread_id.as_deref() == Some(parent_thread_id)
                    })
            })
            .collect();
        out.sort_by(|a, b| {
            b.pending_runtime_request
                .is_some()
                .cmp(&a.pending_runtime_request.is_some())
                .then_with(|| b.is_busy().cmp(&a.is_busy()))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        out
    }

    pub fn active_child_thread_approvals(
        &self,
    ) -> Vec<(&ThreadShell, &crate::protocol::PendingRuntimeRequestSummary)> {
        let Some(tid) = self.selected_thread.as_deref() else {
            return Vec::new();
        };
        self.child_subagent_threads(tid)
            .into_iter()
            .filter_map(|t| t.pending_runtime_request.as_deref().map(|req| (t, req)))
            .collect()
    }

    /// Fans out one prompt across 2..=4 selected models in isolated worktree threads sharing a
    /// single `ThreadGroup`, selecting the first model's thread and running the rest in background.
    pub(super) fn submit_multi_model_fanout(
        &mut self,
        prompt: String,
        models: Vec<ModelSelection>,
        attachments: Vec<ChatAttachmentSummary>,
    ) -> bool {
        let project = self
            .active_thread()
            .and_then(|t| self.project_for(&t.project_id).cloned())
            .or_else(|| self.draft_project(None).cloned());
        let Some(project) = project else {
            return false;
        };
        let env = self.environment.environment_id.clone();
        self.remember_last_project(&env, &project.id);
        let runtime_mode = self
            .active_thread()
            .map(|t| t.runtime_mode.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "full-access".to_owned());
        let group_name = derive_title_seed(&prompt, &attachments, 56)
            .unwrap_or_else(|| "Model comparison".to_owned());
        let group = crate::protocol::ThreadGroup {
            id: format!("grp-{}", Uuid::new_v4()),
            name: group_name,
        };
        let raw_fanout_prompt = prompt.clone();
        let (prompt, sent) = self.message_for_agents(prompt);
        let title_seed = derive_title_seed(&prompt, &attachments, 60)
            .unwrap_or_else(|| "New thread".to_owned());
        let context_threads = std::mem::take(&mut self.composer_context_threads);
        self.clear_sent_composer();
        self.model_picker_open = false;
        let total = models.len();
        let mut first_id: Option<String> = None;
        for (idx, ms) in models.into_iter().enumerate() {
            let id = self.new_local_thread_id();
            self.record_prompt_history_for_thread(&id, &raw_fanout_prompt);
            let msg_id = Uuid::new_v4().to_string();
            let worktree_base_ref = Some(self.resolve_worktree_base_ref(&project.id, None, None));
            if idx == 0 {
                first_id = Some(id.clone());
            }
            self.spawn_optimistic_thread(super::threads::OptimisticThreadSpec {
                id,
                project_id: project.id.clone(),
                title: title_seed.clone(),
                generate_title: true,
                model_selection: ms,
                runtime_mode: runtime_mode.clone(),
                interaction_mode: "default".to_owned(),
                use_worktree: true,
                worktree_base_ref,
                branch: None,
                worktree_path: None,
                group: Some(group.clone()),
                lineage: None,
                link_pr: None,
                msg_id,
                shown_prompt: prompt.clone(),
                draft: MessageDraft {
                    composer: ComposerKind::Main,
                    text: sent.clone(),
                    attachments: attachments.clone(),
                    context_threads: context_threads.clone(),
                    fresh_context: false,
                },
                background: idx != 0,
            });
        }
        if let Some(fid) = first_id {
            self.select_launching_thread(&fid);
        }
        self.set_notice_banner(format!("Launched {total} parallel model threads in group"));
        true
    }

    /// Empties the message box once its message is on its way. Files still uploading stay.
    fn clear_sent_composer(&mut self) {
        self.stop_dictation();
        self.prompt_history_cursor = None;
        self.prompt_history_saved_draft.clear();
        self.composer_picked_command = None;
        self.composer = crate::composer_md::new_edit("");
        self.composer.focused = true;
        self.composer_attachments
            .retain(|a| !matches!(a.status, ComposerAttachmentStatus::Ready(_)));
    }

    pub fn active_queued_runs(&self) -> &[crate::protocol::QueuedRunItem] {
        self.selected_thread
            .as_deref()
            .and_then(|tid| self.queued_runs.get(tid))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn active_run_id(&self) -> Option<&str> {
        self.selected_thread
            .as_deref()
            .and_then(|tid| self.active_run_ids.get(tid))
            .map(String::as_str)
    }

    pub fn active_worktree_setup(&self) -> Option<&crate::protocol::WorktreeSetupSnapshot> {
        let tid = self.selected_thread.as_deref()?;
        self.worktree_setups
            .get(tid)
            .filter(|snap| matches!(snap.phase.as_str(), "running" | "failed"))
    }

    pub fn sync_worktree_setup_subscription(&mut self, thread_id: &str) {
        if !self.connection.is_live() {
            return;
        }
        let launching_worktree = self
            .in_flight_launches
            .get(thread_id)
            .is_some_and(|launch| launch.use_worktree)
            || self.pending_worktree_base.contains_key(thread_id);
        let setup_active = self
            .worktree_setups
            .get(thread_id)
            .is_some_and(|snap| matches!(snap.phase.as_str(), "running" | "failed"));
        let is_draft = self.draft_threads.contains(thread_id);
        let needs_setup = launching_worktree
            || setup_active
            || (!is_draft
                && self.thread_by_id(thread_id).is_some_and(|t| {
                    t.worktree_path.is_none()
                        && matches!(
                            t.effective_runtime_status(),
                            "preparing" | "starting" | "queued"
                        )
                }));
        self.send_live(if needs_setup {
            ClientCommand::SubscribeWorktreeSetup {
                thread_id: thread_id.to_owned(),
            }
        } else {
            ClientCommand::UnsubscribeWorktreeSetup
        });
    }

    pub fn cancel_active_worktree_setup(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        if let Some(snap) = self.worktree_setups.get_mut(&tid) {
            snap.phase = "cancelled".to_owned();
        }
        self.send_live(ClientCommand::CancelWorktreeSetup { thread_id: tid });
    }

    /// Returns the live predicted next prompt for the active thread when the composer is empty
    /// and the thread finished cleanly on the matching run.
    pub fn active_prompt_suggestion(&self) -> Option<&crate::protocol::PromptSuggestion> {
        if !self.server_settings.prompt_suggestions_enabled
            || !self.composer.text.trim().is_empty()
            || !self.can("orchestration:operate")
        {
            return None;
        }
        let tid = self.selected_thread.as_deref()?;
        if self.draft_threads.contains(tid) {
            return None;
        }
        let thread = self.thread_by_id(tid)?;
        if thread.is_working_or_waiting()
            || matches!(thread.status.as_str(), "failed" | "error")
            || thread.last_error.is_some()
            || thread.latest_run_stop_requested == Some(true)
        {
            return None;
        }
        let sug = self
            .prompt_suggestions
            .get(tid)
            .filter(|s| !s.text.trim().is_empty())?;
        if !sug.run_id.is_empty() {
            if thread
                .latest_run_id
                .as_deref()
                .is_some_and(|rid| rid != sug.run_id)
            {
                return None;
            }
            if self
                .dismissed_prompt_suggestions
                .get(tid)
                .is_some_and(|dismissed| dismissed == &sug.run_id)
            {
                return None;
            }
        }
        Some(sug)
    }

    /// Inserts the active prompt suggestion into the composer and focuses it.
    pub fn accept_prompt_suggestion(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(tid) = self.selected_thread.clone() else {
            return false;
        };
        let Some(sug) = self.active_prompt_suggestion().cloned() else {
            return false;
        };
        if !sug.run_id.is_empty() {
            self.dismissed_prompt_suggestions
                .insert(tid.clone(), sug.run_id.clone());
        }
        self.prompt_suggestions.remove(&tid);
        self.composer = crate::composer_md::new_edit(&sug.text);
        let end = self.composer.text.len();
        self.composer.anchor = end;
        self.composer.focus = end;
        self.composer.focused = true;
        self.composer_menu_dismissed_text = None;
        tx.focus("composer-input", false);
        true
    }

    /// Hides the current prompt suggestion for the active thread until a newer run produces one.
    pub fn dismiss_prompt_suggestion(&mut self) {
        if let Some(tid) = self.selected_thread.clone()
            && let Some(sug) = self.prompt_suggestions.remove(&tid)
            && !sug.run_id.is_empty()
        {
            self.dismissed_prompt_suggestions.insert(tid, sug.run_id);
        }
    }

    /// Keeps `orchestration.subscribePromptSuggestion` synced to the selected non-draft thread.
    pub fn sync_prompt_suggestion_subscription(&mut self) {
        if !self.connection.is_live() {
            self.prompt_suggestion_subscribed_thread = None;
            return;
        }
        let desired = if self.server_settings.prompt_suggestions_enabled {
            self.selected_thread
                .as_ref()
                .filter(|tid| !self.draft_threads.contains(tid.as_str()))
                .cloned()
        } else {
            None
        };
        if self.prompt_suggestion_subscribed_thread == desired {
            return;
        }
        self.prompt_suggestion_subscribed_thread = desired.clone();
        self.send_live(ClientCommand::SubscribePromptSuggestion { thread_id: desired });
    }

    pub fn start_queued_run(&mut self, run_id: &str) {
        if let Some((tid, run)) = self.take_queued_run(run_id) {
            self.change_queue(tid, QueueChange::Start(run));
        }
    }

    pub fn cancel_queued_run(&mut self, run_id: &str) {
        if let Some((tid, run)) = self.take_queued_run(run_id) {
            self.change_queue(tid, QueueChange::Cancel(run));
        }
    }

    pub fn promote_queued_run_to_steer(&mut self, run_id: &str) {
        let Some((tid, run)) = self.take_queued_run(run_id) else {
            return;
        };
        let change = match self.active_run_id().map(str::to_owned) {
            Some(target_run_id) => QueueChange::Steer { run, target_run_id },
            None => QueueChange::Start(run),
        };
        self.change_queue(tid, change);
    }

    /// Sends or steers the first queued message in the active thread (`⇧⌘↩` / `⌃↩`).
    pub fn steer_first_queued_run(&mut self) -> bool {
        if !self.can("orchestration:operate") {
            return false;
        }
        let Some(run_id) = self.active_queued_runs().first().map(|q| q.run_id.clone()) else {
            return false;
        };
        self.promote_queued_run_to_steer(&run_id);
        true
    }

    /// Opens the last queued message in the composer for editing (`⌥↑` at caret start).
    pub fn edit_last_queued_run(&mut self) -> bool {
        if !self.can("orchestration:operate")
            || self.is_active_thread_draft_hero()
            || self.editing_queued_run.is_some()
        {
            return false;
        }
        let Some(run_id) = self.active_queued_runs().last().map(|q| q.run_id.clone()) else {
            return false;
        };
        self.begin_edit_queued_run(&run_id);
        self.editing_queued_run.is_some()
    }

    pub fn resume_queue(&mut self) {
        if let Some(tid) = self.selected_thread.clone()
            && !self.needs_server_to_send()
        {
            self.change_queue(tid, QueueChange::Resume);
        }
    }

    fn change_queue(&self, thread_id: String, change: QueueChange) {
        self.send_live(ClientCommand::ChangeQueue {
            thread_id,
            change: Box::new(change),
        });
    }

    /// Explicitly queues the current composer draft behind the active run (`queue_after_active`).
    pub fn queue_composer_message(&mut self) -> bool {
        if self.has_blocking_modal() || self.is_connection_offline() {
            return false;
        }
        if self.editing_queued_run.is_some() {
            return self.submit_composer();
        }
        if self.has_uploading_attachments() {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return false;
        }
        if let Some(err) = self.first_failed_attachment_error().map(str::to_owned) {
            self.set_error_banner(format!(
                "Attachment upload failed ({err}). Retry or remove it before sending."
            ));
            return false;
        }
        let raw_text = crate::composer_md::to_markdown(&self.composer).trim().to_owned();
        let ready_attachments: Vec<ChatAttachmentSummary> = self
            .composer_attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        let has_citations = !self.composer_citations.is_empty();
        if raw_text.is_empty()
            && ready_attachments.is_empty()
            && !has_citations
            && self.composer_context_threads.is_empty()
            && self.composer_line_notes.is_empty()
        {
            return false;
        }
        if self.needs_server_to_send() {
            return false;
        }
        if let Some(tid) = self.selected_thread.as_deref() {
            self.prompt_suggestions.remove(tid);
        }
        let Some(tid) = self.selected_thread.clone() else {
            return self.submit_composer();
        };
        if self.draft_threads.contains(&tid) || self.forked_worktree_pending.contains(&tid) {
            return self.submit_composer();
        }
        let text = self.take_message_text(&raw_text);
        let context_threads = std::mem::take(&mut self.composer_context_threads);
        self.record_prompt_history_for_thread(&tid, &text);
        let msg_id = Uuid::new_v4().to_string();
        let (text, sent) = self.message_for_agent(&tid, &msg_id, Words::User(text), false);
        self.composer_drafts.remove(&tid);
        self.composer_citation_drafts.remove(&tid);
        self.clear_sent_composer();
        let model_selection = self.active_thread().map(|t| t.model_selection.clone());
        let title_seed = derive_title_seed(&text, &ready_attachments, 60);
        self.send_live(ClientCommand::SendMessage {
            thread_id: tid.clone(),
            message_id: msg_id.clone(),
            draft: Box::new(MessageDraft {
                composer: ComposerKind::Main,
                text: sent,
                attachments: ready_attachments.clone(),
                context_threads,
                fresh_context: false,
            }),
            model_selection,
            title_seed,
            dispatch_mode: Some("queue".to_owned()),
            target_run_id: None,
        });
        self.queued_runs
            .entry(tid)
            .or_default()
            .push(crate::protocol::QueuedRunItem {
                run_id: format!("pending-{msg_id}"),
                message_id: msg_id,
                text,
                attachments: ready_attachments,
                created_at: now_iso8601_utc(),
            });
        true
    }

    pub(crate) fn compose_message_with_citations(
        body: &str,
        citations: &[crate::protocol::AssistantCitation],
    ) -> String {
        if citations.is_empty() {
            return body.trim().to_owned();
        }
        // A command only counts at the start.
        if let Some(request) = super::customize::request_in(body) {
            return format!("/ui {}", Self::compose_message_with_citations(request, citations));
        }
        let mut parts: Vec<String> = citations
            .iter()
            .map(crate::protocol::serialize_assistant_citation)
            .collect();
        let trimmed = body.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_owned());
        }
        parts.join("\n\n")
    }

    pub fn open_citation_editor_from_selection(
        &mut self,
        anchor_rect: [f32; 4],
        tx: &mut rune::Tx,
    ) -> bool {
        let Some(passage) = self.selected_assistant_quote.take() else {
            return false;
        };
        self.open_citation_editor_for_passage(passage, anchor_rect, tx);
        true
    }

    pub fn open_citation_editor_for_passage(
        &mut self,
        passage: SelectedAssistantPassage,
        anchor_rect: [f32; 4],
        tx: &mut rune::Tx,
    ) {
        let env_id = if self.environment.environment_id.trim().is_empty() {
            "local".to_owned()
        } else {
            self.environment.environment_id.clone()
        };
        let thread_id = if passage.thread_id.is_empty() {
            self.selected_thread.clone().unwrap_or_default()
        } else {
            passage.thread_id
        };
        let target = if !thread_id.is_empty()
            && self.selected_thread.as_deref() != Some(thread_id.as_str())
            && self.is_editable_side_chat_thread(&thread_id)
        {
            CitationTarget::SideChat(thread_id.clone())
        } else {
            CitationTarget::MainComposer
        };
        let citation = crate::protocol::AssistantCitation {
            environment_id: env_id,
            thread_id,
            message_id: passage.message_id,
            text: passage.text,
            start: passage.start,
            end: passage.end,
            prefix: passage.prefix,
            suffix: passage.suffix,
            comment: None,
        };
        self.open_citation_editor_with(
            "",
            CitationCommentEditorState {
                target,
                citation,
                edit_index: None,
                anchor_rect,
                marks: passage.marks,
            },
            true,
            tx,
        );
    }

    fn open_citation_editor_with(
        &mut self,
        initial_comment: &str,
        editor: CitationCommentEditorState,
        clear_selection: bool,
        tx: &mut rune::Tx,
    ) {
        let mut input = TextEdit::new(initial_comment);
        place_caret_at_end(&mut input);
        self.composer.focused = false;
        for ed in self.side_chat_composers.values_mut() {
            ed.focused = false;
        }
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.selected_assistant_quote = None;
        self.stop_citation_speech_if_active();
        self.citation_comment_input = input;
        self.citation_editor = Some(editor);
        if clear_selection {
            tx.clear_text_selection();
        }
        tx.focus("citation-comment-input", false);
    }

    pub fn open_citation_editor_for_chip(
        &mut self,
        idx: usize,
        anchor_rect: [f32; 4],
        tx: &mut rune::Tx,
    ) -> bool {
        let Some(cit) = self.composer_citations.get(idx).cloned() else {
            return false;
        };
        self.open_citation_editor_for_target_chip(
            CitationTarget::MainComposer,
            cit,
            idx,
            anchor_rect,
            tx,
        );
        true
    }

    pub fn open_side_chat_citation_editor_for_chip(
        &mut self,
        thread_id: &str,
        idx: usize,
        anchor_rect: [f32; 4],
        tx: &mut rune::Tx,
    ) -> bool {
        let Some(cit) = self
            .side_chat_citations
            .get(thread_id)
            .and_then(|list| list.get(idx))
            .cloned()
        else {
            return false;
        };
        self.open_citation_editor_for_target_chip(
            CitationTarget::SideChat(thread_id.to_owned()),
            cit,
            idx,
            anchor_rect,
            tx,
        );
        true
    }

    fn open_citation_editor_for_target_chip(
        &mut self,
        target: CitationTarget,
        cit: crate::protocol::AssistantCitation,
        idx: usize,
        anchor_rect: [f32; 4],
        tx: &mut rune::Tx,
    ) {
        let initial = cit.comment.clone().unwrap_or_default();
        self.open_citation_editor_with(
            &initial,
            CitationCommentEditorState {
                target,
                citation: cit,
                edit_index: Some(idx),
                anchor_rect,
                marks: Vec::new(),
            },
            false,
            tx,
        );
    }

    pub(super) fn stop_citation_speech_if_active(&mut self) {
        if self.dictating_citation() {
            self.stop_dictation();
        }
    }

    pub fn save_citation_editor(&mut self, tx: &mut rune::Tx) -> bool {
        self.stop_citation_speech_if_active();
        let Some(ed) = self.citation_editor.take() else {
            return false;
        };
        let updated = ed.citation.with_comment(&self.citation_comment_input.text);
        self.citation_comment_input = TextEdit::new("");
        match ed.target {
            CitationTarget::MainComposer => {
                if let Some(idx) = ed.edit_index
                    && idx < self.composer_citations.len()
                {
                    self.composer_citations[idx] = updated;
                } else {
                    self.composer_citations.push(updated);
                }
                self.composer.focused = true;
                tx.focus("composer-input", false);
            }
            CitationTarget::SideChat(tid) => {
                let list = self.side_chat_citations.entry(tid.clone()).or_default();
                if let Some(idx) = ed.edit_index
                    && idx < list.len()
                {
                    list[idx] = updated;
                } else {
                    list.push(updated);
                }
                self.side_chat_composer_mut(&tid).focused = true;
                tx.focus(format!("side-chat-input/{tid}"), false);
            }
        }
        true
    }

    pub fn save_and_send_citation_editor(&mut self, tx: &mut rune::Tx) -> bool {
        let Some(target) = self.citation_editor.as_ref().map(|ed| ed.target.clone()) else {
            return false;
        };
        if !self.save_citation_editor(tx) {
            return false;
        }
        match target {
            CitationTarget::MainComposer => {
                if self.submit_composer() {
                    self.request_timeline_scroll_to_bottom(tx);
                    return true;
                }
                false
            }
            CitationTarget::SideChat(tid) => {
                self.send_side_chat_message(&tid);
                tx.scroll_to_bottom(format!("side-chat-scroll/{tid}"));
                true
            }
        }
    }

    pub fn cancel_citation_editor(&mut self, tx: &mut rune::Tx) {
        self.stop_citation_speech_if_active();
        let target = self.citation_editor.take().map(|ed| ed.target);
        self.citation_comment_input = TextEdit::new("");
        match target {
            Some(CitationTarget::SideChat(tid))
                if self.is_right_panel_open()
                    && self.active_right_panel_thread_id() == Some(tid.as_str()) =>
            {
                self.side_chat_composer_mut(&tid).focused = true;
                tx.focus(format!("side-chat-input/{tid}"), false);
            }
            _ => {
                if (self.active_tab == WorkspaceTab::Chat
                    || self.is_master_focused_thread_sheet_open())
                    && !self.is_right_panel_maximized()
                {
                    self.composer.focused = true;
                    tx.focus("composer-input", false);
                }
            }
        }
    }

    fn remove_citation_from(&mut self, target: CitationTarget, idx: usize) {
        match &target {
            CitationTarget::MainComposer => {
                if idx >= self.composer_citations.len() {
                    return;
                }
                self.composer_citations.remove(idx);
            }
            CitationTarget::SideChat(tid) => {
                let Some(list) = self.side_chat_citations.get_mut(tid) else {
                    return;
                };
                if idx >= list.len() {
                    return;
                }
                list.remove(idx);
                if list.is_empty() {
                    self.side_chat_citations.remove(tid);
                }
            }
        }
        if let Some(ed) = self.citation_editor.as_mut()
            && ed.target == target
        {
            match ed.edit_index {
                Some(ei) if ei == idx => {
                    self.stop_citation_speech_if_active();
                    self.citation_editor = None;
                    self.citation_comment_input = TextEdit::new("");
                }
                Some(ei) if ei > idx => {
                    ed.edit_index = Some(ei - 1);
                }
                _ => {}
            }
        }
    }

    pub fn remove_composer_citation(&mut self, idx: usize) {
        self.remove_citation_from(CitationTarget::MainComposer, idx);
    }

    pub fn remove_side_chat_citation(&mut self, thread_id: &str, idx: usize) {
        self.remove_citation_from(CitationTarget::SideChat(thread_id.to_owned()), idx);
    }

    pub fn jump_to_citation(&mut self, citation: &crate::protocol::AssistantCitation) {
        if !citation.thread_id.is_empty()
            && self
                .all_threads_iter()
                .find(|t| t.id == citation.thread_id)
                .is_some_and(ThreadShell::is_side_chat)
        {
            if !self.is_right_panel_open()
                || self.active_right_panel_side_chat_id() != Some(citation.thread_id.as_str())
            {
                self.open_side_chat_from_sidebar(&citation.thread_id);
            }
            return;
        }
        if !citation.thread_id.is_empty()
            && self.selected_thread.as_deref() != Some(citation.thread_id.as_str())
            && self.threads.iter().any(|t| t.id == citation.thread_id)
        {
            self.select_thread(citation.thread_id.clone());
        }
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let Some(items) = self.timelines.get(&tid) else {
            return;
        };
        let mut current_turn_id = String::new();
        for item in items {
            if let TimelineItem::UserMessage { id, .. } = item {
                current_turn_id = id.clone();
            }
            let matched = match item {
                TimelineItem::AssistantMessage { id, message_id, .. } => {
                    id == &citation.message_id || message_id == &citation.message_id
                }
                _ => item.id() == citation.message_id,
            };
            if matched {
                let turn_id = if current_turn_id.is_empty() {
                    item.id().to_owned()
                } else {
                    current_turn_id
                };
                self.timeline_away_from_bottom = true;
                self.pending_scroll_to_bottom = false;
                self.pending_scroll_to_bottom_instant = false;
                *self.scroll_restore_guard.borrow_mut() = None;
                *self.scroll_bottom_glide_guard.borrow_mut() = None;
                self.pending_scroll_to_key = Some((format!("turn/{turn_id}"), 48.0));
                self.pending_scroll_to_subkey = Some(format!("item/{}", item.id()));
                return;
            }
        }
    }

    pub fn clear_assistant_quote(&mut self, thread_id: &str) {
        if self
            .selected_assistant_quote
            .as_ref()
            .is_some_and(|quote| quote.thread_id == thread_id)
        {
            self.selected_assistant_quote = None;
        }
    }

    /// Quotes a reply in `thread_id` into the composer that answers it: the window it is popped
    /// out in, the main composer, or its side chat's.
    pub fn quote_text_into_thread(&mut self, thread_id: &str, raw: &str, tx: &mut Tx) {
        let Some(quoted) = quote_block(raw) else {
            return;
        };
        let in_popout = tx
            .window_key()
            .and_then(crate::ui::popout::thread_id_from_window_key)
            == Some(thread_id);
        if in_popout {
            let composer = self.popout_composer_mut(thread_id);
            let existing = crate::composer_md::to_markdown(composer);
            *composer = crate::composer_md::new_edit(&with_quote(&existing, &quoted));
            place_caret_at_end(composer);
            tx.focus(format!("popout-input/{thread_id}"), false);
        } else if self.selected_thread.as_deref() == Some(thread_id) {
            self.quote_text_into_composer(raw);
            self.apply_pending_layout_effects(tx);
            tx.focus("composer-input", false);
        } else {
            let composer = self.side_chat_composer_mut(thread_id);
            let existing = crate::composer_md::to_markdown(composer);
            *composer = crate::composer_md::new_edit(&with_quote(&existing, &quoted));
            place_caret_at_end(composer);
            tx.focus(format!("side-chat-input/{thread_id}"), false);
        }
        self.selected_assistant_quote = None;
    }

    pub fn quote_text_into_composer(&mut self, raw: &str) {
        let Some(quoted) = quote_block(raw) else {
            return;
        };
        let existing = crate::composer_md::to_markdown(&self.composer);
        self.composer = crate::composer_md::new_edit(&with_quote(&existing, &quoted));
        place_caret_at_end(&mut self.composer);
        self.selected_assistant_quote = None;
        self.request_focus_composer();
    }

    pub fn ask_quote_in_side_chat(&mut self, raw: &str) {
        let Some(quoted) = quote_block(raw) else {
            return;
        };
        self.selected_assistant_quote = None;
        self.start_side_chat(Some(format!("Explain or expand on this:\n\n{quoted}")));
    }

    pub fn is_secret_input_focused(&self) -> bool {
        self.secret_inputs.values().any(|e| e.focused)
            || self.secret_field_inputs.values().any(|e| e.focused)
    }

    pub fn is_any_text_input_focused(&self) -> bool {
        let on_chat =
            self.active_tab == WorkspaceTab::Chat || self.is_master_focused_thread_sheet_open();
        let on_prs = self.active_tab == WorkspaceTab::PullRequests;
        (on_chat && self.composer.focused)
            || self.citation_editor.is_some()
            || self.is_secret_input_focused()
            || self.is_page_focused()
            || self.browser.is_typing()
            || (on_chat
                && self
                    .selected_thread
                    .as_deref()
                    .is_some_and(|tid| self.runtime_requests.editing_answer(tid)))
            || self
                .active_right_panel_side_chat_id()
                .is_some_and(|tid| self.runtime_requests.editing_answer(tid))
            || (on_chat && self.search.focused)
            || (on_chat && (self.thread_find_query.focused || self.is_typing_diff_note()))
            || (on_prs
                && (self.pr_search_query.focused
                    || self.pr_reply.focused
                    || self.pr_reviews.is_typing()))
            || self.pr_comment.focused
            || self.active_pr_view.as_ref().is_some_and(|v| v.message_input.focused)
            || self.issue_comment.focused
            || self.workflow_defs.editor.focused
            || self.workflow_defs.new_file_name.focused
            || (self.new_task_form_open
                && (self.new_task.title.focused
                    || self.new_task.prompt.focused
                    || self.new_task.minutes.focused
                    || self.new_task.time.focused
                    || self.new_task.run_at.focused
                    || self.new_task.gate_script.focused))
            || self.workflow_replies.values().any(|r| r.reason.focused)
            || self.settings_search.focused
            || self.custom.is_typing()
            || (on_chat && (self.file_search_query.focused || self.file_editor.focused || self.file_editing))
            || self.is_filtering_branches()
            || self.model_picker_search.focused
            || self.draft_hero_base.search.focused
            || self.rename_input.focused
            || self.rename_group_input.focused
            || self.renaming_group.is_some()
            || self.is_terminal_focused()
            || self.renaming_thread.is_some()
            || self.sidebar_thread_menu.is_some()
            || self.has_blocking_modal()
            || (self.is_master_surface_visible()
                && (self.master.input.focused || self.master_feed.is_sheet_reply_focused()))
            || (self.is_master_new_work_active()
                && (self.master_feed.new_work.input.focused
                    || self.master_feed.new_work.base.search.focused))
            || (on_chat && self.side_chat_composers.values().any(|ed| ed.focused))
    }

    pub fn thread_find_matches(&self) -> Vec<ThreadFindMatch> {
        let query = self.thread_find_query.text.trim();
        if query.is_empty() {
            return Vec::new();
        }
        let needle_lower = query.to_ascii_lowercase();
        let items = self.active_timeline();
        let mut out = Vec::new();
        let mut current_turn_id = String::new();
        for item in items {
            if let TimelineItem::UserMessage { id, .. } = item {
                current_turn_id = id.clone();
            }
            let Some((role, hay)) = self.find_in_item(item, &needle_lower) else {
                continue;
            };
            let snippet: String = hay
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(88)
                .collect();
            // What comes before the first message shares one row.
            let row_key = if current_turn_id.is_empty() {
                "timeline-orphan-lead".to_owned()
            } else {
                format!("turn/{current_turn_id}")
            };
            out.push(ThreadFindMatch {
                row_key,
                item_id: item.id().to_owned(),
                role,
                snippet,
            });
        }
        out
    }

    pub(super) fn reset_thread_find_server_state(&mut self) {
        self.thread_find_server_seq = self.thread_find_server_seq.wrapping_add(1).max(1);
        self.thread_find_server_query.clear();
        self.thread_find_server_total = None;
        self.thread_find_server_active_idx = 0;
        self.thread_find_server_loading = false;
        self.thread_find_pending_entry_id = None;
        self.thread_find_history_hops = 0;
    }

    fn should_use_server_thread_find(&self) -> bool {
        let Some(tid) = self.selected_thread.as_deref() else {
            return false;
        };
        self.connection.is_live()
            && !self.draft_threads.contains(tid)
            && self.active_thread_history().is_some_and(|h| h.has_more)
    }

    fn dispatch_server_thread_find(&mut self, index: Option<usize>, offset: Option<isize>) {
        let query = self.thread_find_query.text.trim().to_owned();
        if query.is_empty() || query.chars().count() > 200 || !self.should_use_server_thread_find() {
            self.reset_thread_find_server_state();
            return;
        }
        let Some(thread_id) = self.selected_thread.clone() else {
            return;
        };
        self.thread_find_server_seq = self.thread_find_server_seq.wrapping_add(1).max(1);
        let request_id = self.thread_find_server_seq;
        self.thread_find_server_query = query.clone();
        self.thread_find_server_loading = true;
        let dark = self.is_dark_theme();
        self.send_live(ClientCommand::SearchThread {
            request_id,
            thread_id,
            query,
            index,
            offset,
            dark,
        });
    }

    pub(super) fn scroll_to_timeline_item_id(&mut self, item_id: &str) -> bool {
        let items = self.active_timeline();
        let mut current_turn_id = String::new();
        let mut found: Option<(String, String)> = None;
        for item in items {
            if let TimelineItem::UserMessage { id, .. } = item {
                current_turn_id = id.clone();
            }
            // Upstream `ThreadFind.ts:153-156` returns `messageId` as `entryId` for user/assistant
            // messages and `item.id` for other turn items; match either and highlight by `item.id()`.
            let matched = match item {
                TimelineItem::UserMessage { id, message_id, .. }
                | TimelineItem::AssistantMessage { id, message_id, .. } => {
                    id == item_id || message_id == item_id
                }
                _ => item.id() == item_id,
            };
            if matched {
                let row_key = if current_turn_id.is_empty() {
                    "timeline-orphan-lead".to_owned()
                } else {
                    format!("turn/{current_turn_id}")
                };
                found = Some((row_key, item.id().to_owned()));
                break;
            }
        }
        let Some((row_key, canonical_item_id)) = found else {
            return false;
        };
        self.thread_find_active_item = Some(canonical_item_id);
        self.minimap_active_turn_id = None;
        self.timeline_away_from_bottom = true;
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_to_bottom_instant = false;
        *self.scroll_restore_guard.borrow_mut() = None;
        *self.scroll_bottom_glide_guard.borrow_mut() = None;
        self.pending_scroll_to_key = Some((row_key, THREAD_FIND_MATCH_TOP));
        self.pending_scroll_to_find_match = true;
        true
    }

    pub(super) fn apply_thread_find_result(
        &mut self,
        request_id: u64,
        thread_id: &str,
        query: &str,
        result: Result<crate::protocol::ThreadSearchInThreadResult, String>,
    ) {
        if !self.thread_find_open
            || request_id != self.thread_find_server_seq
            || self.selected_thread.as_deref() != Some(thread_id)
            || self.thread_find_query.text.trim() != query.trim()
        {
            return;
        }
        self.thread_find_server_loading = false;
        let Ok(res) = result else {
            // Older servers without `orchestration.searchThread` fall back silently to local find.
            self.thread_find_server_total = None;
            self.thread_find_pending_entry_id = None;
            return;
        };
        self.thread_find_server_total = Some(res.total_matches);
        self.thread_find_server_active_idx = res.active_index;
        self.thread_find_history_hops = 0;
        let Some(hit) = res.r#match else {
            self.thread_find_pending_entry_id = None;
            return;
        };
        if self.scroll_to_timeline_item_id(&hit.entry_id) {
            self.thread_find_pending_entry_id = None;
        } else {
            self.thread_find_pending_entry_id = Some(hit.entry_id);
            self.continue_pending_thread_find_history();
        }
    }

    pub(super) fn continue_pending_thread_find_history(&mut self) {
        if !self.thread_find_open {
            self.thread_find_pending_entry_id = None;
            return;
        }
        let Some(target_id) = self.thread_find_pending_entry_id.clone() else {
            return;
        };
        if self.scroll_to_timeline_item_id(&target_id) {
            self.thread_find_pending_entry_id = None;
            self.thread_find_history_hops = 0;
            return;
        }
        const MAX_FIND_HISTORY_HOPS: u8 = 10;
        if self.thread_find_history_hops >= MAX_FIND_HISTORY_HOPS {
            self.thread_find_pending_entry_id = None;
            return;
        }
        if self
            .active_thread_history()
            .is_some_and(|h| h.has_more && !h.loading && h.error.is_none())
        {
            self.thread_find_history_hops += 1;
            self.load_earlier_messages();
        } else if !self.active_thread_history().is_some_and(|h| h.loading) {
            self.thread_find_pending_entry_id = None;
        }
    }

    pub fn open_thread_find(&mut self) {
        self.thread_find_open = true;
        self.thread_find_query.anchor = 0;
        self.thread_find_query.focus = self.thread_find_query.text.len();
        self.thread_find_query.focused = true;
        self.composer.focused = false;
        self.pending_focus_key = Some("thread-find-input".to_owned());
        self.thread_find_scroll_to_active();
        if !self.thread_find_query.text.trim().is_empty() && self.should_use_server_thread_find() {
            self.dispatch_server_thread_find(Some(0), None);
        }
    }

    pub fn close_thread_find(&mut self) {
        self.thread_find_open = false;
        self.thread_find_query.focused = false;
        self.reset_thread_find_server_state();
        self.request_focus_composer();
    }

    pub fn thread_find_on_query_change(&mut self) {
        self.thread_find_active_idx = 0;
        self.reset_thread_find_server_state();
        self.thread_find_scroll_to_active();
        if !self.thread_find_query.text.trim().is_empty() && self.should_use_server_thread_find() {
            self.dispatch_server_thread_find(Some(0), None);
        }
    }

    pub fn thread_find_step(&mut self, delta: isize) {
        let query = self.thread_find_query.text.trim();
        if !query.is_empty()
            && self.should_use_server_thread_find()
            && self.thread_find_server_query == query
            && let Some(total) = self.thread_find_server_total
        {
            if total == 0 {
                return;
            }
            let cur = self.thread_find_server_active_idx.min(total.saturating_sub(1));
            // Upstream `ThreadFind.ts:246-249` ignores `offset` whenever `index` is supplied, so
            // send the wrapped absolute next `index` with `offset: None`.
            let next = (cur as isize + delta).rem_euclid(total as isize) as usize;
            self.dispatch_server_thread_find(Some(next), None);
            return;
        }
        let matches = self.thread_find_matches();
        if matches.is_empty() {
            self.thread_find_active_idx = 0;
            return;
        }
        let len = matches.len() as isize;
        let cur = (self.thread_find_active_idx.min(matches.len() - 1)) as isize;
        self.thread_find_active_idx = (cur + delta).rem_euclid(len) as usize;
        self.thread_find_scroll_to_active();
    }

    pub fn thread_find_scroll_to_active(&mut self) {
        let matches = self.thread_find_matches();
        if matches.is_empty() {
            return;
        }
        let idx = self.thread_find_active_idx.min(matches.len() - 1);
        self.thread_find_active_idx = idx;
        let m = &matches[idx];
        self.thread_find_active_item = Some(m.item_id.clone());
        self.minimap_active_turn_id = None;
        self.timeline_away_from_bottom = true;
        self.pending_scroll_to_bottom = false;
        self.pending_scroll_to_bottom_instant = false;
        *self.scroll_restore_guard.borrow_mut() = None;
        *self.scroll_bottom_glide_guard.borrow_mut() = None;
        self.pending_scroll_to_key = Some((m.row_key.clone(), THREAD_FIND_MATCH_TOP));
        self.pending_scroll_to_find_match = true;
    }

    pub(crate) fn recallable_prompt_text(raw: &str) -> Option<String> {
        // Comments on a diff were about that diff.
        let (_, typed) = crate::protocol::split_line_notes(raw);
        let cleaned = crate::protocol::clean_user_message_text(&typed);
        let plain = if cleaned.contains("t3-citation://") {
            crate::protocol::split_message_with_citations(&cleaned)
                .into_iter()
                .filter_map(|seg| match seg {
                    crate::protocol::UserMessageSegment::Text(t) => Some(t),
                    crate::protocol::UserMessageSegment::Citation(_) => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            cleaned
        };
        let trimmed = plain.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    pub(crate) fn merge_thread_prompt_history(
        &self,
        thread_id: &str,
        recorded: &[String],
    ) -> Vec<String> {
        let mut entries = Vec::new();
        let push_dedup = |out: &mut Vec<String>, prompt: String| {
            if out.last().map(String::as_str) != Some(prompt.as_str()) {
                out.push(prompt);
            }
        };
        if let Some(items) = self.timelines.get(thread_id) {
            for item in items.iter() {
                if let TimelineItem::UserMessage {
                    text,
                    automation: None,
                    ..
                } = item
                    && let Some(prompt) = Self::recallable_prompt_text(text)
                {
                    push_dedup(&mut entries, prompt);
                }
            }
        }
        if let Some(queued) = self.queued_runs.get(thread_id) {
            for run in queued {
                if let Some(prompt) = Self::recallable_prompt_text(&run.text) {
                    push_dedup(&mut entries, prompt);
                }
            }
        }
        if recorded.is_empty() {
            return entries;
        }
        if entries.is_empty() {
            for entry in recorded {
                push_dedup(&mut entries, entry.clone());
            }
            return entries;
        }
        if entries.len() >= recorded.len() && entries.windows(recorded.len()).any(|w| w == recorded)
        {
            return entries;
        }
        let max_overlap = entries.len().min(recorded.len());
        let overlap = (1..=max_overlap)
            .rev()
            .find(|&k| entries[entries.len() - k..] == recorded[..k])
            .unwrap_or(0);
        for entry in &recorded[overlap..] {
            push_dedup(&mut entries, entry.clone());
        }
        entries
    }

    pub fn active_thread_prompt_history(&self) -> Vec<String> {
        let Some(tid) = self.selected_thread.as_deref() else {
            return Vec::new();
        };
        let recorded = self
            .prompt_history
            .get(tid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        self.merge_thread_prompt_history(tid, recorded)
    }

    #[cfg(test)]
    pub fn record_prompt_history(&mut self, prompt: &str) {
        if let Some(tid) = self.selected_thread.clone() {
            self.record_prompt_history_for_thread(&tid, prompt);
        }
    }

    pub fn record_prompt_history_for_thread(&mut self, thread_id: &str, prompt: &str) {
        let Some(cleaned) = Self::recallable_prompt_text(prompt) else {
            return;
        };
        let history = self.prompt_history.entry(thread_id.to_owned()).or_default();
        if history.last().map(String::as_str) != Some(cleaned.as_str()) {
            history.push(cleaned);
            if history.len() > 50 {
                let excess = history.len() - 50;
                history.drain(0..excess);
            }
        }
    }

    fn set_composer_from_history(&mut self, text: &str) {
        self.composer = crate::composer_md::new_edit(text);
        self.composer.focused = true;
    }

    /// Steps backward (`direction < 0`, Up arrow) or forward (`direction > 0`, Down arrow)
    /// through previously sent prompts in the active thread while preserving any in-progress draft.
    pub fn prompt_history_step(&mut self, direction: isize) -> bool {
        let entries = self.active_thread_prompt_history();
        if entries.is_empty() {
            return false;
        }
        if direction < 0 {
            match self.prompt_history_cursor {
                None => {
                    // Only enter history when composer is empty or caret is at offset 0.
                    if self.composer.anchor != self.composer.focus {
                        return false;
                    }
                    if !self.composer.text.is_empty() && self.composer.anchor != 0 {
                        return false;
                    }
                    self.prompt_history_saved_draft = crate::composer_md::to_markdown(&self.composer);
                    let idx = entries.len() - 1;
                    self.prompt_history_cursor = Some(idx);
                    let entry = entries[idx].clone();
                    self.set_composer_from_history(&entry);
                    true
                }
                Some(idx) => {
                    let idx = idx.min(entries.len() - 1);
                    let next = idx.saturating_sub(1);
                    if next == idx {
                        return true;
                    }
                    self.prompt_history_cursor = Some(next);
                    let entry = entries[next].clone();
                    self.set_composer_from_history(&entry);
                    true
                }
            }
        } else {
            let Some(idx) = self.prompt_history_cursor else {
                return false;
            };
            if idx + 1 < entries.len() {
                let next = idx + 1;
                self.prompt_history_cursor = Some(next);
                let entry = entries[next].clone();
                self.set_composer_from_history(&entry);
            } else {
                self.prompt_history_cursor = None;
                let saved = std::mem::take(&mut self.prompt_history_saved_draft);
                self.set_composer_from_history(&saved);
            }
            true
        }
    }

    pub(super) fn stash_composer(&mut self) -> bool {
        if self.composer_is_empty() {
            return false;
        }
        self.stop_dictation();
        let content = self.take_composer();
        let citations = std::mem::take(&mut self.composer_citations);
        let preview = if !content.markdown.trim().is_empty() {
            content.markdown.split_whitespace().collect::<Vec<_>>().join(" ")
        } else if let Some(file) = content.attachments.first() {
            file.name.clone()
        } else if let Some(citation) = citations.first() {
            citation.text.clone()
        } else if let Some(note) = content.line_notes.first() {
            note.text.clone()
        } else {
            "Draft with context".to_owned()
        };
        self.composer_stashes.insert(
            0,
            ComposerStashEntry {
                id: format!("stash-{}", Uuid::new_v4()),
                content,
                citations,
                preview: preview.chars().take(64).collect(),
            },
        );
        self.composer_stashes.truncate(20);
        self.set_composer(ComposerContent::default());
        self.composer.focused = true;
        self.prompt_history_saved_draft.clear();
        true
    }

    pub fn stash_current_composer_draft(&mut self) -> bool {
        if !self.stash_composer() {
            return false;
        }
        self.set_notice_banner("Draft stashed");
        true
    }

    pub fn restore_composer_stash(&mut self, stash_id: &str) -> bool {
        let Some(pos) = self.composer_stashes.iter().position(|e| e.id == stash_id) else {
            return false;
        };
        self.stop_dictation();
        let entry = self.composer_stashes.remove(pos);
        self.stash_composer();
        self.set_composer(entry.content);
        self.composer_citations = entry.citations;
        self.composer_stash_menu_open = false;
        self.request_focus_composer();
        true
    }

    pub fn delete_composer_stash(&mut self, stash_id: &str) {
        self.composer_stashes.retain(|e| e.id != stash_id);
        if self.composer_stashes.is_empty() {
            self.composer_stash_menu_open = false;
        }
    }

    pub fn toggle_composer_stash_menu(&mut self) {
        self.composer_stash_menu_open = !self.composer_stash_menu_open;
        if self.composer_stash_menu_open {
            self.model_picker_open = false;
        }
    }

    pub fn has_uploading_attachments(&self) -> bool {
        self.composer_attachments
            .iter()
            .any(|a| {
                matches!(
                    a.status,
                    ComposerAttachmentStatus::Uploading | ComposerAttachmentStatus::Waiting
                )
            })
    }

    pub fn has_failed_attachments(&self) -> bool {
        self.composer_attachments
            .iter()
            .any(|a| matches!(a.status, ComposerAttachmentStatus::Failed(_)))
    }

    pub fn first_failed_attachment_error(&self) -> Option<&str> {
        self.composer_attachments
            .iter()
            .find_map(ComposerAttachment::failed_error)
    }

    pub fn has_ready_attachments(&self) -> bool {
        self.composer_attachments
            .iter()
            .any(|a| matches!(a.status, ComposerAttachmentStatus::Ready(_)))
    }

    pub fn can_send_composer(&self) -> bool {
        if self.has_uploading_attachments()
            || self.has_failed_attachments()
            || self.is_connection_offline()
        {
            return false;
        }
        !self.composer.text.trim().is_empty()
            || !self.composer_citations.is_empty()
            || self.has_ready_attachments()
            || !self.composer_context_threads.is_empty()
            || !self.composer_line_notes.is_empty()
    }

    pub fn has_uploading_master_attachments(&self) -> bool {
        self.master.attachments.iter().any(|a| {
            matches!(
                a.status,
                ComposerAttachmentStatus::Uploading | ComposerAttachmentStatus::Waiting
            )
        })
    }

    pub fn has_failed_master_attachments(&self) -> bool {
        self.master
            .attachments
            .iter()
            .any(|a| matches!(a.status, ComposerAttachmentStatus::Failed(_)))
    }

    pub fn first_failed_master_attachment_error(&self) -> Option<&str> {
        self.master
            .attachments
            .iter()
            .find_map(ComposerAttachment::failed_error)
    }

    pub fn has_ready_master_attachments(&self) -> bool {
        self.master
            .attachments
            .iter()
            .any(|a| matches!(a.status, ComposerAttachmentStatus::Ready(_)))
    }

    pub fn attach_files_to_master(&mut self, paths: &[PathBuf]) {
        self.master.drop_hover = false;
        self.attach_paths_to(Some(super::MASTER_ATTACHMENT_TARGET), paths);
    }

    pub fn attach_pasted_png_to_master(&mut self, png_bytes: &[u8]) {
        self.attach_png_to(Some(super::MASTER_ATTACHMENT_TARGET), png_bytes);
    }

    pub fn attach_files_to_master_new_work(&mut self, paths: &[PathBuf]) {
        self.master_feed.new_work.drop_hover = false;
        self.attach_paths_to(Some(super::MASTER_NEW_WORK_ATTACHMENT_TARGET), paths);
    }

    pub fn attach_pasted_png_to_master_new_work(&mut self, png_bytes: &[u8]) {
        self.attach_png_to(Some(super::MASTER_NEW_WORK_ATTACHMENT_TARGET), png_bytes);
    }

    pub fn attach_files_to_pr(&mut self, paths: &[PathBuf]) {
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_drop_hover = false;
        }
        self.attach_paths_to(Some(super::PR_COMPOSER_ATTACHMENT_TARGET), paths);
    }

    pub fn attach_pasted_png_to_pr(&mut self, png_bytes: &[u8]) {
        self.attach_png_to(Some(super::PR_COMPOSER_ATTACHMENT_TARGET), png_bytes);
    }

    pub fn has_uploading_pr_attachments(&self) -> bool {
        self.active_pr_view.as_ref().is_some_and(|v| {
            v.message_attachments.iter().any(|a| {
                matches!(
                    a.status,
                    ComposerAttachmentStatus::Uploading | ComposerAttachmentStatus::Waiting
                )
            })
        })
    }

    pub fn has_failed_pr_attachments(&self) -> bool {
        self.active_pr_view.as_ref().is_some_and(|v| {
            v.message_attachments
                .iter()
                .any(|a| matches!(a.status, ComposerAttachmentStatus::Failed(_)))
        })
    }

    pub fn has_ready_pr_attachments(&self) -> bool {
        self.active_pr_view.as_ref().is_some_and(|v| {
            v.message_attachments
                .iter()
                .any(|a| matches!(a.status, ComposerAttachmentStatus::Ready(_)))
        })
    }

    pub fn attach_files_from_paths(&mut self, paths: &[PathBuf]) {
        self.composer_drop_hover = false;
        self.attach_paths_to(None, paths);
    }

    pub fn attach_paths_to(&mut self, popout: Option<&str>, paths: &[PathBuf]) {
        for path in paths {
            let meta = match std::fs::metadata(path) {
                Ok(m) => m,
                Err(err) => {
                    self.error_banner =
                        Some(format!("Could not read {}: {err}", path.display()));
                    continue;
                }
            };
            if meta.is_dir() {
                self.error_banner = Some(format!(
                    "Cannot attach folder `{}` — drop files or screenshots instead.",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("folder")
                ));
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("attachment")
                .to_owned();
            let mime_type = infer_mime_type_for_name(&name).to_owned();
            // Checked before reading, so a huge file never lands in memory just to be turned away.
            let limit = attachment_limit(&mime_type);
            if meta.len() > limit {
                self.error_banner = Some(over_limit_message(&name, limit));
                continue;
            }
            let bytes = match std::fs::read(path) {
                Ok(b) => b,
                Err(err) => {
                    self.error_banner = Some(format!("Could not read `{name}`: {err}"));
                    continue;
                }
            };
            self.enqueue_attachment_bytes(popout, name, mime_type, bytes);
        }
    }

    pub fn attach_pasted_png(&mut self, png_bytes: &[u8]) {
        self.attach_png_to(None, png_bytes);
    }

    pub fn attach_png_to(&mut self, popout: Option<&str>, png_bytes: &[u8]) {
        self.pasted_image_counter = self.pasted_image_counter.saturating_add(1);
        let name = format!("screenshot-{}.png", self.pasted_image_counter);
        self.enqueue_attachment_bytes(popout, name, "image/png".to_owned(), png_bytes.to_vec());
    }

    fn enqueue_attachment_bytes(
        &mut self, popout: Option<&str>, name: String, mime_type: String, bytes: Vec<u8>,
    ) {
        if bytes.is_empty() {
            self.error_banner = Some(format!("Cannot attach empty file `{name}`."));
            return;
        }
        let is_image = is_supported_image_mime(&mime_type);
        let limit = attachment_limit(&mime_type);
        if bytes.len() as u64 > limit {
            self.error_banner = Some(over_limit_message(&name, limit));
            return;
        }
        let kind = if is_image { "image" } else { "file" }.to_owned();
        let local_id = format!("att-{}", Uuid::new_v4());
        let bytes: Arc<[u8]> = Arc::from(bytes);
        let size_bytes = bytes.len() as u64;
        let preview = if is_image {
            let img = self.image_cache.load_scaled(Arc::clone(&bytes), 96.0, 2.0);
            self.cache_attachment_preview(local_id.clone(), img.clone());
            self.cache_attachment_raw_bytes(local_id.clone(), Arc::clone(&bytes));
            Some(img)
        } else {
            None
        };

        let is_master = popout == Some(super::MASTER_ATTACHMENT_TARGET);
        let is_new_work = popout == Some(super::MASTER_NEW_WORK_ATTACHMENT_TARGET);
        let is_pr = popout == Some(super::PR_COMPOSER_ATTACHMENT_TARGET);
        if is_pr && self.active_pr_view.is_none() {
            self.evict_attachment_cache_key(&local_id);
            return;
        }
        let target_env = if is_pr {
            Some(self.active_pr_composer_env_id())
        } else if is_new_work {
            Some(self.master_new_work_env_id())
        } else if is_master {
            Some(self.master_active_target_env())
        } else {
            None
        };
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        let remote_target = target_env.as_deref().filter(|env| *env != focused_env);
        if remote_target.is_none() && self.is_connection_offline() && self.bridge.is_some() {
            self.evict_attachment_cache_key(&local_id);
            self.error_banner =
                Some("Server is offline — reconnect before attaching files.".to_owned());
            return;
        }
        let target_live = if let Some(rem) = remote_target {
            self.can_operate_in_env(rem) && self.bridge_for_env(rem).is_some()
        } else {
            self.connection.is_live()
        };
        if !target_live && (remote_target.is_some() || self.bridge.is_some()) {
            self.evict_attachment_cache_key(&local_id);
            self.error_banner =
                Some("Connect to the target T3 Code server before attaching files.".to_owned());
            return;
        }
        self.keep_attached_file(&local_id, Arc::clone(&bytes));
        let socket_live = if remote_target.is_some() {
            target_live
        } else {
            self.connection.is_live() && !self.connection.is_offline_or_reconnecting()
        };
        let status = if socket_live {
            ComposerAttachmentStatus::Uploading
        } else if target_live {
            // Keep attachments queued while the WebSocket is temporarily reconnecting so they
            // upload automatically as soon as `WsStatus(true)` arrives instead of failing at once.
            ComposerAttachmentStatus::Waiting
        } else {
            // Headless tests & offline fixture mode mark attachments ready locally.
            ComposerAttachmentStatus::Ready(local_id.clone())
        };
        // Keep raw bytes in memory for images (preview/lightbox/annotate) and for any pending or
        // failed file until its upload completes, avoiding races with the async draft writer.
        let raw_bytes = (is_image || !matches!(status, ComposerAttachmentStatus::Ready(_)))
            .then(|| Arc::clone(&bytes));
        let upload = socket_live.then(|| ClientCommand::UploadAttachment {
            local_id: local_id.clone(),
            kind: kind.clone(),
            name: name.clone(),
            mime_type: mime_type.clone(),
            bytes,
        });
        if let Some(ref tenv) = target_env {
            self.master_feed
                .attachment_envs
                .insert(local_id.clone(), tenv.clone());
        }
        let attachments = match popout {
            Some(id) if id == super::MASTER_ATTACHMENT_TARGET => &mut self.master.attachments,
            Some(id) if id == super::MASTER_NEW_WORK_ATTACHMENT_TARGET => {
                &mut self.master_feed.new_work.attachments
            }
            Some(id) if id == super::PR_COMPOSER_ATTACHMENT_TARGET => {
                let Some(view) = self.active_pr_view.as_mut() else {
                    self.evict_attachment_cache_key(&local_id);
                    return;
                };
                &mut view.message_attachments
            }
            Some(id) => self.popout_attachments_mut(id),
            None => &mut self.composer_attachments,
        };
        attachments.push(ComposerAttachment {
            local_id: local_id.clone(),
            kind,
            name,
            mime_type,
            size_bytes,
            status,
            preview,
            raw_bytes,
        });
        if let Some(cmd) = upload {
            if let Some(rem) = remote_target {
                if !self.send_to_env(rem, cmd) {
                    if is_pr {
                        if let Some(view) = self.active_pr_view.as_mut() {
                            view.message_attachments.retain(|a| a.local_id != local_id);
                        }
                    } else if is_new_work {
                        self.master_feed
                            .new_work
                            .attachments
                            .retain(|a| a.local_id != local_id);
                    } else {
                        self.master.attachments.retain(|a| a.local_id != local_id);
                    }
                    self.master_feed.attachment_envs.remove(&local_id);
                    self.evict_attachment_cache_key(&local_id);
                    self.error_banner = Some(format!(
                        "{} is offline — could not upload attachment.",
                        self.env_label_for(rem)
                    ));
                }
            } else {
                self.send_live(cmd);
            }
        }
    }

    pub(super) fn hide_attachment_tooltips(&mut self, local_id: &str) {
        self.hide_tooltip(&format!("att-retry/{local_id}"));
        self.hide_tooltip(&format!("att-thumb/{local_id}"));
        self.hide_tooltip(&format!("att-failed/{local_id}"));
    }

    pub fn retry_attachment_upload(&mut self, local_id: &str) -> bool {
        self.hide_attachment_tooltips(local_id);
        if !self.can("orchestration:operate") {
            return false;
        }
        let Some((is_failed, mem_bytes, kind, name, mime_type)) =
            self.draft_attachment(local_id).map(|att| {
                (
                    matches!(att.status, ComposerAttachmentStatus::Failed(_)),
                    att.raw_bytes.clone(),
                    att.kind.clone(),
                    att.name.clone(),
                    att.mime_type.clone(),
                )
            })
        else {
            return false;
        };
        if !is_failed {
            return false;
        }
        let Some(bytes) =
            mem_bytes.or_else(|| self.draft_keeper.files.read_file(local_id).map(Arc::from))
        else {
            if let Some(att) = self.draft_attachment_mut(local_id) {
                att.status = ComposerAttachmentStatus::Failed(super::ATTACHMENT_FILE_GONE.to_owned());
            }
            self.set_error_banner(super::ATTACHMENT_FILE_GONE);
            return false;
        };
        let is_hub_attachment = self
            .master
            .attachments
            .iter()
            .chain(self.master_feed.new_work.attachments.iter())
            .chain(self.active_pr_view.iter().flat_map(|v| &v.message_attachments))
            .chain(self.cached_pr_views.values().flat_map(|v| &v.message_attachments))
            .any(|a| a.local_id == local_id);
        let focused_env = super::master_feed::norm_env_id(&self.environment.environment_id);
        let owner_env = self.master_feed.attachment_envs.get(local_id).cloned();
        if is_hub_attachment && owner_env.is_none() {
            if let Some(att) = self.draft_attachment_mut(local_id) {
                att.status =
                    ComposerAttachmentStatus::Failed(super::ATTACHMENT_REATTACH_ON_ENV.to_owned());
            }
            self.set_error_banner(super::ATTACHMENT_REATTACH_ON_ENV);
            return false;
        }
        let remote_target = owner_env.filter(|env| env != &focused_env);
        if remote_target.is_none() && self.is_connection_offline() && self.bridge.is_some() {
            self.set_error_banner("Server is offline — reconnect before retrying the upload.");
            return false;
        }
        let target_live = if let Some(ref rem) = remote_target {
            self.can_operate_in_env(rem) && self.bridge_for_env(rem).is_some()
        } else {
            self.connection.is_live()
        };
        if !target_live && (remote_target.is_some() || self.bridge.is_some()) {
            self.set_error_banner("Connect to the target T3 Code server before retrying the upload.");
            return false;
        }
        let socket_live = if remote_target.is_some() {
            target_live
        } else {
            self.connection.is_live() && !self.is_connection_offline_or_reconnecting()
        };
        let next_status = if socket_live {
            ComposerAttachmentStatus::Uploading
        } else if target_live {
            ComposerAttachmentStatus::Waiting
        } else {
            ComposerAttachmentStatus::Ready(local_id.to_owned())
        };
        if let Some(att) = self.draft_attachment_mut(local_id) {
            att.status = next_status;
            if att.is_image() || !matches!(att.status, ComposerAttachmentStatus::Ready(_)) {
                att.raw_bytes = Some(Arc::clone(&bytes));
            }
        }
        if self
            .error_banner
            .as_deref()
            .is_some_and(|e| e.starts_with("Attachment upload failed"))
        {
            self.clear_error_banner();
        }
        if socket_live {
            let cmd = ClientCommand::UploadAttachment {
                local_id: local_id.to_owned(),
                kind,
                name,
                mime_type,
                bytes,
            };
            if let Some(ref rem) = remote_target {
                if !self.send_to_env(rem, cmd) {
                    if let Some(att) = self.draft_attachment_mut(local_id) {
                        att.status = ComposerAttachmentStatus::Failed("Server offline".to_owned());
                    }
                    self.set_error_banner(format!(
                        "{} is offline — could not retry attachment upload.",
                        self.env_label_for(rem)
                    ));
                    return false;
                }
            } else {
                self.send_live(cmd);
            }
        }
        true
    }

    pub fn remove_attachment_from(&mut self, popout: Option<&str>, local_id: &str) {
        let is_master_scoped = matches!(
            popout,
            Some(
                super::MASTER_ATTACHMENT_TARGET
                    | super::MASTER_NEW_WORK_ATTACHMENT_TARGET
                    | super::PR_COMPOSER_ATTACHMENT_TARGET
            )
        );
        let attachments = match popout {
            Some(id) if id == super::MASTER_ATTACHMENT_TARGET => &mut self.master.attachments,
            Some(id) if id == super::MASTER_NEW_WORK_ATTACHMENT_TARGET => {
                &mut self.master_feed.new_work.attachments
            }
            Some(id) if id == super::PR_COMPOSER_ATTACHMENT_TARGET => {
                let Some(view) = self.active_pr_view.as_mut() else {
                    return;
                };
                &mut view.message_attachments
            }
            Some(id) => self.popout_attachments_mut(id),
            None => &mut self.composer_attachments,
        };
        if let Some(pos) = attachments.iter().position(|a| a.local_id == local_id) {
            let removed = attachments.remove(pos);
            let owner_env = is_master_scoped
                .then(|| self.master_feed.attachment_envs.remove(&removed.local_id))
                .flatten();
            self.hide_attachment_tooltips(&removed.local_id);
            self.evict_attachment_cache_key(&removed.local_id);
            if let ComposerAttachmentStatus::Ready(server_id) = removed.status {
                self.evict_attachment_cache_key(&server_id);
                if let Some(env) = owner_env {
                    let _ = self.send_to_env(&env, ClientCommand::DeletePendingAttachment(server_id));
                } else {
                    self.send_live(ClientCommand::DeletePendingAttachment(server_id));
                }
            }
        }
    }

    /// Shared post-edit bookkeeping whenever text is edited in the main composer (via `on_change`,
    /// formatting shortcuts / fence `Enter` / `Tab` in `on_key`, unfocused root paste, or
    /// type-anywhere). Clears prompt-history navigation so edits are never overwritten by `Down`.
    pub fn after_composer_text_edit(&mut self, tx: &mut Tx) {
        self.disarm_esc_stop();
        self.prompt_history_cursor = None;
        self.composer_menu_index = 0;
        if self.composer_menu_dismissed_text.as_deref() != Some(self.composer.text.as_str()) {
            self.composer_menu_dismissed_text = None;
        }
        self.ensure_active_workspace_snapshot(false);
        self.maybe_prepare_worktree_ahead();
        if let Some(trigger) = self.detect_composer_trigger() {
            tx.scroll_to_y("composer-command-list", 0.0);
            if trigger.kind == ComposerTriggerKind::Path {
                self.ensure_file_index();
            }
        }
    }

    /// Detects an active composer trigger token (`/`, `$`, `:`, `#`, `@`) at the current caret
    /// position, matching `packages/shared/src/composerTrigger.ts`.
    pub fn detect_composer_trigger(&self) -> Option<ComposerTrigger> {
        detect_trigger_in_edit(&self.composer, self.composer_menu_dismissed_text.as_deref())
    }

    pub fn dismiss_composer_menu(&mut self) {
        self.composer_menu_dismissed_text = Some(self.composer.text.clone());
    }

    pub fn composer_menu_items(&self) -> Option<(ComposerTrigger, Vec<ComposerMenuItem>)> {
        let mut menu = ComposerMenu::new(self.detect_composer_trigger()?);
        let provider = self.active_composer_provider();
        let cwd = self.active_composer_cwd().unwrap_or("");
        match menu.kind() {
            ComposerTriggerKind::SlashCommand => {
                // Electron's built-in slash commands first (`apps/web/src/composer-logic.ts`), then
                // the provider's, so ones like `/compact`, `/review` or `/plan` are never shadowed.
                let core = [
                    AppCommand::now("model", "Switch response model for this thread"),
                    AppCommand::with_text("side", "Ask a side question in a new side chat"),
                    AppCommand::with_text("btw", "Same as /side"),
                    AppCommand::now("clear", "Start a fresh session; earlier messages stay visible"),
                    AppCommand::with_text("ui", "Change how r3 itself looks and works"),
                ];
                let core = core
                    .into_iter()
                    .filter(|c| self.selected_thread.is_some() || !matches!(c.name, "side" | "btw"))
                    .collect::<Vec<_>>();
                let shortcuts = [
                    AppCommand::now("plan", "Switch active thread to Plan mode"),
                    AppCommand::now("build", "Switch active thread to Build mode"),
                    AppCommand::now("diff", "Open workspace Diff in the right panel"),
                    AppCommand::now("files", "Open workspace Files in the right panel"),
                    AppCommand::now("terminal", "Toggle the integrated Terminal drawer"),
                    AppCommand::now("prs", "Open pull requests and issues"),
                    AppCommand::now("usage", "Open Usage & Cost summary"),
                    AppCommand::now("settle", "Settle or reopen the active thread"),
                    AppCommand::now("snooze", "Snooze the active thread for 1 hour"),
                    AppCommand::now("pin", "Pin or unpin the active thread"),
                    AppCommand::now("fork", "Fork a new thread from this conversation"),
                    AppCommand::now("stop", "Stop the active agent turn"),
                ];
                menu.push_slash_commands(&core, provider, cwd, &shortcuts);
            }
            ComposerTriggerKind::Skill => menu.push_provider_skills(provider, &self.providers, cwd),
            ComposerTriggerKind::PullRequest => self.push_known_prs(&mut menu),
            // The paths of another workspace would name files this thread does not have.
            ComposerTriggerKind::Path if !self.has_file_index() => {}
            ComposerTriggerKind::Path => menu.push_paths(&self.file_entries),
        }
        Some(menu.finish())
    }

    /// The open thread's pull requests, then the others of this server.
    pub(super) fn push_known_prs(&self, menu: &mut ComposerMenu) {
        for pr in self.active_thread().map(ThreadShell::active_pull_requests).unwrap_or_default() {
            menu.push_linked_pr(pr);
        }
        for entry in &self.pull_requests {
            menu.push_pr_entry(entry);
        }
    }

    pub fn is_fresh_session_armed(&self) -> bool {
        self.selected_thread
            .as_deref()
            .is_some_and(|tid| self.fresh_session_armed_threads.contains(tid))
    }

    pub fn disarm_fresh_session(&mut self) {
        if let Some(tid) = self.selected_thread.as_deref() {
            self.fresh_session_armed_threads.remove(tid);
        }
    }

    pub fn arm_fresh_session(&mut self) {
        if let Some(tid) = self.selected_thread.clone() {
            self.fresh_session_armed_threads.insert(tid);
        }
    }

    pub fn start_side_chat(&mut self, prompt: Option<String>) {
        self.start_side_chat_inner(prompt, false);
    }

    pub fn start_side_chat_from_composer(&mut self, prompt: Option<String>) {
        self.start_side_chat_inner(prompt, true);
    }

    pub(super) fn start_side_chat_inner(&mut self, prompt: Option<String>, from_composer: bool) {
        if self.side_chat_fork_pending {
            return;
        }
        let Some(thr) = self.active_thread().cloned() else {
            return;
        };
        if thr.lineage.as_ref().is_some_and(|l| {
            l.side_chat == Some(true) || l.relationship_to_parent.as_deref() == Some("subagent")
        }) {
            self.set_notice_banner("Side chats can only be started from a main thread.");
            return;
        }
        if self.needs_server_to_send() {
            return;
        }
        let trimmed_prompt = prompt
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty());
        // Matches Electron `useSideChat.ts`: fork starts with title `"Side chat"`, and the server
        // auto-titles it from `titleSeed` once the first message is sent.
        let title = "Side chat".to_owned();
        let model_selection = Some(thr.model_selection.clone());
        let runtime_mode = (!thr.runtime_mode.is_empty()).then(|| thr.runtime_mode.clone());
        if from_composer {
            self.stop_dictation();
            self.composer_picked_command = None;
            self.composer = crate::composer_md::new_edit("");
            self.composer.focused = true;
        }
        self.composer_menu_index = 0;
        self.composer_menu_dismissed_text = None;
        self.right_panel_add_menu_open = false;

        if self.connection.is_live() {
            self.side_chat_fork_pending = true;
            self.send_live(ClientCommand::StartSideChat {
                source_thread_id: thr.id,
                title,
                initial_prompt: trimmed_prompt,
                from_composer,
                model_selection,
                runtime_mode,
            });
        } else {
            let new_id = format!("side-{}", Uuid::new_v4());
            let mut side = thr.clone();
            side.id = new_id.clone();
            side.title = match trimmed_prompt.as_deref() {
                Some(p) => crate::protocol::truncate_title_seed(p, 48),
                None => title.clone(),
            };
            side.pinned_at = None;
            side.settled_at = None;
            side.lineage = Some(Box::new(ThreadLineage::side_chat_of(&thr)));
            let mut items = Vec::new();
            let had_prompt = trimmed_prompt.is_some();
            if let Some(p) = trimmed_prompt {
                let u_id = format!("local-u-{}", Uuid::new_v4());
                let a_id = format!("local-a-{}", Uuid::new_v4());
                items.push(TimelineItem::UserMessage {
                    id: u_id.clone(),
                    message_id: u_id,
                    text: p.clone(),
                    attachments: Vec::new(),
                    timestamp: "now".to_owned(),
                    automation: None,
                });
                items.push(TimelineItem::AssistantMessage {
                    id: a_id.clone(),
                    message_id: a_id,
                    text: format!("Started side chat for:\n\n> {p}"),
                    streaming: false,
                    timestamp: "now".to_owned(),
                    meta: None,
                });
                side.item_count = 2;
            } else {
                side.item_count = 0;
            }
            let open_title = side.title.clone();
            self.timelines.insert(new_id.clone(), items);
            self.threads.push(side);
            self.open_right_panel_side_chat(&thr.id, new_id, open_title, !had_prompt);
        }
    }

    /// Runs one of the app's own commands. The caller has already taken the command out of the
    /// message box, since some of these open another thread.
    pub(super) fn execute_composer_builtin(&mut self, name: &str) -> bool {
        match name {
            "model" => self.toggle_model_picker(),
            "side" | "btw" => {
                self.start_side_chat_from_composer(None);
                return true;
            }
            "clear" => self.arm_fresh_session(),
            "ui" => self.begin_ui_request(),
            "plan" => self.set_interaction_mode("plan"),
            "build" => self.set_interaction_mode("default"),
            "diff" => self.open_right_panel_diff(),
            "files" => self.open_right_panel_files(),
            "terminal" => self.toggle_terminal(),
            "prs" => self.switch_tab(WorkspaceTab::PullRequests),
            "usage" => self.switch_tab(WorkspaceTab::Usage),
            "settle" => self.toggle_settle_active_thread(),
            "snooze" => {
                if let Some(tid) = self.selected_thread.clone() {
                    self.snooze_thread_preset(&tid, "1h");
                }
            }
            "pin" => self.toggle_pin_active_thread(),
            "fork" => self.fork_active_thread(),
            "stop" => self.stop_active_thread(),
            _ => return false,
        }
        self.composer.focused = true;
        self.composer_menu_index = 0;
        self.composer_menu_dismissed_text = None;
        true
    }

    pub fn composer_menu_accept(&mut self, idx: usize) -> bool {
        let Some((trigger, items)) = self.composer_menu_items() else {
            return false;
        };
        if items.is_empty() {
            return false;
        }
        let item = &items[idx.min(items.len() - 1)];
        self.replace_composer_trigger(&trigger, &item.inserted_text());
        if let ComposerMenuAction::Builtin(name) = &item.action {
            return self.execute_composer_builtin(name);
        }
        if trigger.kind == ComposerTriggerKind::SlashCommand {
            self.composer_picked_command = Some(item.slash_command());
        }
        true
    }

    /// Swaps what the user typed to open the menu for what they picked, leaving the rest of the
    /// message and its formatting as it was.
    fn replace_composer_trigger(&mut self, trigger: &ComposerTrigger, replacement: &str) {
        self.composer.set_selection(trigger.range_start, trigger.range_end);
        self.composer.insert(replacement);
        self.composer.focused = true;
        self.composer_menu_index = 0;
        self.composer_menu_dismissed_text = None;
    }

    /// Whether the open thread's agent has a command called `name`.
    fn provider_offers_command(&self, name: &str) -> bool {
        let cwd = self.active_composer_cwd().unwrap_or("");
        self.active_composer_provider().is_some_and(|p| p.offers_command(cwd, name))
    }

    /// Whether a typed `/name` is the app's to run. The agent's own command of that name goes
    /// first, unless the user picked the app's from the menu.
    fn is_app_command(&self, name: &str) -> bool {
        match &self.composer_picked_command {
            Some((picked, from_app)) if picked == name => *from_app,
            _ => !self.provider_offers_command(name),
        }
    }

    /// Pre-creates a worktree on the server while the user types a draft that will start in a new
    /// worktree (`vcs.createWorktree` with `ahead: true`), matching `createWorktreeWhileTyping`.
    pub fn maybe_prepare_worktree_ahead(&mut self) {
        if !self.connection.is_live()
            || !self.fast_worktree_checkout
            || !self.can("source-control:write")
            || self.environment.capabilities.create_worktree_ahead != Some(true)
        {
            return;
        }
        let Some(tid) = self.selected_thread.as_deref() else {
            return;
        };
        if !self.draft_threads.contains(tid) {
            return;
        }
        let use_worktree = self
            .draft_thread_worktree
            .get(tid)
            .copied()
            .unwrap_or(self.new_thread_worktree);
        if !use_worktree {
            return;
        }
        let Some(thread) = self.thread_by_id(tid) else {
            return;
        };
        if thread.worktree_path.is_some() {
            return;
        }
        let project_id = thread.project_id.clone();
        let Some(cwd) = self
            .project_for(&project_id)
            .map(|p| p.workspace_root.trim())
            .filter(|root| !root.is_empty())
            .map(str::to_owned)
        else {
            return;
        };
        if self.scratch_workspace_root.as_deref() == Some(cwd.as_str()) {
            return;
        }
        let link_pr = self.draft_thread_pr_links.get(tid);
        let ref_name = self
            .draft_thread_base_ref
            .get(tid)
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.resolve_worktree_base_ref(&project_id, Some(tid), link_pr));
        if ref_name.is_empty() {
            return;
        }
        let start_from_origin = !ref_name.eq_ignore_ascii_case("HEAD");
        self.send_live(ClientCommand::CreateWorktreeAhead {
            cwd,
            ref_name,
            start_from_origin,
        });
    }

    /// Consumes pending local-draft or forked-worktree launch metadata for `thread_id`.
    pub(super) fn take_waiting_launch(
        &mut self,
        thread_id: &str,
        default_worktree: bool,
        fallback_pr: Option<ResolvedThreadPr>,
    ) -> Option<WaitingLaunch> {
        let was_draft = self.draft_threads.remove(thread_id);
        let was_forked = !was_draft && self.forked_worktree_pending.remove(thread_id);
        let draft_worktree = self
            .draft_thread_worktree
            .remove(thread_id)
            .unwrap_or(default_worktree);
        let base_ref = self.draft_thread_base_ref.remove(thread_id);
        let link_pr = self.draft_thread_pr_links.remove(thread_id).or(fallback_pr);
        (was_draft || was_forked).then_some(WaitingLaunch {
            was_draft,
            use_worktree: was_forked || draft_worktree,
            base_ref,
            link_pr,
        })
    }

    /// Starts a thread that so far exists only here, or a fork whose worktree is still to be
    /// made, with its first message. `thread` must carry the title *before* any optimistic seed
    /// replacement so `generate_title` reflects whether the thread already had an explicit title.
    pub(super) fn launch_waiting_thread(
        &mut self,
        thread: ThreadShell,
        launch: WaitingLaunch,
        message_id: String,
        draft: MessageDraft,
        title_seed: Option<String>,
        model_selection: Option<ModelSelection>,
    ) {
        let WaitingLaunch { was_draft, use_worktree, base_ref, link_pr } = launch;
        if was_draft {
            let env = self.environment.environment_id.clone();
            self.remember_last_project(&env, &thread.project_id);
        }
        let has_explicit_title = was_draft && has_explicit_thread_title(&thread.title);
        let generate_title = !has_explicit_title;
        let title = if generate_title {
            title_seed
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    let existing = crate::protocol::single_line_title(&thread.title);
                    if existing.trim().is_empty() {
                        "New thread".to_owned()
                    } else {
                        existing
                    }
                })
        } else {
            crate::protocol::single_line_title(&thread.title)
        };
        let restore_title = (was_draft && generate_title && thread.title != title)
            .then(|| (thread.title.clone(), title.clone()));
        let worktree_base_ref = use_worktree.then(|| {
            base_ref.filter(|r| !r.trim().is_empty()).unwrap_or_else(|| {
                self.resolve_worktree_base_ref(
                    &thread.project_id,
                    Some(&thread.id),
                    link_pr.as_ref(),
                )
            })
        });
        self.in_flight_launches.insert(
            thread.id.clone(),
            InFlightLaunch {
                was_draft,
                was_forked_worktree: !was_draft,
                use_worktree,
                worktree_base_ref: worktree_base_ref.clone(),
                link_pr: link_pr.clone(),
                restore_title,
                draft: draft.clone(),
            },
        );
        let launch_thread_id = thread.id.clone();
        if use_worktree {
            self.pending_worktree_base.insert(
                launch_thread_id.clone(),
                worktree_base_ref
                    .clone()
                    .unwrap_or_else(|| "HEAD".to_owned()),
            );
            self.failed_launch_drafts
                .insert(launch_thread_id.clone(), draft.clone());
            // Leave the project root's VCS/file/terminal state immediately so the
            // newly launched worktree thread never flashes the root checkout's branch/diff.
            self.sync_active_workspace();
        }
        self.send_live(ClientCommand::LaunchThread(Box::new(LaunchThreadRequest {
            thread_id: Some(thread.id),
            reuse_existing_thread: !was_draft,
            project_id: thread.project_id,
            title,
            generate_title,
            model_selection: model_selection.unwrap_or(*thread.model_selection),
            runtime_mode: thread.runtime_mode,
            interaction_mode: thread.interaction_mode,
            use_worktree,
            worktree_base_ref,
            group: thread.group.map(|g| *g),
            initial_prompt: Some(draft.text),
            initial_message_id: Some(message_id),
            attachments: draft.attachments,
            context_threads: draft.context_threads,
            link_pr,
            background: false,
        })));
        if use_worktree && self.selected_thread.as_deref() == Some(launch_thread_id.as_str()) {
            self.sync_worktree_setup_subscription(&launch_thread_id);
        }
        // Register the newly launched thread in `work_news` immediately so even a fast completion
        // on the first server update surfaces in the Hub feed without being treated as first-sight.
        self.note_thread_news(Some(&launch_thread_id), Instant::now());
        self.master_feed.bump();
    }

    pub fn popout_composer_mut(&mut self, thread_id: &str) -> &mut TextEdit {
        self.popout_composers
            .entry(thread_id.to_owned())
            .or_insert_with(|| crate::composer_md::new_edit(""))
    }

    pub fn popout_attachments(&self, thread_id: &str) -> &[ComposerAttachment] {
        self.composer_drafts
            .popouts
            .get(thread_id)
            .map_or(&[], |draft| draft.attachments.as_slice())
    }

    pub(super) fn popout_attachments_mut(
        &mut self,
        thread_id: &str,
    ) -> &mut Vec<ComposerAttachment> {
        &mut self
            .composer_drafts
            .popouts
            .entry(thread_id.to_owned())
            .or_default()
            .attachments
    }

    pub fn can_send_popout(&self, thread_id: &str) -> bool {
        if self.is_connection_offline() {
            return false;
        }
        let files = self.popout_attachments(thread_id);
        self.can("orchestration:operate")
            && files
                .iter()
                .all(|a| matches!(a.status, ComposerAttachmentStatus::Ready(_)))
            && (!files.is_empty()
                || self
                    .popout_composers
                    .get(thread_id)
                    .is_some_and(|edit| !edit.text.trim().is_empty()))
    }

    pub fn send_popout_message(&mut self, thread_id: &str) {
        if self.popout_attachments(thread_id).iter().any(|a| {
            matches!(
                a.status,
                ComposerAttachmentStatus::Uploading | ComposerAttachmentStatus::Waiting
            )
        }) {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return;
        }
        if let Some(err) = self
            .popout_attachments(thread_id)
            .iter()
            .find_map(ComposerAttachment::failed_error)
            .map(str::to_owned)
        {
            self.set_error_banner(format!(
                "Attachment upload failed ({err}). Retry or remove it before sending."
            ));
            return;
        }
        if !self.can_send_popout(thread_id) || self.needs_server_to_send() {
            return;
        }
        let edit = self.popout_composer_mut(thread_id);
        let text = crate::composer_md::to_markdown(edit).trim().to_owned();
        *edit = crate::composer_md::new_edit("");
        edit.focused = true;
        let files = self
            .composer_drafts
            .popouts
            .remove(thread_id)
            .unwrap_or_default();
        let attachments = files
            .attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        self.send_to_thread(
            thread_id,
            Words::User(text),
            ComposerKind::Popout,
            attachments,
        );
    }

    /// Sends `text` to `thread_id` as it is, leaving every composer alone. `composer` is where the
    /// text goes back to if it can't be delivered.
    pub(super) fn send_text_to_thread(
        &mut self,
        thread_id: &str,
        words: Words,
        composer: ComposerKind,
    ) {
        self.send_to_thread(thread_id, words, composer, Vec::new());
    }

    fn send_to_thread(
        &mut self,
        thread_id: &str,
        words: Words,
        composer: ComposerKind,
        attachments: Vec<ChatAttachmentSummary>,
    ) {
        let shell = self.thread_by_id(thread_id).cloned();
        let model_selection =
            shell.as_ref().or_else(|| self.active_thread()).map(|t| t.model_selection.clone());
        let is_busy = shell.as_ref().is_some_and(ThreadShell::is_busy);
        let message_id = Uuid::new_v4().to_string();
        let (text, sent) = self.message_for_agent(thread_id, &message_id, words, false);
        if self.connection.is_live() {
            let waiting = self.take_waiting_launch(thread_id, self.new_thread_worktree, None);
            let is_draft = waiting.as_ref().is_some_and(|w| w.was_draft);
            let title_seed = derive_title_seed(&text, &attachments, 60);
            if !is_busy {
                if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                    if is_draft
                        && !has_explicit_thread_title(&thr.title)
                        && let Some(ref seed) = title_seed
                    {
                        thr.title = seed.clone();
                    }
                    thr.set_optimistic_runtime_status("starting");
                    thr.updated_at = now_iso8601_utc();
                }
                self.optimistic_running_threads.insert(thread_id.to_owned(), Instant::now());
            }
            let mut draft = MessageDraft::text_only(composer, sent);
            draft.attachments = attachments.clone();
            if self.bridge.is_some() {
                if let Some((launch, thread)) = waiting.zip(shell) {
                    self.launch_waiting_thread(
                        thread,
                        launch,
                        message_id.clone(),
                        draft,
                        title_seed,
                        model_selection.map(|m| *m),
                    );
                } else {
                    self.send_live(ClientCommand::SendMessage {
                        thread_id: thread_id.to_owned(),
                        message_id: message_id.clone(),
                        draft: Box::new(draft),
                        model_selection,
                        title_seed,
                        dispatch_mode: None,
                        target_run_id: None,
                    });
                }
            }
            if is_busy {
                return;
            }
        } else {
            let was_draft = self.clear_draft_thread_meta(thread_id);
            if was_draft
                && let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id)
                && !has_explicit_thread_title(&thr.title)
                && let Some(seed) = derive_title_seed(&text, &attachments, 60)
            {
                thr.title = seed;
            }
        }
        self.timelines.entry(thread_id.to_owned()).or_default().push(Self::local_user_message(
            message_id,
            text,
            attachments,
        ));
    }

    /// Without a server nothing changes, so what the user wrote stays where it is, and they are
    /// asked to connect. Fixture sessions, which have no bridge, answer themselves.
    pub(super) fn needs_server_to_send(&mut self) -> bool {
        let offline = !self.connection.is_live() && self.bridge.is_some();
        if offline {
            self.open_modal(ActiveModal::Connect);
        }
        offline
    }

    pub fn submit_composer(&mut self) -> bool {
        if self.has_blocking_modal() {
            return false;
        }
        if self.is_connection_offline() {
            return false;
        }
        if self.has_uploading_attachments() {
            self.set_notice_banner("Waiting for attachments to finish uploading…");
            return false;
        }
        if let Some(err) = self.first_failed_attachment_error().map(str::to_owned) {
            self.set_error_banner(format!(
                "Attachment upload failed ({err}). Retry or remove it before sending."
            ));
            return false;
        }
        let raw_text = crate::composer_md::to_markdown(&self.composer).trim().to_owned();
        let has_citations = !self.composer_citations.is_empty();
        if !has_citations
            && let Some(side_rest) = ["side", "btw"].into_iter().find_map(|name| {
                raw_text
                    .strip_prefix('/')?
                    .strip_prefix(name)
                    .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
                    .filter(|_| self.is_app_command(name))
            })
        {
            let question = side_rest.trim();
            self.start_side_chat_from_composer((!question.is_empty()).then(|| question.to_owned()));
            return false;
        }
        if !has_citations
            && let Some(cmd) = raw_text.strip_prefix('/').map(str::to_ascii_lowercase)
            && !cmd.contains(char::is_whitespace)
            && self.is_app_command(&cmd)
        {
            let typed =
                std::mem::replace(&mut self.composer, crate::composer_md::new_edit(""));
            if self.execute_composer_builtin(&cmd) {
                self.composer_picked_command = None;
                return false;
            }
            self.composer = typed;
        }
        let ready_attachments: Vec<ChatAttachmentSummary> = self
            .composer_attachments
            .iter()
            .filter_map(ComposerAttachment::to_summary)
            .collect();
        if raw_text.is_empty()
            && !has_citations
            && ready_attachments.is_empty()
            && self.composer_context_threads.is_empty()
            && self.composer_line_notes.is_empty()
        {
            return false;
        }
        if self.needs_server_to_send() {
            return false;
        }
        if let Some(tid) = self.selected_thread.as_deref() {
            self.prompt_suggestions.remove(tid);
        }
        let text = self.take_message_text(&raw_text);
        if self.editing_queued_run.is_none() && self.composer_fanout_models.len() >= 2 {
            let models = std::mem::take(&mut self.composer_fanout_models);
            return self.submit_multi_model_fanout(text, models, ready_attachments);
        }

        let Some(thread_id) = self.selected_thread.clone() else {
            self.open_modal(ActiveModal::NewThread);
            self.new_thread_prompt = TextEdit::new(text);
            return false;
        };

        if let Some((edit_tid, edit_run_id)) = self.editing_queued_run.clone()
            && edit_tid == thread_id
        {
            self.end_queued_edit();
            // The queued message is replaced whole, so what the agent was told in it goes again.
            let queued = self.queued_run(&thread_id, &edit_run_id);
            let message_id = queued.map(|q| q.message_id.clone()).unwrap_or_default();
            let (text, sent) =
                self.message_for_agent(&thread_id, &message_id, Words::User(text), true);
            let draft = MessageDraft {
                composer: ComposerKind::Main,
                text: sent,
                attachments: ready_attachments,
                context_threads: Vec::new(),
                fresh_context: false,
            };
            let Some(entry) = self
                .queued_runs
                .get_mut(&thread_id)
                .and_then(|list| list.iter_mut().find(|q| q.run_id == edit_run_id))
            else {
                self.give_back_message(
                    &thread_id,
                    draft,
                    "That message already left the queue, so your edit wasn’t saved.".to_owned(),
                );
                return false;
            };
            let previous = entry.clone();
            entry.text = text;
            entry.attachments = draft.attachments.clone();
            self.send_live(ClientCommand::EditQueuedRun {
                thread_id,
                previous: Box::new(previous),
                draft: Box::new(draft),
            });
            return true;
        }

        let context_threads = std::mem::take(&mut self.composer_context_threads);
        let fresh_context = self.fresh_session_armed_threads.remove(&thread_id);
        let model_selection = self.active_thread().map(|t| t.model_selection.clone());
        if let Some(ms) = model_selection.as_ref() {
            self.remember_model_selection(ms);
        }
        self.composer_drafts.remove(&thread_id);
        self.composer_citation_drafts.remove(&thread_id);
        self.record_prompt_history_for_thread(&thread_id, &text);
        let msg_id = if self.connection.is_live() {
            Uuid::new_v4().to_string()
        } else {
            format!("local-u-{}", Uuid::new_v4())
        };
        let (text, sent) =
            self.message_for_agent(&thread_id, &msg_id, Words::User(text), fresh_context);
        self.clear_sent_composer();
        self.composer_stash_menu_open = false;
        self.model_picker_open = false;
        self.model_picker_permissions_open = false;
        self.clear_error_banner();
        self.queue_timeline_scroll_to_bottom();
        self.minimap_active_turn_id = None;

        if self.connection.is_live() {
            if self.bridge.is_some() {
                self.recap_activity_at(jiff::Zoned::now());
            }
            let was_busy = self.active_thread().is_some_and(ThreadShell::is_busy);
            if was_busy {
                self.steered_message_ids.insert(msg_id.clone());
                self.steered_message_ids.insert(format!("local-{msg_id}"));
            }
            let waiting = self.take_waiting_launch(&thread_id, self.new_thread_worktree, None);
            let is_draft = waiting.as_ref().is_some_and(|w| w.was_draft);
            let title_seed = derive_title_seed(&text, &ready_attachments, 60);

            // Optimistically mark the thread as starting immediately on frame 0 so
            // `Working…` + shimmering `🧠 Thinking` appear with zero network latency!
            // Clone the pre-mutation shell so `launch_waiting_thread` sees whether the draft
            // already had an explicit title before we substitute the optimistic prompt seed.
            let thread_snapshot = self.threads.iter_mut().find(|t| t.id == thread_id).map(|thr| {
                let before = thr.clone();
                if is_draft
                    && !has_explicit_thread_title(&thr.title)
                    && let Some(ref seed) = title_seed
                {
                    thr.title = seed.clone();
                }
                thr.set_optimistic_runtime_status("starting");
                thr.updated_at = now_iso8601_utc();
                before
            });
            self.optimistic_running_threads
                .insert(thread_id.clone(), Instant::now());

            self.timelines
                .entry(thread_id.clone())
                .or_default()
                .push(Self::local_user_message(
                    msg_id.clone(),
                    text.clone(),
                    ready_attachments.clone(),
                ));

            let is_skill_reload = super::workspace_snapshots::is_skill_reload_command(&text);
            let draft = MessageDraft {
                composer: ComposerKind::Main,
                text: sent,
                attachments: ready_attachments,
                context_threads,
                fresh_context,
            };
            if self.bridge.is_some() {
                if let Some((launch, thr)) = waiting.zip(thread_snapshot) {
                    self.launch_waiting_thread(
                        thr,
                        launch,
                        msg_id,
                        draft,
                        title_seed,
                        model_selection.map(|m| *m),
                    );
                } else {
                    self.send_live(ClientCommand::SendMessage {
                        thread_id,
                        message_id: msg_id,
                        draft: Box::new(draft),
                        model_selection,
                        title_seed,
                        dispatch_mode: None,
                        target_run_id: None,
                    });
                }
            }
            if is_skill_reload {
                self.ensure_active_workspace_snapshot(true);
            }
        } else {
            let was_draft = self.clear_draft_thread_meta(&thread_id);
            if was_draft
                && let Some(pid) = self.active_thread().map(|t| t.project_id.clone())
            {
                let env = self.environment.environment_id.clone();
                self.remember_last_project(&env, &pid);
            }
            let reply_id = format!("local-a-{}", Uuid::new_v4());
            if self.active_thread().is_some_and(ThreadShell::is_busy) {
                self.steered_message_ids.insert(msg_id.clone());
            }
            let timeline = self.timelines.entry(thread_id.clone()).or_default();
            timeline.push(TimelineItem::UserMessage {
                id: msg_id.clone(),
                message_id: msg_id,
                text: text.clone(),
                attachments: ready_attachments.clone(),
                timestamp: "now".to_owned(),
                automation: None,
            });
            let reply_text = if text.is_empty() {
                format!("Queued {} attachment(s).", ready_attachments.len())
            } else {
                format!("Queued prompt:\n\n> {text}")
            };
            timeline.push(TimelineItem::AssistantMessage {
                id: reply_id.clone(),
                message_id: reply_id,
                text: reply_text,
                streaming: false,
                timestamp: "now".to_owned(),
                meta: None,
            });
            if let Some(thr) = self.active_thread_mut() {
                if was_draft
                    && !has_explicit_thread_title(&thr.title)
                    && let Some(seed) = derive_title_seed(&text, &ready_attachments, 60)
                {
                    thr.title = seed;
                }
                thr.item_count += 2;
                thr.updated_at = "just now".to_owned();
            }
        }
        true
    }

    pub fn stop_active_thread(&mut self) {
        self.disarm_esc_stop();
        if self.needs_server_to_send() {
            return;
        }
        if let Some(thread_id) = self.selected_thread.clone() {
            self.stop_thread_by_id(&thread_id);
        }
    }

    fn toggle_model_picker_for(&mut self, side_thread_id: Option<&str>) {
        self.model_picker_permissions_open = false;
        let closing = match side_thread_id {
            Some(tid) => {
                self.model_picker_open = false;
                self.side_chat_model_picker_thread.as_deref() == Some(tid)
            }
            None => {
                self.side_chat_model_picker_thread = None;
                self.model_picker_open
            }
        };
        if closing {
            self.model_picker_open = false;
            self.side_chat_model_picker_thread = None;
            self.model_picker_search.focused = false;
            if let Some(tid) = side_thread_id {
                if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
                    self.request_focus_master_new_work_input();
                } else if tid == super::PR_COMPOSER_MODEL_TARGET {
                    if let Some(view) = self.active_pr_view.as_mut() {
                        view.message_input.focused = true;
                    }
                    self.pending_focus_key = Some(super::PR_COMPOSER_INPUT_KEY.to_owned());
                } else if self.is_master_model_picker_target(tid) {
                    if self.is_master_surface_visible() {
                        self.master.input.focused = true;
                        self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
                    }
                } else {
                    self.pending_focus_key = Some(format!("side-chat-input/{tid}"));
                }
            } else {
                self.request_focus_composer();
            }
        } else {
            match side_thread_id {
                Some(tid) => self.side_chat_model_picker_thread = Some(tid.to_owned()),
                None => self.model_picker_open = true,
            }
            self.composer_stash_menu_open = false;
            let target_tid = side_thread_id
                .map(str::to_owned)
                .or_else(|| self.selected_thread.clone());
            self.init_model_picker_for_thread(target_tid.as_deref());
            self.model_picker_search.focused = true;
            self.pending_focus_key = Some(
                if side_thread_id.is_some() {
                    "sc-model-picker-search"
                } else {
                    "model-picker-search"
                }
                .to_owned(),
            );
        }
    }

    pub fn toggle_model_picker(&mut self) {
        self.toggle_model_picker_for(None);
    }

    pub fn toggle_side_chat_model_picker(&mut self, side_thread_id: &str) {
        self.toggle_model_picker_for(Some(side_thread_id));
    }

    pub fn close_model_picker(&mut self, tx: &mut rune::Tx) {
        self.model_picker_search.focused = false;
        self.model_picker_open = false;
        self.model_picker_permissions_open = false;
        if let Some(tid) = self.side_chat_model_picker_thread.take() {
            if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
                self.master_feed.new_work.input.focused = true;
                self.pending_focus_key = Some(super::MASTER_NEW_WORK_INPUT_KEY.to_owned());
            } else if tid == super::PR_COMPOSER_MODEL_TARGET {
                if let Some(view) = self.active_pr_view.as_mut() {
                    view.message_input.focused = true;
                }
                self.pending_focus_key = Some(super::PR_COMPOSER_INPUT_KEY.to_owned());
            } else if self.is_master_model_picker_target(&tid) {
                self.master.input.focused = true;
                if self.is_master_surface_visible() {
                    self.pending_focus_key = Some(super::MASTER_INPUT_KEY.to_owned());
                }
            } else {
                self.pending_focus_key = Some(format!("side-chat-input/{tid}"));
            }
        } else {
            self.request_focus_composer();
        }
        self.apply_pending_layout_effects(tx);
    }

    pub(super) fn init_model_picker_for_thread(&mut self, thread_id: Option<&str>) {
        self.model_picker_search = TextEdit::new("");
        self.model_picker_cursor = None;
        self.model_picker_show_legacy = false;
        let active_prov = match thread_id {
            Some(tid) if tid == super::MASTER_NEW_WORK_MODEL_TARGET => {
                Some(self.master_new_work_model_selection().provider_label().to_owned())
            }
            Some(tid) if tid == super::PR_COMPOSER_MODEL_TARGET => {
                Some(self.pr_composer_model_selection().provider_label().to_owned())
            }
            Some(tid) if tid == super::MASTER_MODEL_TARGET => {
                Some(self.master_model_selection().provider_label().to_owned())
            }
            Some(tid) => self
                .thread_by_id(tid)
                .map(|t| t.model_selection.provider_label().to_owned()),
            None => None,
        };
        let providers = self.providers_for_target(thread_id);
        if let Some(prov) = active_prov
            && providers.iter().any(|p| p.instance_id == prov)
        {
            self.model_picker_provider = prov;
        } else if !self.persisted.favorite_models.is_empty() {
            self.model_picker_provider = "favorites".to_owned();
        } else if let Some(first) = providers
            .iter()
            .filter(|p| p.is_usable() && !p.models.is_empty())
            .min_by_key(|p| p.health().cannot_run())
        {
            self.model_picker_provider = first.instance_id.clone();
        } else {
            self.model_picker_provider = "favorites".to_owned();
        }
    }

    pub fn model_favorite_key(instance_id: &str, slug: &str) -> String {
        format!("{instance_id}::{slug}")
    }

    pub fn is_model_favorite(&self, instance_id: &str, slug: &str) -> bool {
        let key = Self::model_favorite_key(instance_id, slug);
        self.persisted.favorite_models.iter().any(|k| k == &key)
    }

    pub fn toggle_model_favorite(&mut self, instance_id: &str, slug: &str) {
        let key = Self::model_favorite_key(instance_id, slug);
        if let Some(pos) = self.persisted.favorite_models.iter().position(|k| k == &key) {
            self.persisted.favorite_models.remove(pos);
        } else {
            self.persisted.favorite_models.push(key);
        }
        self.save_persisted();
    }

    pub fn model_option_descriptors_for_selection_in_env(
        &self,
        env_id: &str,
        selection: &ModelSelection,
    ) -> Vec<ProviderOptionDescriptor> {
        let env = super::master_feed::norm_env_id(env_id);
        let is_focused = super::master_feed::norm_env_id(&self.environment.environment_id) == env;
        let providers = self.providers_for_env(&env);
        let inst = selection.provider_label();
        let slug = selection.model.as_str();
        let Some(prov) = providers
            .iter()
            .find(|p| p.instance_id == inst || p.driver == inst)
        else {
            return Vec::new();
        };
        let Some(model) = prov.models.iter().find(|m| m.slug == slug) else {
            return Vec::new();
        };
        let Some(caps) = model.capabilities.as_ref() else {
            return Vec::new();
        };
        if !caps.option_descriptors.is_empty() {
            return caps.option_descriptors.clone();
        }
        if let Some(profile_id) = caps.option_profile_id.as_deref() {
            let profile = if is_focused {
                self.model_capability_profiles.get(profile_id)
            } else {
                self.other_servers
                    .get(&env)
                    .and_then(|o| o.live.model_capability_profiles.get(profile_id))
            };
            if let Some(profile) = profile {
                return profile.clone();
            }
        }
        Vec::new()
    }

    pub fn model_option_descriptors_for_selection(
        &self,
        selection: &ModelSelection,
    ) -> Vec<ProviderOptionDescriptor> {
        let focused = self.environment.environment_id.clone();
        self.model_option_descriptors_for_selection_in_env(&focused, selection)
    }

    pub fn model_option_descriptors_for_target(
        &self,
        target_tid: Option<&str>,
        thread: Option<&ThreadShell>,
    ) -> Vec<ProviderOptionDescriptor> {
        let Some(active) = thread else {
            return Vec::new();
        };
        if target_tid == Some(super::MASTER_NEW_WORK_MODEL_TARGET) {
            let env = self.master_new_work_env_id();
            return self.model_option_descriptors_for_selection_in_env(&env, &active.model_selection);
        }
        if target_tid == Some(super::PR_COMPOSER_MODEL_TARGET) {
            let env = self.active_pr_composer_env_id();
            return self.model_option_descriptors_for_selection_in_env(&env, &active.model_selection);
        }
        self.model_option_descriptors_for_selection(&active.model_selection)
    }

    pub fn model_option_descriptors_for_thread(
        &self,
        thread: Option<&ThreadShell>,
    ) -> Vec<ProviderOptionDescriptor> {
        let Some(active) = thread else {
            return Vec::new();
        };
        self.model_option_descriptors_for_selection(&active.model_selection)
    }

    pub fn active_model_option_descriptors(&self) -> Vec<ProviderOptionDescriptor> {
        self.model_option_descriptors_for_thread(self.active_thread())
    }

    fn sync_thread_model(&mut self, tid: &str, selection: ModelSelection) {
        self.remember_model_selection(&selection);
        self.send_live_for_thread(
            tid,
            ClientCommand::SetThreadModel {
                thread_id: tid.to_owned(),
                model_selection: selection,
            },
        );
    }

    pub fn set_thread_model_option_str(&mut self, tid: &str, option_id: &str, value: String) {
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            let mut sel = self.master_new_work_model_selection();
            sel.set_option_value(option_id, serde_json::Value::String(value));
            self.remember_model_selection(&sel);
            if let super::MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                d.model_selection = Some(sel);
            }
            self.master_feed.bump();
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            self.set_pr_composer_model_option_str(option_id, value);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            let mut sel = self.master_model_selection();
            sel.set_option_value(option_id, serde_json::Value::String(value));
            self.remember_model_selection(&sel);
            self.master.pending_model_selection = Some(sel);
            return;
        }
        let Some(selection) = self.thread_by_id_mut(tid).map(|thr| {
            thr.model_selection
                .set_option_value(option_id, serde_json::Value::String(value));
            thr.model_selection.clone()
        }) else {
            return;
        };
        self.sync_thread_model(tid, *selection);
    }

    pub fn set_active_model_option_str(&mut self, option_id: &str, value: String) {
        if let Some(tid) = self.selected_thread.clone() {
            self.set_thread_model_option_str(&tid, option_id, value);
        }
    }

    pub fn toggle_thread_model_option_bool(&mut self, tid: &str, option_id: &str, default_val: bool) {
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            let mut sel = self.master_new_work_model_selection();
            let cur = sel.option_bool(option_id).unwrap_or(default_val);
            sel.set_option_value(option_id, serde_json::Value::Bool(!cur));
            self.remember_model_selection(&sel);
            if let super::MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                d.model_selection = Some(sel);
            }
            self.master_feed.bump();
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            self.toggle_pr_composer_model_option_bool(option_id, default_val);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            let mut sel = self.master_model_selection();
            let cur = sel.option_bool(option_id).unwrap_or(default_val);
            sel.set_option_value(option_id, serde_json::Value::Bool(!cur));
            self.remember_model_selection(&sel);
            self.master.pending_model_selection = Some(sel);
            return;
        }
        let Some(selection) = self.thread_by_id_mut(tid).map(|thr| {
            let cur = thr
                .model_selection
                .option_bool(option_id)
                .unwrap_or(default_val);
            thr.model_selection
                .set_option_value(option_id, serde_json::Value::Bool(!cur));
            thr.model_selection.clone()
        }) else {
            return;
        };
        self.sync_thread_model(tid, *selection);
    }

    pub fn toggle_active_model_option_bool(&mut self, option_id: &str, default_val: bool) {
        if let Some(tid) = self.selected_thread.clone() {
            self.toggle_thread_model_option_bool(&tid, option_id, default_val);
        }
    }

    pub fn set_thread_model(&mut self, tid: &str, selection: ModelSelection) {
        self.model_picker_permissions_open = false;
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            let current_sel = self.master_new_work_model_selection();
            let resolved = self.resolve_sticky_model_selection(selection, Some(&current_sel));
            self.remember_model_selection(&resolved);
            if let super::MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                d.model_selection = Some(resolved);
            }
            self.ensure_master_new_work_workspace_snapshot(false);
            self.master_feed.bump();
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            self.set_pr_composer_model(selection);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            let current_sel = self.master_model_selection();
            let resolved = self.resolve_sticky_model_selection(selection, Some(&current_sel));
            self.remember_model_selection(&resolved);
            self.master.pending_model_selection = Some(resolved);
            return;
        }
        let current_busy_provider_switch = self.connection.is_live()
            && self.thread_by_id(tid).is_some_and(|thr| {
                thr.is_busy()
                    && !thr.model_selection.provider_label().is_empty()
                    && thr.model_selection.provider_label() != selection.provider_label()
            });
        if current_busy_provider_switch {
            self.set_error_banner(
                "Wait for the current turn to finish before switching providers.",
            );
            return;
        }
        let current_sel = self.thread_by_id(tid).map(|t| (*t.model_selection).clone());
        let resolved = self.resolve_sticky_model_selection(selection, current_sel.as_ref());
        if let Some(thr) = self.thread_by_id_mut(tid) {
            *thr.model_selection = resolved.clone();
        }
        self.sync_thread_model(tid, resolved);
        if self.selected_thread.as_deref() == Some(tid) {
            self.ensure_active_workspace_snapshot(false);
        }
    }

    pub fn set_active_model(&mut self, selection: ModelSelection) {
        if let Some(tid) = self.selected_thread.clone() {
            self.set_thread_model(&tid, selection);
        }
    }

    pub fn set_thread_runtime_mode(&mut self, tid: &str, mode: &str) {
        let next = mode.to_owned();
        self.model_picker_permissions_open = false;
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            self.set_new_thread_supervised(next == "approval-required");
            if let super::MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                d.runtime_mode = Some(next);
            }
            self.master_feed.bump();
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            self.set_pr_composer_runtime_mode(next);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            self.master.pending_runtime_mode = Some(next);
            return;
        }
        if let Some(thr) = self.thread_by_id_mut(tid) {
            thr.runtime_mode = next.clone();
        }
        self.send_live_for_thread(
            tid,
            ClientCommand::SetThreadRuntimeMode {
                thread_id: tid.to_owned(),
                runtime_mode: next,
            },
        );
    }

    pub fn set_runtime_mode(&mut self, mode: &str) {
        if let Some(tid) = self.selected_thread.clone() {
            self.set_thread_runtime_mode(&tid, mode);
        }
    }

    pub fn set_thread_interaction_mode(&mut self, tid: &str, mode: &str) {
        let next = mode.to_owned();
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            if let super::MasterComposerMode::NewWork(ref mut d) = self.master_feed.composer_mode {
                d.interaction_mode = Some(next);
            }
            self.master_feed.bump();
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            self.set_pr_composer_interaction_mode(next);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            self.master.pending_interaction_mode = next;
            return;
        }
        if let Some(thr) = self.thread_by_id_mut(tid) {
            thr.interaction_mode = next.clone();
        }
        self.send_live_for_thread(
            tid,
            ClientCommand::SetThreadInteractionMode {
                thread_id: tid.to_owned(),
                interaction_mode: next,
            },
        );
    }

    pub fn set_interaction_mode(&mut self, mode: &str) {
        if let Some(tid) = self.selected_thread.clone() {
            self.set_thread_interaction_mode(&tid, mode);
        }
    }

    pub fn toggle_thread_interaction_mode(&mut self, tid: &str) {
        if tid == super::MASTER_NEW_WORK_MODEL_TARGET {
            let next = if self.master_new_work_interaction_mode() == "plan" {
                "default"
            } else {
                "plan"
            };
            self.set_thread_interaction_mode(tid, next);
            return;
        }
        if tid == super::PR_COMPOSER_MODEL_TARGET {
            let next = if self.pr_composer_interaction_mode() == "plan" {
                "default"
            } else {
                "plan"
            };
            self.set_thread_interaction_mode(tid, next);
            return;
        }
        if tid == super::MASTER_MODEL_TARGET {
            let next = if self.master.pending_interaction_mode == "plan" {
                "default"
            } else {
                "plan"
            };
            self.set_thread_interaction_mode(tid, next);
            return;
        }
        let next = match self
            .thread_by_id(tid)
            .map(|t| t.interaction_mode.as_str())
            .unwrap_or("default")
        {
            "plan" => "default",
            _ => "plan",
        };
        self.set_thread_interaction_mode(tid, next);
    }

    pub fn toggle_interaction_mode(&mut self) {
        if let Some(tid) = self.selected_thread.clone() {
            self.toggle_thread_interaction_mode(&tid);
        }
    }

    pub fn active_pr_composer_env_id(&self) -> String {
        let raw = self
            .active_pr_view
            .as_ref()
            .and_then(|view| {
                if !view.message_new_thread {
                    let pr = crate::ui::pr_detail_view::view_entry(self, view);
                    if let Some(target) = crate::ui::pr_detail_view::message_thread(self, view, &pr)
                    {
                        return target.env_id;
                    }
                }
                view.environment_id.clone()
            })
            .filter(|e| !e.is_empty());
        let raw = raw.as_deref().unwrap_or(&self.environment.environment_id);
        super::master_feed::norm_env_id(raw)
    }

    fn pr_composer_route(&self) -> Option<(String, bool, Option<String>)> {
        let view = self.active_pr_view.as_ref()?;
        let target = (!view.message_new_thread)
            .then(|| {
                let pr = crate::ui::pr_detail_view::view_entry(self, view);
                crate::ui::pr_detail_view::message_thread(self, view, &pr)
            })
            .flatten();
        let target_env_opt = target
            .as_ref()
            .map(|t| t.env_id.as_deref())
            .unwrap_or(view.environment_id.as_deref());
        let raw_env = target_env_opt
            .filter(|e| !e.is_empty())
            .unwrap_or(&self.environment.environment_id);
        let env = super::master_feed::norm_env_id(raw_env);
        let is_focused = self.is_focused_env(target_env_opt);
        let existing = target.map(|t| t.thread.id.clone());
        Some((env, is_focused, existing))
    }

    pub(crate) fn active_pr_message_target_thread(&self) -> Option<ThreadShell> {
        let view = self.active_pr_view.as_ref()?;
        if view.message_new_thread {
            return None;
        }
        let pr = crate::ui::pr_detail_view::view_entry(self, view);
        crate::ui::pr_detail_view::message_thread(self, view, &pr).map(|t| t.thread.clone())
    }

    pub fn pr_composer_model_selection(&self) -> ModelSelection {
        if let Some(thr) = self.active_pr_message_target_thread()
            && !thr.model_selection.model.trim().is_empty()
        {
            return (*thr.model_selection).clone();
        }
        if let Some(sel) = self
            .active_pr_view
            .as_ref()
            .and_then(|v| v.message_model.as_ref())
            .filter(|m| !m.model.trim().is_empty())
        {
            return sel.clone();
        }
        let env = self.active_pr_composer_env_id();
        let proj = self.active_pr_view.as_ref().and_then(|view| {
            let pr = crate::ui::pr_detail_view::view_entry(self, view);
            let (pid, _, tracked) = self.resolved_pr_project_in_env(&env, &pr);
            tracked.then(|| {
                self.projects_for_env(view.environment_id.as_deref())
                    .iter()
                    .find(|p| p.id == pid)
                    .cloned()
            })?
        });
        self.preferred_new_thread_model_in_env(&env, proj.as_ref())
    }

    pub fn pr_composer_interaction_mode(&self) -> String {
        if let Some(thr) = self.active_pr_message_target_thread() {
            return thr.interaction_mode;
        }
        self.active_pr_view
            .as_ref()
            .and_then(|v| v.message_interaction_mode.as_deref())
            .filter(|m| !m.is_empty())
            .unwrap_or("default")
            .to_owned()
    }

    pub fn pr_composer_runtime_mode(&self) -> String {
        if let Some(thr) = self.active_pr_message_target_thread() {
            return thr.runtime_mode;
        }
        self.active_pr_view
            .as_ref()
            .and_then(|v| v.message_runtime_mode.as_deref())
            .filter(|m| !m.is_empty())
            .unwrap_or(self.new_thread_runtime_mode.as_str())
            .to_owned()
    }

    pub fn pr_composer_synthetic_shell(&self) -> ThreadShell {
        ThreadShell {
            id: super::PR_COMPOSER_MODEL_TARGET.to_owned(),
            title: "Pull request".to_owned(),
            model_selection: Box::new(self.pr_composer_model_selection()),
            runtime_mode: self.pr_composer_runtime_mode(),
            interaction_mode: self.pr_composer_interaction_mode(),
            ..ThreadShell::default()
        }
    }

    pub fn is_pr_composer_model_picker_open(&self) -> bool {
        self.side_chat_model_picker_thread.as_deref() == Some(super::PR_COMPOSER_MODEL_TARGET)
    }

    pub fn toggle_pr_composer_model_picker(&mut self) {
        self.toggle_side_chat_model_picker(super::PR_COMPOSER_MODEL_TARGET);
    }

    pub fn toggle_pr_composer_interaction_mode(&mut self) {
        self.toggle_thread_interaction_mode(super::PR_COMPOSER_MODEL_TARGET);
    }

    fn set_pr_composer_model(&mut self, selection: ModelSelection) {
        let Some((env, is_focused, existing)) = self.pr_composer_route() else {
            return;
        };
        if !self.env_can(if is_focused { None } else { Some(env.as_str()) }, "orchestration:operate")
        {
            return;
        }
        if let Some(existing_tid) = existing {
            if is_focused {
                self.set_thread_model(&existing_tid, selection);
                return;
            }
            let current = self.thread_in_env(&env, &existing_tid).cloned();
            if current.as_ref().is_some_and(|thr| {
                thr.is_busy()
                    && !thr.model_selection.provider_label().is_empty()
                    && thr.model_selection.provider_label() != selection.provider_label()
            }) {
                self.set_error_banner(
                    "Wait for the current turn to finish before switching providers.",
                );
                return;
            }
            let resolved = self.resolve_sticky_model_selection(
                selection,
                current.as_ref().map(|t| t.model_selection.as_ref()),
            );
            self.remember_model_selection(&resolved);
            if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(thr) = other
                    .threads
                    .iter_mut()
                    .chain(other.live.archived_threads.iter_mut())
                    .find(|t| t.id == existing_tid)
            {
                *thr.model_selection = resolved.clone();
            }
            let _ = self.send_to_env(
                &env,
                ClientCommand::SetThreadModel {
                    thread_id: existing_tid,
                    model_selection: resolved,
                },
            );
            return;
        }
        let current_sel = self.pr_composer_model_selection();
        let resolved = self.resolve_sticky_model_selection(selection, Some(&current_sel));
        self.remember_model_selection(&resolved);
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_model = Some(resolved);
        }
    }

    fn set_pr_composer_model_option_str(&mut self, option_id: &str, value: String) {
        let Some((env, is_focused, existing)) = self.pr_composer_route() else {
            return;
        };
        if !self.env_can(if is_focused { None } else { Some(env.as_str()) }, "orchestration:operate")
        {
            return;
        }
        if let Some(existing_tid) = existing {
            if is_focused {
                self.set_thread_model_option_str(&existing_tid, option_id, value);
                return;
            }
            let mut sel = self.pr_composer_model_selection();
            sel.set_option_value(option_id, serde_json::Value::String(value));
            self.remember_model_selection(&sel);
            if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(thr) = other
                    .threads
                    .iter_mut()
                    .chain(other.live.archived_threads.iter_mut())
                    .find(|t| t.id == existing_tid)
            {
                *thr.model_selection = sel.clone();
            }
            let _ = self.send_to_env(
                &env,
                ClientCommand::SetThreadModel {
                    thread_id: existing_tid,
                    model_selection: sel,
                },
            );
            return;
        }
        let mut sel = self.pr_composer_model_selection();
        sel.set_option_value(option_id, serde_json::Value::String(value));
        self.remember_model_selection(&sel);
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_model = Some(sel);
        }
    }

    fn toggle_pr_composer_model_option_bool(&mut self, option_id: &str, default_val: bool) {
        let Some((env, is_focused, existing)) = self.pr_composer_route() else {
            return;
        };
        if !self.env_can(if is_focused { None } else { Some(env.as_str()) }, "orchestration:operate")
        {
            return;
        }
        if let Some(existing_tid) = existing {
            if is_focused {
                self.toggle_thread_model_option_bool(&existing_tid, option_id, default_val);
                return;
            }
            let mut sel = self.pr_composer_model_selection();
            let cur = sel.option_bool(option_id).unwrap_or(default_val);
            sel.set_option_value(option_id, serde_json::Value::Bool(!cur));
            self.remember_model_selection(&sel);
            if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(thr) = other
                    .threads
                    .iter_mut()
                    .chain(other.live.archived_threads.iter_mut())
                    .find(|t| t.id == existing_tid)
            {
                *thr.model_selection = sel.clone();
            }
            let _ = self.send_to_env(
                &env,
                ClientCommand::SetThreadModel {
                    thread_id: existing_tid,
                    model_selection: sel,
                },
            );
            return;
        }
        let mut sel = self.pr_composer_model_selection();
        let cur = sel.option_bool(option_id).unwrap_or(default_val);
        sel.set_option_value(option_id, serde_json::Value::Bool(!cur));
        self.remember_model_selection(&sel);
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_model = Some(sel);
        }
    }

    fn set_pr_composer_runtime_mode(&mut self, next: String) {
        let Some((env, is_focused, existing)) = self.pr_composer_route() else {
            return;
        };
        if !self.env_can(if is_focused { None } else { Some(env.as_str()) }, "orchestration:operate")
        {
            return;
        }
        if let Some(existing_tid) = existing {
            if is_focused {
                self.set_thread_runtime_mode(&existing_tid, &next);
                return;
            }
            if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(thr) = other
                    .threads
                    .iter_mut()
                    .chain(other.live.archived_threads.iter_mut())
                    .find(|t| t.id == existing_tid)
            {
                thr.runtime_mode = next.clone();
            }
            let _ = self.send_to_env(
                &env,
                ClientCommand::SetThreadRuntimeMode {
                    thread_id: existing_tid,
                    runtime_mode: next,
                },
            );
            return;
        }
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_runtime_mode = Some(next);
        }
    }

    fn set_pr_composer_interaction_mode(&mut self, next: String) {
        let Some((env, is_focused, existing)) = self.pr_composer_route() else {
            return;
        };
        if !self.env_can(if is_focused { None } else { Some(env.as_str()) }, "orchestration:operate")
        {
            return;
        }
        if let Some(existing_tid) = existing {
            if is_focused {
                self.set_thread_interaction_mode(&existing_tid, &next);
                return;
            }
            if let Some(other) = self.other_servers.get_mut_pub(&env)
                && let Some(thr) = other
                    .threads
                    .iter_mut()
                    .chain(other.live.archived_threads.iter_mut())
                    .find(|t| t.id == existing_tid)
            {
                thr.interaction_mode = next.clone();
            }
            let _ = self.send_to_env(
                &env,
                ClientCommand::SetThreadInteractionMode {
                    thread_id: existing_tid,
                    interaction_mode: next,
                },
            );
            return;
        }
        if let Some(view) = self.active_pr_view.as_mut() {
            view.message_interaction_mode = Some(next);
        }
    }
}

#![forbid(unsafe_code)]

//! What a command printed and what an edit changed, which the server sends only for rows that are
//! open. Commands that still run send more until their row closes.
//!
//! They are kept here rather than on the timeline's items, which every update of the thread
//! replaces.

use std::borrow::Cow;
use std::collections::VecDeque;

use super::AppState;
use super::types::{contains_ignore_ascii_case, thread_find_item_match};
use crate::client::ClientCommand;
use crate::protocol::{CommandLog, CommandOutputFrame, TimelineItem, TurnItemDetail};

/// The same bound as the server's, which it applies to all but the pieces it adds.
const MAX_LIVE_OUTPUT: usize = 64 * 1024;
/// Closed rows whose detail is kept, so that opening one again shows it at once.
const MAX_CLOSED: usize = 128;
/// Byte budget across closed item details (output + diff + old + new).
const MAX_CLOSED_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DetailStatus {
    /// An edit that nobody scrolled to yet.
    #[default]
    Unasked,
    Loading,
    /// The command runs, and more may come.
    Live,
    Loaded,
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub struct ItemDetail {
    /// The thread that has the item, which for a fork is the one it came from.
    thread_id: String,
    is_command: bool,
    /// How many rows show it: one thread can be open in two windows.
    rows: usize,
    /// The Diff panel shows it, in a workspace without a repository to ask.
    in_diff: bool,
    pub status: DetailStatus,
    pub output: String,
    /// The start of the output is gone.
    pub truncated: bool,
    pub log: CommandLog,
    pub diff: Option<String>,
    pub old: Option<String>,
    pub new: Option<String>,
    /// Goes up with every change, so that a row can tell without reading all of it.
    pub revision: u64,
}

impl ItemDetail {
    fn is_shown(&self) -> bool {
        self.rows > 0 || self.in_diff
    }

    fn byte_size(&self) -> usize {
        self.output.len()
            + self.diff.as_ref().map_or(0, String::len)
            + self.old.as_ref().map_or(0, String::len)
            + self.new.as_ref().map_or(0, String::len)
    }
}

#[derive(Default)]
pub struct ItemDetails {
    by_item: crate::tracked::TrackedMap<String, ItemDetail>,
    order: VecDeque<String>,
    /// Last known `(shown_preview_lines, has_more)` per diff item, retained across payload
    /// eviction so scrolling back to an evicted `FileChange` reserves its exact card height.
    preview_shapes: std::collections::HashMap<String, (u16, bool)>,
    preview_shape_order: VecDeque<String>,
}

const MAX_PREVIEW_SHAPES: usize = 2048;

impl ItemDetails {
    pub fn get(&self, item_id: &str) -> Option<&ItemDetail> {
        self.by_item.get(item_id)
    }

    pub fn diff_preview_shape(&self, item_id: &str) -> Option<(usize, bool)> {
        self.preview_shapes
            .get(item_id)
            .map(|&(lines, more)| (usize::from(lines), more))
    }

    fn record_preview_shape(&mut self, item_id: &str, lines: usize, has_more: bool) {
        let clamped = u16::try_from(lines).unwrap_or(u16::MAX);
        if self.preview_shapes.insert(item_id.to_owned(), (clamped, has_more)).is_none() {
            self.preview_shape_order.push_back(item_id.to_owned());
            while self.preview_shapes.len() > MAX_PREVIEW_SHAPES {
                if let Some(evict) = self.preview_shape_order.pop_front() {
                    self.preview_shapes.remove(&evict);
                } else {
                    break;
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_item.is_empty()
    }

    pub(super) fn clear_in_diff(&mut self) {
        for detail in self.by_item.values_mut() {
            detail.in_diff = false;
        }
    }

    pub(super) fn forget_thread(&mut self, thread_id: &str) {
        let removed_ids: Vec<String> = self
            .by_item
            .iter()
            .filter(|(_, detail)| detail.thread_id == thread_id)
            .map(|(id, _)| id.clone())
            .collect();
        self.by_item.retain(|_, detail| detail.thread_id != thread_id);
        self.order.retain(|id| self.by_item.contains_key(id));
        for id in &removed_ids {
            self.preview_shapes.remove(id);
        }
        if !removed_ids.is_empty() {
            self.preview_shape_order
                .retain(|id| self.preview_shapes.contains_key(id));
        }
    }

    pub(super) fn prune_closed(&mut self, max_closed: usize, max_closed_bytes: usize) {
        let mut closed_count = 0usize;
        let mut closed_bytes = 0usize;
        for detail in self.by_item.values() {
            if !detail.is_shown() {
                closed_count += 1;
                closed_bytes = closed_bytes.saturating_add(detail.byte_size());
            }
        }
        if closed_count <= max_closed && closed_bytes <= max_closed_bytes {
            return;
        }
        let mut idx = 0;
        while (closed_count > max_closed || closed_bytes > max_closed_bytes)
            && idx < self.order.len()
        {
            let id = &self.order[idx];
            let can_evict = self
                .by_item
                .get(id)
                .is_some_and(|detail| !detail.is_shown());
            if !can_evict {
                idx += 1;
                continue;
            }
            if let Some(evict) = self.order.remove(idx)
                && let Some(removed) = self.by_item.remove(&evict)
            {
                closed_count = closed_count.saturating_sub(1);
                closed_bytes = closed_bytes.saturating_sub(removed.byte_size());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_item.len()
    }
}

impl AppState {
    pub(super) fn forget_item_details(&mut self) {
        self.item_details.by_item.clear();
        self.item_details.order.clear();
        self.item_details.preview_shapes.clear();
        self.item_details.preview_shape_order.clear();
    }

    fn item_detail_entry(&mut self, item_id: &str, thread_id: &str) -> &mut ItemDetail {
        self.item_details.prune_closed(MAX_CLOSED, MAX_CLOSED_BYTES);
        self.item_details.order.retain(|id| id != item_id);
        self.item_details.order.push_back(item_id.to_owned());
        let detail = self.item_details.by_item.entry(item_id.to_owned()).or_default();
        detail.thread_id = thread_id.to_owned();
        detail
    }

    /// Asks the server for what is missing.
    fn load_item_detail(&mut self, item_id: &str) {
        let streams = self.streams_command_output();
        let Some(detail) = self.item_details.by_item.get_mut(item_id) else {
            return;
        };
        detail.status = DetailStatus::Loading;
        detail.revision += 1;
        let (thread_id, item_id) = (detail.thread_id.clone(), item_id.to_owned());
        let watch = streams && detail.is_command;
        self.send_live(if watch {
            ClientCommand::WatchCommandOutput { thread_id, item_id }
        } else {
            ClientCommand::LoadTurnItem { thread_id, item_id }
        });
    }

    fn streams_command_output(&self) -> bool {
        self.environment.capabilities.command_output_streaming == Some(true)
    }

    /// A row that shows what the command printed was added.
    pub fn show_command_output(&mut self, item_id: &str, thread_id: &str) {
        let streams = self.streams_command_output();
        let detail = self.item_detail_entry(item_id, thread_id);
        detail.is_command = true;
        detail.rows += 1;
        let on_its_way = match detail.status {
            DetailStatus::Loaded => true,
            // Hiding the last row ended the stream, but not a request.
            DetailStatus::Loading => !streams,
            _ => false,
        };
        if detail.rows == 1 && !on_its_way {
            self.load_item_detail(item_id);
        }
    }

    pub fn hide_command_output(&mut self, item_id: &str) {
        self.remove_detail_row(item_id);
        if self.streams_command_output()
            && self
                .item_details
                .get(item_id)
                .is_some_and(|detail| detail.rows == 0 && detail.status != DetailStatus::Loaded)
        {
            self.send_live(ClientCommand::UnwatchCommandOutput { item_id: item_id.to_owned() });
        }
    }

    /// A row that shows what the edit changed was added, maybe far from what is on screen.
    pub fn add_file_change_row(&mut self, item_id: &str, thread_id: &str) {
        self.item_detail_entry(item_id, thread_id).rows += 1;
    }

    pub fn remove_detail_row(&mut self, item_id: &str) {
        if let Some(detail) = self.item_details.by_item.get_mut(item_id) {
            detail.rows = detail.rows.saturating_sub(1);
        }
    }

    /// The edit came on screen.
    pub fn show_file_change(&mut self, item_id: &str) {
        if self.item_details.get(item_id).is_some_and(|d| d.status == DetailStatus::Unasked) {
            self.load_item_detail(item_id);
        }
    }

    /// Without a repository, the Diff panel has only what the edits say they changed.
    pub(super) fn load_changes_for_diff(&mut self, edits: Vec<(String, String)>) {
        self.item_details.clear_in_diff();
        for (item_id, thread_id) in edits {
            let detail = self.item_detail_entry(&item_id, &thread_id);
            detail.in_diff = true;
            if detail.status == DetailStatus::Unasked {
                self.load_item_detail(&item_id);
            }
        }
    }

    pub fn retry_item_detail(&mut self, item_id: &str) {
        self.load_item_detail(item_id);
    }

    /// Asks again for what the lost connection had not answered.
    pub(super) fn reload_item_details(&mut self) {
        let mut lost: Vec<String> = self
            .item_details
            .by_item
            .iter()
            .filter(|(_, detail)| {
                detail.is_shown()
                    && !matches!(detail.status, DetailStatus::Loaded | DetailStatus::Unasked)
            })
            .map(|(item_id, _)| item_id.clone())
            .collect();
        lost.sort();
        for item_id in lost {
            self.load_item_detail(&item_id);
        }
    }

    pub(super) fn command_output_arrived(&mut self, item_id: &str, frame: CommandOutputFrame) {
        let Some(detail) = self.item_details.by_item.get_mut(item_id) else {
            return;
        };
        if frame.replace {
            detail.output = frame.text;
            detail.truncated = frame.truncated;
        } else {
            detail.output.push_str(&frame.text);
            detail.truncated |= frame.truncated;
            if detail.output.len() > MAX_LIVE_OUTPUT {
                let from = detail.output.len() - MAX_LIVE_OUTPUT;
                // Whole lines, so that no escape sequence is cut in two.
                let cut = detail.output.as_bytes()[from..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(from, |line| from + line + 1);
                let cut = detail.output.ceil_char_boundary(cut);
                detail.output.drain(..cut);
                if detail.output.capacity() > MAX_LIVE_OUTPUT * 2 {
                    detail.output.shrink_to(MAX_LIVE_OUTPUT);
                }
                detail.truncated = true;
            }
        }
        detail.log = frame.log;
        detail.status = if frame.running { DetailStatus::Live } else { DetailStatus::Loaded };
        detail.revision += 1;
    }

    pub(super) fn item_detail_failed(&mut self, item_id: &str, error: String) {
        if let Some(detail) = self.item_details.by_item.get_mut(item_id) {
            detail.status = DetailStatus::Failed(error);
            detail.revision += 1;
        }
    }

    pub(super) fn turn_item_loaded(
        &mut self,
        item_id: &str,
        result: Result<Option<TurnItemDetail>, String>,
    ) {
        let Some(detail) = self.item_details.by_item.get_mut(item_id) else {
            return;
        };
        detail.revision += 1;
        let mut recorded_shape: Option<(usize, bool)> = None;
        match result {
            Ok(Some(loaded)) => {
                detail.status =
                    if loaded.running { DetailStatus::Live } else { DetailStatus::Loaded };
                detail.output = loaded.output.unwrap_or_default();
                detail.log = loaded.log;
                detail.diff = loaded.diff;
                detail.old = loaded.old;
                detail.new = loaded.new;
                if detail.diff.is_some() || detail.old.is_some() || detail.new.is_some() {
                    recorded_shape = Some(crate::ui::timeline::diff_preview_shape(
                        detail.old.as_deref(),
                        detail.new.as_deref(),
                        detail.diff.as_deref(),
                    ));
                }
            }
            Ok(None) => {
                detail.status =
                    DetailStatus::Failed("The server no longer has this.".to_owned());
            }
            Err(error) => detail.status = DetailStatus::Failed(error),
        }
        let in_diff = detail.in_diff;
        if let Some((lines, has_more)) = recorded_shape {
            self.item_details.record_preview_shape(item_id, lines, has_more);
        }
        self.item_details.prune_closed(MAX_CLOSED, MAX_CLOSED_BYTES);
        if in_diff {
            self.mark_diff_dirty();
        }
    }

    /// A server that can't send output as it comes has all of it once the command is over.
    pub(super) fn command_ended(&mut self, item_id: &str) {
        if !self.streams_command_output()
            && self
                .item_details
                .get(item_id)
                .is_some_and(|detail| detail.rows > 0 && detail.status == DetailStatus::Live)
        {
            self.load_item_detail(item_id);
        }
    }

    /// What the command printed, as far as r3 has it.
    pub fn command_output_of<'a>(&'a self, item: &'a TimelineItem) -> Option<&'a str> {
        let TimelineItem::CommandExecution(cmd) = item else {
            return None;
        };
        cmd.output
            .as_deref()
            .or_else(|| self.item_details.get(&cmd.id).map(|detail| detail.output.as_str()))
            .filter(|output| !output.trim().is_empty())
    }

    /// Looks up a command's output by timeline item id on demand (avoiding cloning large outputs
    /// into button closures during view build).
    pub fn command_output_by_id(&self, item_id: &str) -> Option<&str> {
        fn inline_in<'a>(items: &'a [TimelineItem], item_id: &str) -> Option<&'a str> {
            items.iter().rev().find_map(|item| match item {
                TimelineItem::CommandExecution(cmd) if cmd.id == item_id => {
                    cmd.output.as_deref().filter(|o| !o.trim().is_empty())
                }
                _ => None,
            })
        }
        inline_in(self.active_timeline(), item_id)
            .or_else(|| {
                self.item_details
                    .get(item_id)
                    .map(|detail| detail.output.as_str())
                    .filter(|o| !o.trim().is_empty())
            })
            .or_else(|| self.timelines.values().find_map(|items| inline_in(items, item_id)))
    }

    /// What the edit changed, as a patch, or as the text before and after.
    pub fn file_change_of<'a>(&'a self, item: &'a TimelineItem) -> FileChangeText<'a> {
        let TimelineItem::FileChange(fc) = item else {
            return FileChangeText::default();
        };
        let detail = self.item_details.get(&fc.id);
        FileChangeText {
            patch: fc.diff_str.as_deref().or_else(|| detail?.diff.as_deref()),
            old: fc.old_str.as_deref().or_else(|| detail?.old.as_deref()),
            new: fc.new_str.as_deref().or_else(|| detail?.new.as_deref()),
        }
    }

    /// The role and text of a timeline item that contains `needle_lower`, with what was loaded
    /// for it.
    pub fn find_in_item<'a>(
        &'a self,
        item: &'a TimelineItem,
        needle_lower: &str,
    ) -> Option<(&'static str, Cow<'a, str>)> {
        thread_find_item_match(item, needle_lower).or_else(|| {
            let (role, text) = match item {
                TimelineItem::UserMessage {
                    automation: Some(auto),
                    ..
                } => {
                    let title = auto
                        .scheduled_task_id
                        .as_deref()
                        .and_then(|tid| self.scheduled_task_title(tid))?;
                    ("Automation", title)
                }
                TimelineItem::CommandExecution(_) => ("Command", self.command_output_of(item)?),
                TimelineItem::FileChange(_) => ("File", self.file_change_of(item).patch?),
                _ => return None,
            };
            contains_ignore_ascii_case(text, needle_lower).then_some((role, Cow::Borrowed(text)))
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileChangeText<'a> {
    pub patch: Option<&'a str>,
    pub old: Option<&'a str>,
    pub new: Option<&'a str>,
}

impl FileChangeText<'_> {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

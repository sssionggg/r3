#![forbid(unsafe_code)]

//! Comments on lines of the open thread's diff, which go to the agent with the next message.

use rune::{TextEdit, Tx};
use rune_kit::diff::{Annotation, FileDiff, Line, LineKind, LineRange, LineRef, Side};
use uuid::Uuid;

use super::customize::request_in;
use super::{AppState, DiffLoad};
use crate::protocol::{DiffScope, LineNote, with_line_notes};

/// The field under the line of the diff that takes a comment on it.
pub const DIFF_NOTE_FIELD: &str = "diff-note-input";

/// The comment that is being written.
pub struct DiffNote {
    /// The comment as it was, or without words when it is new.
    pub note: LineNote,
    pub body: TextEdit,
}

impl DiffNote {
    fn written(&self) -> Option<LineNote> {
        let text = self.body.text.trim();
        (!text.is_empty()).then(|| LineNote { text: text.to_owned(), ..self.note.clone() })
    }
}

/// What comments on `scope` call it. The same names as in the official client.
fn section_id(scope: &DiffScope) -> String {
    match scope {
        DiffScope::All => "branch".to_owned(),
        DiffScope::Uncommitted => "unstaged".to_owned(),
        DiffScope::Commit(sha) => format!("commit:{sha}"),
        DiffScope::Turn(n) => format!("turn:{n}"),
    }
}

fn section_scope(id: &str) -> Option<DiffScope> {
    Some(match id {
        "branch" => DiffScope::All,
        "unstaged" => DiffScope::Uncommitted,
        _ => match id.split_once(':')? {
            ("commit", sha) => DiffScope::Commit(sha.to_owned()),
            ("turn", n) => DiffScope::Turn(n.parse().ok()?),
            _ => return None,
        },
    })
}

fn marker(kind: LineKind) -> char {
    match kind {
        LineKind::Added => '+',
        LineKind::Removed => '-',
        LineKind::Context => ' ',
    }
}

fn lines_of(file: &FileDiff) -> impl Iterator<Item = &Line> {
    file.hunks.iter().flat_map(|h| &h.lines)
}

fn index_of(file: &FileDiff, at: LineRef) -> Option<usize> {
    lines_of(file).position(|l| l.number(at.side) == Some(at.line))
}

/// The lines `first..=last` of what the diff shows of `file`, as a patch of their own.
fn excerpt(file: &FileDiff, first: usize, last: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    for hunk in &file.hunks {
        let (mut old, mut new) = (hunk.first(Side::Old), hunk.first(Side::New));
        let mut start = None;
        let (mut olds, mut news) = (0, 0);
        let mut lines = Vec::new();
        for line in &hunk.lines {
            if (first..=last).contains(&index) {
                start.get_or_insert((old, new));
                olds += u32::from(line.old.is_some());
                news += u32::from(line.new.is_some());
                lines.push(format!("{}{}", marker(line.kind), line.text));
            }
            old += u32::from(line.old.is_some());
            new += u32::from(line.new.is_some());
            index += 1;
        }
        if let Some((old, new)) = start {
            // A side without lines names the one before, as patches do.
            let from = |at: u32, count: u32| if count == 0 { at.saturating_sub(1) } else { at };
            out.push(format!("@@ -{},{olds} +{},{news} @@", from(old, olds), from(new, news)));
            out.append(&mut lines);
        }
    }
    out.join("\n")
}

/// `12`, or `+12 to +15` when every line was added.
fn range_label(file: &FileDiff, first: usize, last: usize) -> String {
    let picked: Vec<&Line> = lines_of(file).skip(first).take(last + 1 - first).collect();
    let number = |line: &Line| line.new.or(line.old);
    let (Some(a), Some(b)) = (picked.first(), picked.last()) else {
        return "line".to_owned();
    };
    let same = picked.iter().all(|l| l.kind == a.kind) && a.kind != LineKind::Context;
    let mark = if same { marker(a.kind).to_string() } else { String::new() };
    match (number(a), number(b)) {
        (Some(from), Some(to)) if from == to => format!("{mark}{from}"),
        (Some(from), Some(to)) if from < to => format!("{mark}{from} to {mark}{to}"),
        _ if picked.len() == 1 => "line".to_owned(),
        _ => format!("{} lines", picked.len()),
    }
}

/// Where the lines that `note` quotes are in `file` now: the copy nearest to where they were.
fn find_quoted(file: &FileDiff, note: &LineNote) -> Option<(usize, usize)> {
    let quoted: Vec<&str> = note.diff.split('\n').filter(|l| !l.starts_with("@@")).collect();
    let lines: Vec<&Line> = lines_of(file).collect();
    if quoted.is_empty() || quoted.len() > lines.len() {
        return None;
    }
    let says = |line: &Line, quote: &str| {
        quote.strip_prefix(marker(line.kind)).is_some_and(|text| text == line.text)
    };
    (0..=lines.len() - quoted.len())
        .filter(|at| lines[*at..].iter().zip(&quoted).all(|(line, quote)| says(line, quote)))
        .min_by_key(|at| at.abs_diff(note.start_index))
        .map(|at| (at, at + quoted.len() - 1))
}

impl AppState {
    /// Whether comments on the diff have a message to go with.
    pub fn can_note_lines(&self) -> bool {
        self.selected_thread.is_some() && self.can("orchestration:operate")
    }

    /// Opens a comment on lines of the diff, or the one that is on them already.
    pub fn start_diff_note(&mut self, range: LineRange) {
        if !self.can_note_lines() {
            return;
        }
        let Some(file) = self.diff_state.files().get(range.file) else {
            return;
        };
        let (Some(a), Some(b)) = (index_of(file, range.start), index_of(file, range.end)) else {
            return;
        };
        let (start_index, end_index) = (a.min(b), a.max(b));
        let note = LineNote {
            id: Uuid::new_v4().to_string(),
            section_id: section_id(&self.diff_scope),
            section_title: self.diff_scope.title(),
            file_path: file.path().to_owned(),
            start_index,
            end_index,
            range_label: range_label(file, start_index, end_index),
            text: String::new(),
            diff: excerpt(file, start_index, end_index),
            fence_language: "diff".to_owned(),
        };
        self.close_diff_note();
        let same = |n: &&LineNote| {
            (&n.section_id, &n.file_path, &n.diff) == (&note.section_id, &note.file_path, &note.diff)
                && n.start_index == note.start_index
        };
        let known = self.composer_line_notes.iter().find(same).cloned();
        self.write_diff_note(known.unwrap_or(note));
    }

    pub fn edit_line_note(&mut self, id: &str) {
        self.close_diff_note();
        if let Some(note) = self.composer_line_notes.iter().find(|n| n.id == id).cloned() {
            self.write_diff_note(note);
        }
    }

    fn write_diff_note(&mut self, note: LineNote) {
        self.diff_note = Some(DiffNote { body: TextEdit::new(note.text.clone()), note });
        self.place_line_notes();
        self.pending_focus_key = Some(DIFF_NOTE_FIELD.to_owned());
    }

    pub(super) fn is_typing_diff_note(&self) -> bool {
        self.diff_note.as_ref().is_some_and(|open| open.body.focused)
    }

    pub fn is_writing_diff_note(&self, id: &str) -> bool {
        self.diff_note.as_ref().is_some_and(|open| open.note.id == id)
    }

    /// The text of the comment that is being written.
    pub fn diff_note_body(&mut self) -> &mut TextEdit {
        match &mut self.diff_note {
            Some(open) => &mut open.body,
            None => &mut self.no_diff_note,
        }
    }

    /// Closes the comment being written. What it says goes with the next message.
    pub fn close_diff_note(&mut self) {
        let Some(open) = self.diff_note.take() else {
            return;
        };
        self.composer_line_notes = self.line_notes_with(&open);
        self.diff_state.set_selection(None);
        self.place_line_notes();
    }

    fn line_notes_with(&self, open: &DiffNote) -> Vec<LineNote> {
        let mut notes = self.composer_line_notes.clone();
        let at = notes.iter().position(|n| n.id == open.note.id);
        match (at, open.written()) {
            (Some(at), Some(note)) => notes[at] = note,
            (Some(at), None) => drop(notes.remove(at)),
            (None, Some(note)) => notes.push(note),
            (None, None) => {}
        }
        notes
    }

    /// The comments to keep if r3 quits now, with the one that is still being written.
    pub(super) fn line_notes_to_keep(&self) -> Vec<LineNote> {
        match &self.diff_note {
            Some(open) => self.line_notes_with(open),
            None => self.composer_line_notes.clone(),
        }
    }

    pub fn remove_line_note(&mut self, id: &str) {
        if self.is_writing_diff_note(id) {
            self.diff_note = None;
        }
        self.composer_line_notes.retain(|n| n.id != id);
        self.diff_state.set_selection(None);
        self.place_line_notes();
    }

    /// Puts the comments on what the diff shows under their lines.
    pub(super) fn place_line_notes(&mut self) {
        let section = section_id(&self.diff_scope);
        let files = self.diff_state.files();
        let mut placed = Vec::new();
        let mut open_in = None;
        let written = self.composer_line_notes.iter().filter(|n| !self.is_writing_diff_note(&n.id));
        let open = self.diff_note.iter().map(|open| &open.note);
        for note in written.chain(open).filter(|n| n.section_id == section) {
            let Some(file) = files.iter().position(|f| f.path() == note.file_path) else {
                continue;
            };
            let Some((_, last)) = find_quoted(&files[file], note) else {
                continue;
            };
            let Some(line) = lines_of(&files[file]).nth(last) else {
                continue;
            };
            let at = match (line.new, line.old) {
                (Some(n), _) => LineRef::new(Side::New, n),
                (None, Some(n)) => LineRef::new(Side::Old, n),
                (None, None) => continue,
            };
            if self.is_writing_diff_note(&note.id) {
                open_in = Some(file);
            }
            placed.push(Annotation::new(file, at, note.id.clone()));
        }
        if self.diff_state.annotations() != placed {
            self.diff_state.set_annotations(placed);
        }
        if let Some(file) = open_in {
            self.diff_state.set_collapsed(file, false);
        }
    }

    /// Whether the lines `id` is about are on screen in the diff, for it to be written there.
    fn is_line_note_placed(&self, id: &str) -> bool {
        self.diff_state.annotations().iter().any(|a| a.id == id)
    }

    /// Follows the comments to where their lines are in a diff that was just read.
    pub(super) fn follow_line_notes(&mut self) {
        self.place_line_notes();
        let gone = self
            .diff_note
            .as_ref()
            .is_some_and(|open| !self.is_line_note_placed(&open.note.id));
        if gone {
            let blank = self.diff_note.as_ref().is_some_and(|open| open.written().is_none());
            self.close_diff_note();
            if !blank {
                self.set_notice_banner(
                    "The lines you were commenting on changed. Your comment stays with your message.",
                );
            }
        }
    }

    /// Shows the lines a comment is about, reading the changes they are in if need be.
    pub fn show_line_note(&mut self, id: &str, tx: &mut Tx) {
        let Some(note) = self.composer_line_notes.iter().find(|n| n.id == id).cloned() else {
            return;
        };
        let scope = section_scope(&note.section_id).unwrap_or_default();
        self.select_diff_scope(scope);
        self.open_right_panel_diff();
        self.pending_diff_note = Some(note.id);
        self.apply_pending_layout_effects(tx);
    }

    /// Goes to the comment that was asked for, once its changes are here.
    pub(super) fn scroll_to_pending_note(&mut self, tx: &mut Tx) -> bool {
        if matches!(self.diff_load, DiffLoad::Loading { .. }) && self.active_diff_patch().is_none() {
            return false;
        }
        let Some(id) = self.pending_diff_note.take() else {
            return false;
        };
        let place = self.diff_state.annotations().iter().find(|a| a.id == id).map(|a| (a.file, a.at));
        if let Some((file, at)) = place {
            self.diff_state.set_collapsed(file, false);
            self.diff_state.scroll_to_line(file, at, tx);
            return true;
        }
        if let Some(note) = self.composer_line_notes.iter().find(|n| n.id == id) {
            let label = note.label();
            self.set_notice_banner(format!("{label} has changed since you commented on it."));
        }
        true
    }

    /// The message to send: what the user typed, with everything attached to it that travels in
    /// the text. Takes those from the composer.
    pub(super) fn take_message_text(&mut self, typed: &str) -> String {
        self.close_diff_note();
        let citations = std::mem::take(&mut self.composer_citations);
        let notes = std::mem::take(&mut self.composer_line_notes);
        if notes.is_empty() {
            return Self::compose_message_with_citations(typed, &citations);
        }
        self.place_line_notes();
        // A command only counts at the start.
        if let Some(request) = request_in(typed) {
            let text = Self::compose_message_with_citations(request, &citations);
            return format!("/ui {}", with_line_notes(&notes, &text));
        }
        with_line_notes(&notes, &Self::compose_message_with_citations(typed, &citations))
    }
}

/// Gives comments that come out of a message's text a name again.
pub(super) fn named(notes: Vec<LineNote>) -> Vec<LineNote> {
    notes.into_iter().map(|n| LineNote { id: Uuid::new_v4().to_string(), ..n }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune_kit::diff::parse;

    const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n\
        @@ -10,4 +10,5 @@ fn main() {\n one\n-two\n+TWO\n+more\n three\n four\n\
        @@ -40,1 +41,2 @@\n end\n+last\n";

    fn note(file: &FileDiff, first: usize, last: usize) -> LineNote {
        LineNote {
            start_index: first,
            end_index: last,
            diff: excerpt(file, first, last),
            ..LineNote::default()
        }
    }

    #[test]
    fn quoted_lines_are_a_patch_with_the_right_numbers() {
        let file = &parse(PATCH)[0];
        assert_eq!(excerpt(file, 1, 3), "@@ -11,1 +11,2 @@\n-two\n+TWO\n+more");
        assert_eq!(excerpt(file, 3, 3), "@@ -11,0 +12,1 @@\n+more");
        assert_eq!(excerpt(file, 5, 6), "@@ -13,1 +14,1 @@\n four\n@@ -40,1 +41,1 @@\n end");
        assert_eq!(range_label(file, 2, 3), "+11 to +12");
        assert_eq!(range_label(file, 1, 1), "-11");
        assert_eq!(range_label(file, 0, 4), "10 to 13");
    }

    #[test]
    fn a_comment_follows_its_lines_and_never_ends_up_on_others() {
        let before = &parse(PATCH)[0];
        let moved = PATCH.replace(" one\n", " one\n+zero\n");
        let after = &parse(&moved)[0];
        assert_eq!(find_quoted(before, &note(before, 2, 3)), Some((2, 3)));
        assert_eq!(find_quoted(after, &note(before, 2, 3)), Some((3, 4)));
        let gone = &parse(&PATCH.replace("+more", "+less"))[0];
        assert_eq!(find_quoted(gone, &note(before, 2, 3)), None);
    }

    #[test]
    fn a_comment_leads_back_to_the_changes_it_is_on() {
        for scope in [
            DiffScope::All,
            DiffScope::Uncommitted,
            DiffScope::Commit("abc".to_owned()),
            DiffScope::Turn(3),
        ] {
            assert_eq!(section_scope(&section_id(&scope)), Some(scope));
        }
        assert_eq!(section_scope("file:a.rs"), None);
    }
}

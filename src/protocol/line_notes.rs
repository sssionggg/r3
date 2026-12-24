#![forbid(unsafe_code)]

//! Comments on lines of a diff that go to the agent with a message.
//!
//! In r3 they are part of the message's text, as the `<review_comment>` blocks that T3 Code
//! clients have always understood, so they survive wherever the text goes. On the way to the
//! server they become context records, which is what clients and agents read best now.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const OPEN: &str = "<review_comment ";
const CLOSE: &str = "</review_comment>";
const REF: &str = "](t3-context://v1/review-comment/";
const CUT: &str = "\n… truncated …";

// The server drops records that go over these.
const MAX_TEXT: usize = 16_000;
const MAX_DIFF: usize = 32_000;
const MAX_LABEL: usize = 200;
const MAX_NAME: usize = 2_048;

/// A comment on lines of a changed file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LineNote {
    /// Names it in r3 only.
    pub id: String,
    /// The changes it was written on, such as `unstaged` or `commit:<sha>`.
    pub section_id: String,
    pub section_title: String,
    pub file_path: String,
    /// The lines it is about, counted among those the diff shows of the file.
    pub start_index: usize,
    pub end_index: usize,
    /// The same lines for people: `12`, or `+12 to +15` when all of them were added.
    pub range_label: String,
    /// What the user says about them.
    pub text: String,
    /// The lines themselves, as a patch.
    pub diff: String,
    pub fence_language: String,
}

impl LineNote {
    /// `a.rs +12`, for where there is little room.
    pub fn label(&self) -> String {
        let name = self.file_path.rsplit(['/', '\\']).next().unwrap_or(&self.file_path);
        let label = format!("{name} {}", self.range_label).replace(['[', ']', '\\', '\r', '\n'], " ");
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        clamp(&label, MAX_LABEL, "")
    }

    fn language(&self) -> &str {
        if self.fence_language.is_empty() { "diff" } else { &self.fence_language }
    }

    /// Whether the lines it quotes are marked as added and removed ones.
    pub fn is_patch(&self) -> bool {
        self.language() == "diff"
    }

    /// The block that stands for it in a message's text.
    pub fn block(&self) -> String {
        let run = self.diff.split(|c| c != '`').map(str::len).max().unwrap_or(0);
        let fence = "`".repeat((run + 1).max(3));
        format!(
            "{OPEN}sectionId=\"{}\" sectionTitle=\"{}\" filePath=\"{}\" startIndex=\"{}\" \
             endIndex=\"{}\" rangeLabel=\"{}\">\n{}\n{fence}{}\n{}\n{fence}\n{CLOSE}",
            escape(&self.section_id),
            escape(&self.section_title),
            escape(&self.file_path),
            self.start_index,
            self.end_index,
            escape(&self.range_label),
            self.text.trim(),
            self.language(),
            self.diff,
        )
    }

    fn record(&self, id: &str, label: &str) -> Value {
        json!({
            "version": 1,
            "kind": "review-comment",
            "contextId": id,
            "label": label,
            "sectionId": clamp(&self.section_id, 255, ""),
            "sectionTitle": clamp(&self.section_title, MAX_NAME, ""),
            "filePath": clamp(&self.file_path, MAX_NAME, ""),
            "startIndex": self.start_index.min(self.end_index),
            "endIndex": self.end_index.max(self.start_index),
            "rangeLabel": clamp(&self.range_label, MAX_NAME, ""),
            "text": clamp(self.text.trim(), MAX_TEXT, CUT),
            "diff": clamp(&self.diff, MAX_DIFF, CUT),
            "fenceLanguage": clamp(self.language(), 64, ""),
        })
    }

    fn from_record(record: &Value) -> Option<Self> {
        let note: Self = serde_json::from_value(record.clone()).ok()?;
        (!note.file_path.is_empty()).then_some(note)
    }

    fn from_block(attributes: &str, body: &str) -> Option<Self> {
        let (text, diff, language) = split_body(body);
        let note = Self {
            id: String::new(),
            section_id: attribute(attributes, "sectionId")?,
            section_title: attribute(attributes, "sectionTitle").unwrap_or_default(),
            file_path: attribute(attributes, "filePath")?,
            start_index: attribute(attributes, "startIndex")?.parse().ok()?,
            end_index: attribute(attributes, "endIndex")?.parse().ok()?,
            range_label: attribute(attributes, "rangeLabel").unwrap_or_default(),
            text,
            diff,
            fence_language: language,
        };
        (!note.file_path.is_empty()).then_some(note)
    }
}

/// Cuts `text` to `max` UTF-16 units, which is how the server counts, ending it in `mark`.
fn clamp(text: &str, max: usize, mark: &str) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_owned();
    }
    let mut left = max - mark.encode_utf16().count();
    let kept: String = text
        .chars()
        .take_while(|c| {
            let fits = c.len_utf16() <= left;
            left = left.saturating_sub(c.len_utf16());
            fits
        })
        .collect();
    kept + mark
}

fn escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn attribute(attributes: &str, name: &str) -> Option<String> {
    let value = attributes.split_once(&format!("{name}=\""))?.1.split_once('"')?.0;
    Some(
        value
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&amp;", "&"),
    )
}

/// How many backticks `line` opens or closes a fence with.
fn fence_of(line: &str) -> Option<usize> {
    let run = line.len() - line.trim_start_matches('`').len();
    (run >= 3).then_some(run)
}

/// What the comment says, the lines it quotes and their language. The quote comes last, in a
/// fence longer than any inside it.
fn split_body(body: &str) -> (String, String, String) {
    let all = (body.trim().to_owned(), String::new(), String::new());
    let lines: Vec<&str> = body.trim_end().lines().collect();
    let Some((close, before)) = lines.split_last() else {
        return all;
    };
    let Some(run) = fence_of(close).filter(|run| close.trim_end().len() == *run) else {
        return all;
    };
    let Some(open) = before.iter().rposition(|line| fence_of(line) == Some(run)) else {
        return all;
    };
    let language = before[open][run..].trim().to_owned();
    (before[..open].join("\n").trim().to_owned(), before[open + 1..].join("\n"), language)
}

/// The comment that starts at or after `from`, with where its block starts and ends.
fn next_block(text: &str, mut from: usize) -> Option<(usize, usize, LineNote)> {
    while let Some(at) = text[from..].find(OPEN) {
        let start = from + at;
        from = start + OPEN.len();
        let tag_end = text[from..].find('>').map(|i| from + i)?;
        let body = tag_end + 1;
        // What is quoted may contain the closing tag, but not after the end of its fence.
        let mut look = body;
        let mut end = None;
        while let Some(close) = text[look..].find(CLOSE).map(|i| look + i) {
            end = end.or(Some(close));
            if !split_body(&text[body..close]).1.is_empty() {
                end = Some(close);
                break;
            }
            look = close + CLOSE.len();
        }
        let end = end?;
        if let Some(note) = LineNote::from_block(&text[from..tag_end], &text[body..end]) {
            return Some((start, end + CLOSE.len(), note));
        }
    }
    None
}

/// Rewrites each comment in `text`.
fn replace_notes(text: &str, mut with: impl FnMut(LineNote) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some((start, end, note)) = next_block(text, from) {
        out.push_str(&text[from..start]);
        out.push_str(&with(note));
        from = end;
    }
    out.push_str(&text[from..]);
    out
}

pub fn has_line_notes(text: &str) -> bool {
    text.contains(OPEN)
}

/// Takes the comments out of a message. What is left is what the user typed.
pub fn split_line_notes(text: &str) -> (Vec<LineNote>, String) {
    if !has_line_notes(text) {
        return (Vec::new(), text.to_owned());
    }
    let mut notes = Vec::new();
    let rest = replace_notes(text, |note| {
        notes.push(note);
        String::new()
    });
    (notes, rest.trim().to_owned())
}

/// Puts `notes` into a message, before what the user typed.
pub fn with_line_notes(notes: &[LineNote], text: &str) -> String {
    let mut parts: Vec<String> = notes.iter().map(LineNote::block).collect();
    if !text.trim().is_empty() {
        parts.push(text.to_owned());
    }
    parts.join("\n\n")
}

/// Writes the comments in a message as plain words, where there is no room to draw them.
pub fn line_notes_to_plain_text(text: &str) -> String {
    if !has_line_notes(text) {
        return text.to_owned();
    }
    let plain = replace_notes(text, |note| match note.text.is_empty() {
        true => format!("`{} {}`", note.file_path, note.range_label),
        false => format!("`{} {}`: {}", note.file_path, note.range_label, note.text),
    });
    plain.trim().to_owned()
}

/// Turns the comments in a message into references and the context records they name.
pub fn lift_line_notes(text: &str) -> (String, Vec<Value>) {
    if !has_line_notes(text) {
        return (text.to_owned(), Vec::new());
    }
    let mut records = Vec::new();
    let lifted = replace_notes(text, |note| {
        let id = format!("review-comment_{}", Uuid::new_v4());
        let label = note.label();
        records.push(note.record(&id, &label));
        format!("[{label}{REF}{id})")
    });
    (lifted, records)
}

/// The opposite of `lift_line_notes`, for a message that comes from the server with `context`.
pub fn lower_line_notes(text: &str, context: Option<&Value>) -> String {
    let Some(records) = context.and_then(|c| c.get("records")).and_then(Value::as_array) else {
        return text.to_owned();
    };
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    while let Some(at) = text[from..].find(REF).map(|i| from + i) {
        let id_start = at + REF.len();
        let end = text[id_start..].find(')').map(|i| id_start + i);
        let note = end.and_then(|end| {
            let named = |r: &&Value| {
                r.get("contextId").and_then(Value::as_str) == Some(&text[id_start..end])
            };
            LineNote::from_record(records.iter().find(named)?)
        });
        let label = text[from..at].rfind('[').map(|i| from + i);
        match (note, label, end) {
            (Some(note), Some(label), Some(end)) => {
                out.push_str(&text[from..label]);
                out.push_str(&note.block());
                from = end + 1;
            }
            _ => {
                out.push_str(&text[from..id_start]);
                from = id_start;
            }
        }
    }
    out.push_str(&text[from..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(text: &str, diff: &str) -> LineNote {
        LineNote {
            section_id: "unstaged".to_owned(),
            section_title: "Uncommitted".to_owned(),
            file_path: "src/a <\"b\"> & c.rs".to_owned(),
            start_index: 3,
            end_index: 4,
            range_label: "+12 to +13".to_owned(),
            text: text.to_owned(),
            diff: diff.to_owned(),
            fence_language: "diff".to_owned(),
            ..LineNote::default()
        }
    }

    #[test]
    fn comments_come_out_of_a_message_as_they_went_in() {
        let notes = [
            note("Why twice?\n\n```rust\nlet a = 1;\n```", "@@ -11,0 +12,2 @@\n+a\n+b"),
            note("", "@@ -1,1 +1,1 @@\n ````md\n </review_comment>\n+x"),
        ];
        let text = with_line_notes(&notes, "Please fix these.");
        assert!(has_line_notes(&text));
        let (found, rest) = split_line_notes(&text);
        assert_eq!(found, notes);
        assert_eq!(rest, "Please fix these.");
        assert_eq!(split_line_notes("no notes"), (Vec::new(), "no notes".to_owned()));
        // What the user typed themselves stays as it is.
        let typed = "What does <review_comment foo> do?";
        assert_eq!(split_line_notes(typed), (Vec::new(), typed.to_owned()));
    }

    #[test]
    fn the_server_gets_records_and_gives_the_same_comments_back() {
        let text = with_line_notes(&[note("One", "@@ @@\n+a"), note("Two", "@@ @@\n-b")], "Go");
        let (sent, records) = lift_line_notes(&text);
        assert!(!sent.contains("review_comment "), "{sent}");
        assert!(sent.ends_with("\n\nGo"), "{sent}");
        assert_eq!(records.len(), 2);
        assert_ne!(records[0]["contextId"], records[1]["contextId"]);
        assert_eq!(records[0]["kind"], "review-comment");
        assert_eq!(records[0]["label"], "a <\"b\"> & c.rs +12 to +13");
        assert_eq!(records[1]["text"], "Two");
        assert_eq!(records[1]["diff"], "@@ @@\n-b");
        let context = json!({ "version": 1, "records": records });
        assert_eq!(lower_line_notes(&sent, Some(&context)), text);
        // Without its record a reference is only a name.
        assert_eq!(lower_line_notes(&sent, None), sent);
        assert_eq!(lower_line_notes(&sent, Some(&json!({ "records": [] }))), sent);
    }

    #[test]
    fn records_stay_within_what_the_server_takes() {
        let long = note(&"é😀".repeat(20_000), &"x".repeat(40_000));
        let record = long.record("id", &long.label());
        let units = |key: &str| record[key].as_str().unwrap().encode_utf16().count();
        assert!(units("text") <= MAX_TEXT && units("text") > MAX_TEXT - 4);
        assert_eq!(units("diff"), MAX_DIFF);
        assert!(record["diff"].as_str().unwrap().ends_with(CUT));
    }

    #[test]
    fn plain_text_says_which_lines_a_comment_is_about() {
        let text = with_line_notes(&[note("Why?", "+a")], "Fix it");
        assert_eq!(
            line_notes_to_plain_text(&text),
            "`src/a <\"b\"> & c.rs +12 to +13`: Why?\n\nFix it"
        );
    }
}

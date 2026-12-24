#![forbid(unsafe_code)]

//! What the server leaves out of a thread until someone looks: what a command printed, and what an
//! edit changed.

use serde_json::Value;

/// One step of `orchestration.subscribeCommandOutput`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutputFrame {
    /// Whether `text` takes the place of what came before it.
    pub replace: bool,
    pub text: String,
    /// The start of the output is gone.
    pub truncated: bool,
    /// The server sends more. When it doesn't, `text` is the whole output.
    pub running: bool,
    pub log: CommandLog,
}

/// Whether the agent itself got only a part of the output, and where the rest is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CommandLog {
    #[default]
    Whole,
    SavedAt(String),
    Lost,
}

impl CommandLog {
    fn from_wire(obj: &Value) -> Self {
        match obj.get("savedOutputPath") {
            None => Self::Whole,
            Some(Value::String(path)) if !path.trim().is_empty() => Self::SavedAt(path.clone()),
            Some(_) => Self::Lost,
        }
    }
}

impl CommandOutputFrame {
    pub fn from_wire(frame: &Value) -> Option<Self> {
        Some(Self {
            replace: frame.get("kind")?.as_str()? == "replace",
            text: resumed_output(frame.get("text")?.as_str()?),
            truncated: frame.get("truncated").and_then(Value::as_bool).unwrap_or(false),
            running: frame.get("running")?.as_bool()?,
            log: CommandLog::from_wire(frame),
        })
    }
}

/// For a terminal, the server scrolls what a running command printed so far off the screen with
/// blank rows before it draws the last rows. r3 draws a log, where these would be a hole.
fn resumed_output(text: &str) -> String {
    const CLEAR: &str = "\u{1b}[2J";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(CLEAR) {
        out.push_str(rest[..at].trim_end_matches('\n'));
        out.push('\n');
        rest = &rest[at + CLEAR.len()..];
    }
    out.push_str(rest);
    out
}

/// The parts of `orchestration.getTurnItem` that its thread doesn't come with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnItemDetail {
    pub output: Option<String>,
    pub log: CommandLog,
    pub running: bool,
    pub diff: Option<String>,
    pub old: Option<String>,
    pub new: Option<String>,
}

impl TurnItemDetail {
    /// `None` when the server no longer has it.
    pub fn from_wire(result: &Value) -> Option<Self> {
        let item = result.get("item").filter(|item| item.is_object())?;
        let text = |key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Self {
            output: text("output"),
            log: CommandLog::from_wire(item),
            running: matches!(
                item.get("status").and_then(Value::as_str),
                Some("in_progress" | "running" | "pending")
            ),
            diff: text("diffStr"),
            old: text("oldStr"),
            new: text("newStr"),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_frame_says_whether_it_replaces_and_whether_the_agent_got_all_of_it() {
        let frame = CommandOutputFrame::from_wire(&json!({
            "kind": "replace", "text": "one\n", "truncated": true, "running": true,
        }))
        .unwrap();
        assert_eq!(
            frame,
            CommandOutputFrame {
                replace: true,
                text: "one\n".to_owned(),
                truncated: true,
                running: true,
                log: CommandLog::Whole,
            }
        );
        let log = |saved: Value| {
            CommandOutputFrame::from_wire(&json!({
                "kind": "append", "text": "", "truncated": false, "running": false,
                "savedOutputPath": saved,
            }))
            .unwrap()
            .log
        };
        assert_eq!(log(json!("/tmp/all.log")), CommandLog::SavedAt("/tmp/all.log".to_owned()));
        assert_eq!(log(Value::Null), CommandLog::Lost);
        assert_eq!(CommandOutputFrame::from_wire(&json!({ "text": "no kind" })), None);
    }

    #[test]
    fn output_the_server_scrolled_away_joins_what_is_on_the_screen() {
        let scrolled = format!("first\n{}\u{1b}[2Jlast\n", "\n".repeat(63));
        assert_eq!(resumed_output(&scrolled), "first\nlast\n");
        assert_eq!(resumed_output("plain\n\n\ntext"), "plain\n\n\ntext");
    }

    #[test]
    fn an_item_that_is_gone_has_no_detail() {
        assert_eq!(TurnItemDetail::from_wire(&json!({ "item": null })), None);
        let edit = TurnItemDetail::from_wire(&json!({
            "item": { "type": "file_change", "status": "completed", "diffStr": "+a" },
        }))
        .unwrap();
        assert_eq!((edit.diff.as_deref(), edit.running), (Some("+a"), false));
    }
}

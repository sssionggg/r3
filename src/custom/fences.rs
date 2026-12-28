#![forbid(unsafe_code)]

//! Finding changes in what an agent wrote: a fenced `r3-ui` block holds the JSON, and an
//! `r3-panel <name>` block the source of a panel. Panels belong to the `r3-ui` block before them.

use super::spec::Change;
use crate::ui::timeline::{MarkdownSegment, split_markdown_fences};

/// One change in a message, as written so far.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    /// Whether every block of it has ended.
    pub closed: bool,
    pub change: Result<Change, String>,
}

/// Whether a fence's info string is for a change: `r3-ui`, or `r3-ui json`.
pub fn is_change_info(info: &str) -> bool {
    info.split_whitespace().next() == Some("r3-ui")
}

/// The panel a fence's info string names.
fn panel_info(info: &str) -> Option<&str> {
    let mut words = info.split_whitespace();
    (words.next() == Some("r3-panel")).then(|| words.next().unwrap_or(""))
}

/// Whether a message has anything for r3 in it, cheaply.
pub fn mentions_change(text: &str) -> bool {
    text.contains("r3-ui") || text.contains("r3-panel")
}

/// Every change in `text`, in order.
pub fn find_changes(text: &str) -> Vec<Found> {
    if !mentions_change(text) {
        return Vec::new();
    }
    let mut out: Vec<Found> = Vec::new();
    for segment in split_markdown_fences(text) {
        let MarkdownSegment::CodeBlock { info, code, closed, .. } = segment else { continue };
        if is_change_info(&info) {
            let change = if closed {
                Change::parse(&code)
            } else {
                Ok(Change { name: name_so_far(&code), ..Change::default() })
            };
            out.push(Found { closed, change });
        } else if let Some(id) = panel_info(&info) {
            // Source alone updates a panel that is already there.
            if out.is_empty() {
                let name = format!("Update {id}");
                out.push(Found { closed: true, change: Ok(Change { name, ..Change::default() }) });
            }
            let Some(found) = out.last_mut() else { continue };
            found.closed &= closed;
            if let Ok(change) = &mut found.change {
                change.sources.insert(id.to_owned(), code);
            }
        }
    }
    out
}

/// The name in a block that is still being written.
fn name_so_far(json: &str) -> String {
    let Some((_, rest)) = json.split_once("\"name\"") else { return String::new() };
    let Some((_, rest)) = rest.split_once('"') else { return String::new() };
    rest.split_once('"').map_or(String::new(), |(name, _)| name.chars().take(80).collect())
}

/// Opens the block r3 adds to a message for the agent, which the timeline doesn't show.
pub const CONTEXT_OPEN: &str = "<r3_ui_context>";
pub const CONTEXT_CLOSE: &str = "</r3_ui_context>";
/// Opens the hidden workspace snapshot r3 appends for the Master Thread orchestrator.
pub const MASTER_CONTEXT_OPEN: &str = "<r3_master_context>";
pub const MASTER_CONTEXT_CLOSE: &str = "</r3_master_context>";

/// `text` without what r3 added for the agent, which is always at the end.
pub fn strip_context(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_end();
        let next = if trimmed.ends_with(CONTEXT_CLOSE) {
            trimmed.rfind(CONTEXT_OPEN).map(|at| trimmed[..at].trim_end())
        } else if trimmed.ends_with(MASTER_CONTEXT_CLOSE) {
            trimmed.rfind(MASTER_CONTEXT_OPEN).map(|at| trimmed[..at].trim_end())
        } else {
            None
        };
        match next {
            Some(stripped) => text = stripped,
            None => return text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_after_the_name_changes_nothing() {
        let found = find_changes("```r3-ui json\n{\"name\":\"A\"}\n```\n```r3-panel a js\nx\n```\n");
        assert_eq!(found.len(), 1);
        let change = found[0].change.as_ref().expect("parses");
        assert_eq!((change.name.as_str(), change.sources.len()), ("A", 1));
        assert!(find_changes("```r3-uix\n{}\n```\n").is_empty());
    }

    #[test]
    fn a_block_and_its_panels_are_one_change() {
        let text = "Here:\n```r3-ui\n{\"name\":\"Clock\",\"panels\":{\"clock\":{\"place\":\"statusbar\"}}}\n```\n\
                    ```r3-panel clock\nmodule.exports = {};\n```\n\nAnd a variant:\n\
                    ````r3-ui\n{\"name\":\"B\",\"propose\":true}\n````\n```js\nlet a = 1;\n```\n";
        let found = find_changes(text);
        assert_eq!(found.len(), 2);
        let first = found[0].change.as_ref().expect("parses");
        assert_eq!((first.name.as_str(), found[0].closed), ("Clock", true));
        assert_eq!(first.sources["clock"], "module.exports = {};\n");
        assert!(found[1].change.as_ref().is_ok_and(|c| c.propose && c.sources.is_empty()));
    }

    #[test]
    fn a_change_still_being_written_is_open() {
        let half = find_changes("```r3-ui\n{\"name\": \"Warm paper\", \"theme\": {");
        assert_eq!(half.len(), 1);
        assert!(!half[0].closed);
        assert_eq!(half[0].change.as_ref().map(|c| c.name.as_str()), Ok("Warm paper"));
        let panel = find_changes("```r3-ui\n{}\n```\n```r3-panel a\nlet x");
        assert!(!panel[0].closed, "it waits for the panel");
        assert_eq!(find_changes("```r3-ui\n").len(), 1);
    }

    #[test]
    fn source_alone_updates_a_panel() {
        let found = find_changes("```r3-panel clock\nx\n```");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].change.as_ref().unwrap().sources["clock"], "x\n");
    }

    #[test]
    fn other_text_has_no_changes() {
        assert!(find_changes("Use `r3-ui` blocks.").is_empty());
        assert!(find_changes("Inline ```r3-ui``` too.\n```r3-ui\n{}\n```").len() == 1);
        assert!(find_changes("```json\n{\"r3-ui\": 1}\n```").is_empty());
        assert!(find_changes("````md\n```r3-ui\n{}\n```\n````").is_empty(), "quoted, not said");
        let bad = find_changes("```r3-ui\n{oops}\n```");
        assert!(bad[0].change.as_ref().is_err_and(|e| e.contains("not valid JSON")));
    }

    #[test]
    fn the_agents_context_is_not_the_users_words() {
        let sent = format!("Make it warm\n\n{CONTEXT_OPEN}\nlots\n{CONTEXT_CLOSE}");
        assert_eq!(strip_context(&sent), "Make it warm");
        let master = format!("Rank my threads\n\n{MASTER_CONTEXT_OPEN}\n4 active\n{MASTER_CONTEXT_CLOSE}");
        assert_eq!(strip_context(&master), "Rank my threads");
        let both = format!(
            "Make it warm\n\n{CONTEXT_OPEN}\nui\n{CONTEXT_CLOSE}\n\n{MASTER_CONTEXT_OPEN}\nmaster\n{MASTER_CONTEXT_CLOSE}"
        );
        assert_eq!(strip_context(&both), "Make it warm");
        assert_eq!(strip_context("plain"), "plain");
        let about = format!("What is {CONTEXT_OPEN} for?");
        assert_eq!(strip_context(&about), about);
        let about_master = format!("Explain {MASTER_CONTEXT_OPEN} tags");
        assert_eq!(strip_context(&about_master), about_master);
    }
}

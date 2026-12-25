#![forbid(unsafe_code)]

//! What a command printed. A long output shows how it began and how it ended, which is where a
//! failure says what went wrong, and says how much it leaves out in between.

use std::ops::Range;

use rune::{Cursor, El, Tx, col, el, row, text};
use rune_kit::{AnsiLog, AnsiLogView, ButtonVariant, ControlSize, Kit};

use super::items::{disclosure_bar, disclosure_note, disclosure_well};
use super::markdown::FindTerm;
use crate::app::{AppState, DetailStatus};
use crate::protocol::{CommandLog, TimelineItem};
use crate::ui::theme::{Button, group_digits, h_hairline, meta_font, mono_small, num};

/// Lines kept from the start and from the end.
const KEPT: (usize, usize) = (8, 8);
const KEPT_OF_FAILED: (usize, usize) = (4, 20);
/// Lines kept around one that Find in thread matches.
const AROUND_MATCH: usize = 2;
/// Fewer lines than this are shown, not counted.
const WORTH_HIDING: usize = 4;

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Lines(Range<usize>),
    Hidden(Range<usize>),
}

/// How an output of `total` lines is cut. `found` is a line that has to stay.
fn parts(total: usize, failed: bool, found: Option<usize>) -> Vec<Part> {
    let (head, tail) = if failed { KEPT_OF_FAILED } else { KEPT };
    if total < head + tail + WORTH_HIDING {
        return vec![Part::Lines(0..total)];
    }
    let around = found.map(|at| at.saturating_sub(AROUND_MATCH)..(at + AROUND_MATCH + 1).min(total));
    let mut keep: Vec<Range<usize>> =
        [Some(0..head), around, Some(total - tail..total)].into_iter().flatten().collect();
    keep.sort_by_key(|range| range.start);

    let mut out = Vec::new();
    let mut lines = 0..0;
    for range in keep {
        if range.start >= lines.end + WORTH_HIDING {
            let hidden = lines.end..range.start;
            out.push(Part::Lines(std::mem::replace(&mut lines, range)));
            out.push(Part::Hidden(hidden));
        } else {
            lines.end = lines.end.max(range.end);
        }
    }
    out.push(Part::Lines(lines));
    out
}

/// Whether the match that Find in thread is on is in what this command printed, and nowhere else
/// in its row. The row then shows it without being opened.
pub(super) fn holds_current_match(s: &AppState, item: &TimelineItem) -> bool {
    let TimelineItem::CommandExecution(cmd) = item else {
        return false;
    };
    let Some(output) = s.command_output_of(item) else {
        return false;
    };
    FindTerm::for_item(s, &cmd.id).is_some_and(|find| {
        find.current
            && !find.is_in_text(&cmd.command)
            && !cmd.title.as_deref().is_some_and(|title| find.is_in_text(title))
            && find.is_in_text(output)
    })
}

fn count(lines: usize) -> String {
    if lines == 1 { "1 line".to_owned() } else { format!("{} lines", group_digits(lines as u64)) }
}

/// What a command printed, or why that isn't there.
pub(super) fn command_output(s: &AppState, item: &TimelineItem, k: &Kit) -> El {
    let TimelineItem::CommandExecution(cmd) = item else {
        return el();
    };
    let (id, output_from, exit_code, running) =
        (&cmd.id, &cmd.output_from, &cmd.exit_code, &cmd.running);
    let detail = s.item_details.get(id);
    let status = match detail {
        Some(detail) => &detail.status,
        None if output_from.is_some() => &DetailStatus::Loading,
        None => &DetailStatus::Loaded,
    };
    let mut body = col().key(format!("cmd-printed/{id}")).w_full();
    let has_output = if let Some(output) = s.command_output_of(item) {
        let failed = exit_code.is_some_and(|code| code != 0);
        body = body.child(printed(s, id, output, failed, k));
        true
    } else {
        let words = match status {
            DetailStatus::Failed(_) => None,
            DetailStatus::Unasked | DetailStatus::Loading => Some("Loading output…"),
            DetailStatus::Live | DetailStatus::Loaded if *running => Some("No output yet."),
            DetailStatus::Live | DetailStatus::Loaded => Some("No output."),
        };
        body = body.children(words.map(|words| disclosure_note(words, k)));
        false
    };
    if let DetailStatus::Failed(error) = status {
        body = body
            .children(has_output.then(|| h_hairline(k)))
            .child(detail_failed("Couldn’t load the output.", error, id, k));
    }
    body.children(what_is_missing(s, id, has_output, k))
}

/// The bar that says what of the output isn't here, and where the rest is.
fn what_is_missing(s: &AppState, id: &str, has_output: bool, k: &Kit) -> Option<El> {
    let detail = s.item_details.get(id)?;
    let cut = has_output && detail.truncated;
    let log_path = match &detail.log {
        CommandLog::Whole if cut => None,
        CommandLog::Whole => return None,
        CommandLog::Lost => None,
        CommandLog::SavedAt(path) => Some(path.clone()),
    };
    let mut words = Vec::new();
    if cut {
        words.push("Earlier output isn’t shown.");
    }
    if !matches!(detail.log, CommandLog::Whole) {
        words.push("The agent saw only part of this output.");
    }
    let mut bar = disclosure_bar(30.0).child(
        text(words.join(" "))
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .py(6.0)
            .font(meta_font(k))
            .color(k.c.text_faint)
            .wrap(),
    );
    if let Some(path) = log_path {
        let copy_key = format!("cmd-log:{id}");
        let copied = s.copied_code_block.as_deref() == Some(copy_key.as_str());
        bar = bar.child(
            Button::new(if copied { "Copied" } else { "Copy log path" })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(path.clone());
                    s.mark_code_block_copied(copy_key.clone());
                })
                .build(k)
                .key(format!("cmd-log-copy/{id}")),
        );
    }
    Some(col().w_full().child(h_hairline(k)).child(bar))
}

/// Says that the detail of a row didn't load, and offers to try again.
pub(super) fn detail_failed(what: &str, error: &str, id: &str, k: &Kit) -> El {
    let retry_id = id.to_owned();
    disclosure_bar(34.0)
        .key(format!("detail-failed/{id}"))
        .child(
            text(format!("{what} {error}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .py(6.0)
                .font(meta_font(k))
                .color(k.c.danger.fg)
                .wrap(),
        )
        .child(
            Button::new("Retry")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState| s.retry_item_detail(&retry_id))
                .build(k)
                .key(format!("detail-retry/{id}")),
        )
}

fn printed(s: &AppState, id: &str, raw_output: &str, failed: bool, k: &Kit) -> El {
    let c = &k.c;
    let output = raw_output.trim_end_matches(['\n', '\r']);
    let lines: Vec<&str> = output.lines().collect();
    let total = lines.len();
    let all = s.expanded_command_outputs.contains(id);
    let find = FindTerm::for_item(s, id);
    let found = find.and_then(|find| {
        AnsiLog::parse(output).lines().position(|line| find.is_in_text(line.text()))
    });
    let cut = parts(total, failed, None).len() > 1;

    let copy_key = format!("cmd-output:{id}");
    let copied = s.copied_code_block.as_deref() == Some(copy_key.as_str());
    let copy_id = id.to_owned();
    let toggle_id = id.to_owned();
    let bar = disclosure_bar(32.0)
        .key(format!("cmd-output-bar/{id}"))
        .gap(2.0)
        .child(num(count(total), meta_font(k), c.text_faint))
        .child(el().grow(1.0))
        .children(cut.then(|| {
            Button::new(if all { "Show less".to_owned() } else { format!("Show all {}", count(total)) })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    // At the end of a chat, which follows its end, the button would be gone from
                    // under the pointer.
                    tx.keep_on_screen(format!("cmd-output-bar/{toggle_id}"));
                    s.toggle_command_output(&toggle_id);
                })
                .build(k)
                .key(format!("cmd-output-toggle/{id}"))
        }))
        .child(
            Button::new(if copied { "Copied" } else { "Copy all" })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Some(full) = s.command_output_by_id(&copy_id) {
                        tx.copy(AnsiLog::parse(full).plain_text());
                        s.mark_code_block_copied(copy_key.clone());
                    }
                })
                .build(k)
                .key(format!("cmd-output-copy/{id}")),
        );

    let mut body = disclosure_well(k);
    // Stepping between matches scrolls to the first one, so only that one is keyed.
    let mut unkeyed = find.is_some_and(|find| find.current);
    let shown = if all { vec![Part::Lines(0..total)] } else { parts(total, failed, found) };
    for part in shown {
        body = body.child(match part {
            Part::Lines(range) => {
                // Read from the start, so that a color set earlier is still on, keeping the end.
                let mut log = AnsiLog::with_max_lines(range.len());
                for (i, line) in lines[..range.end].iter().enumerate() {
                    if i > 0 {
                        log.push("\n");
                    }
                    log.push(line);
                }
                log.finish();
                let marks = find
                    .map(|find| find.in_text(&log.plain_text(), unkeyed, k))
                    .unwrap_or_default();
                unkeyed &= marks.is_empty();
                AnsiLogView::new(&log)
                    .plain()
                    .internal_scroll(false)
                    .style(mono_small(k))
                    .pad_x(12.0)
                    .pad_y(0.0)
                    .wrap(true)
                    .text_highlights(marks)
                    .build(k)
                    .key(format!("cmd-output-lines/{id}/{}", range.start))
            }
            Part::Hidden(range) => {
                let toggle_id = id.to_owned();
                // The lines come in below these.
                let above = format!("cmd-output-bar/{id}");
                row()
                    .key(format!("cmd-output-hidden/{id}/{}", range.start))
                    .role("button")
                    .label(format!("Show {} that are hidden", count(range.len())))
                    .w_full()
                    .h(24.0)
                    .my(4.0)
                    .px(12.0)
                    .gap(8.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.hover)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        tx.keep_on_screen(above.clone());
                        s.toggle_command_output(&toggle_id);
                    })
                    .child(
                        num(format!("{} hidden", count(range.len())), meta_font(k), c.text_muted),
                    )
                    .child(el().grow(1.0).h(1.0).fill(c.border_weak))
            }
        });
    }
    col()
        .key(format!("cmd-output/{id}"))
        .w_full()
        .child(bar)
        .child(h_hairline(k))
        .child(body)
}

#[cfg(test)]
mod tests {
    use super::Part::{Hidden, Lines};
    use super::*;

    #[test]
    fn a_long_output_keeps_both_ends_and_what_was_searched_for() {
        assert_eq!(parts(16, false, None), [Lines(0..16)]);
        assert_eq!(parts(19, false, None), [Lines(0..19)], "three lines aren't worth a row");
        assert_eq!(parts(100, false, None), [Lines(0..8), Hidden(8..92), Lines(92..100)]);
        assert_eq!(
            parts(100, true, None),
            [Lines(0..4), Hidden(4..80), Lines(80..100)],
            "a failure is explained at the end"
        );
        assert_eq!(
            parts(100, false, Some(50)),
            [Lines(0..8), Hidden(8..48), Lines(48..53), Hidden(53..92), Lines(92..100)]
        );
        // One near an end joins it, and one that is shown anyway changes nothing.
        assert_eq!(parts(100, false, Some(11)), [Lines(0..14), Hidden(14..92), Lines(92..100)]);
        assert_eq!(parts(100, false, Some(99)), parts(100, false, None));
        assert_eq!(parts(100, false, Some(0)), parts(100, false, None));
    }

    #[test]
    fn every_line_is_either_shown_or_counted() {
        for total in 1..60 {
            for failed in [false, true] {
                for found in (0..total).map(Some).chain([None]) {
                    let mut at = 0;
                    for part in parts(total, failed, found) {
                        let (Lines(range) | Hidden(range)) = &part;
                        assert_eq!(range.start, at);
                        assert!(!range.is_empty());
                        if let Hidden(range) = &part {
                            assert!(found.is_none_or(|line| !range.contains(&line)));
                        }
                        at = range.end;
                    }
                    assert_eq!(at, total);
                }
            }
        }
    }
}

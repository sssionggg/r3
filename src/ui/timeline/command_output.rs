#![forbid(unsafe_code)]

//! What a command printed. A long output shows how it began and how it ended, which is where a
//! failure says what went wrong, and says how much it leaves out in between.

use std::ops::Range;

use rune::{Cursor, El, Tx, col, el, row, text};
use rune_kit::{AnsiLog, AnsiLogView, ButtonVariant, ControlSize, Kit};

use super::markdown::FindTerm;
use crate::app::{AppState, DetailStatus};
use crate::protocol::{CommandLog, TimelineItem};
use crate::ui::theme::{Button, group_digits};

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
    let TimelineItem::CommandExecution { id, title, command, .. } = item else {
        return false;
    };
    let Some(output) = s.command_output_of(item) else {
        return false;
    };
    FindTerm::for_item(s, id).is_some_and(|find| {
        find.current
            && !find.is_in_text(command)
            && !title.as_deref().is_some_and(|title| find.is_in_text(title))
            && find.is_in_text(output)
    })
}

fn count(lines: usize) -> String {
    if lines == 1 { "1 line".to_owned() } else { format!("{} lines", group_digits(lines as u64)) }
}

/// What a command printed, or why that isn't there.
pub(super) fn command_output(s: &AppState, item: &TimelineItem, k: &Kit) -> El {
    let TimelineItem::CommandExecution { id, output_from, exit_code, running, .. } = item else {
        return el();
    };
    let detail = s.item_details.get(id);
    let status = match detail {
        Some(detail) => &detail.status,
        None if output_from.is_some() => &DetailStatus::Loading,
        None => &DetailStatus::Loaded,
    };
    let note = |words: &str| text(words.to_owned()).font(k.ty.small).color(k.c.text_faint).wrap();

    let mut body = col().key(format!("cmd-printed/{id}")).w_full().gap(4.0);
    if let Some(output) = s.command_output_of(item) {
        if detail.is_some_and(|detail| detail.truncated) {
            body = body.child(note("Earlier output isn’t shown."));
        }
        let failed = exit_code.is_some_and(|code| code != 0);
        body = body.child(printed(s, id, output, failed, k));
    } else {
        match status {
            DetailStatus::Failed(_) => {}
            DetailStatus::Unasked | DetailStatus::Loading => {
                body = body.child(note("Loading output…"));
            }
            DetailStatus::Live | DetailStatus::Loaded => {
                body = body.child(note(if *running { "No output yet." } else { "No output." }));
            }
        }
    }
    if let DetailStatus::Failed(error) = status {
        body = body.child(detail_failed("Couldn’t load the output.", error, id, k));
    }
    match detail.map(|detail| &detail.log) {
        None | Some(CommandLog::Whole) => {}
        Some(CommandLog::Lost) => {
            body = body.child(note("The agent saw only part of this output."));
        }
        Some(CommandLog::SavedAt(path)) => {
            let copy_key = format!("cmd-log:{id}");
            let copied = s.copied_code_block.as_deref() == Some(copy_key.as_str());
            let path = path.clone();
            body = body.child(
                row()
                    .w_full()
                    .gap(4.0)
                    .center_y()
                    .child(note("The agent saw only part of this output.").shrink().min_w(0.0))
                    .child(el().grow(1.0))
                    .child(
                        Button::new(if copied { "Copied" } else { "Copy log path" })
                            .control_size(ControlSize::Small)
                            .variant(ButtonVariant::Ghost)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                tx.copy(path.clone());
                                s.mark_code_block_copied(copy_key.clone());
                            })
                            .build(k)
                            .key(format!("cmd-log-copy/{id}")),
                    ),
            );
        }
    }
    body
}

/// Says that the detail of a row didn't load, and offers to try again.
pub(super) fn detail_failed(what: &str, error: &str, id: &str, k: &Kit) -> El {
    let retry_id = id.to_owned();
    row()
        .key(format!("detail-failed/{id}"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(format!("{what} {error}"))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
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
    let full = raw_output.to_owned();
    let toggle_id = id.to_owned();
    let bar = row()
        .key(format!("cmd-output-bar/{id}"))
        .w_full()
        .gap(4.0)
        .center_y()
        .child(text(count(total)).font(k.ty.small).color(c.text_faint).shrink_by(0.0))
        .child(el().grow(1.0))
        .children(cut.then(|| {
            Button::new(if all { "Show less".to_owned() } else { format!("Show all {}", count(total)) })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState| s.toggle_command_output(&toggle_id))
                .build(k)
                .key(format!("cmd-output-toggle/{id}"))
        }))
        .child(
            Button::new(if copied { "Copied" } else { "Copy all" })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(AnsiLog::parse(&full).plain_text());
                    s.mark_code_block_copied(copy_key.clone());
                })
                .build(k)
                .key(format!("cmd-output-copy/{id}")),
        );

    let mut body = col().key(format!("cmd-output/{id}")).w_full().gap(4.0).child(bar);
    // Stepping between matches scrolls to the first one, so only that one is keyed.
    let mut unkeyed = find.is_some_and(|find| find.current);
    let shown = if all { vec![Part::Lines(0..total)] } else { parts(total, failed, found) };
    for part in shown {
        body = body.child(match part {
            Part::Lines(range) => {
                // Read from the start, so that a color set earlier is still on, keeping the end.
                let mut log = AnsiLog::with_max_lines(range.len());
                log.push(&lines[..range.end].join("\n"));
                log.finish();
                let marks = find
                    .map(|find| find.in_text(&log.plain_text(), unkeyed, k))
                    .unwrap_or_default();
                unkeyed &= marks.is_empty();
                AnsiLogView::new(&log)
                    .plain()
                    .internal_scroll(false)
                    .style(k.ty.small.mono())
                    .wrap(true)
                    .text_highlights(marks)
                    .build(k)
                    .key(format!("cmd-output-lines/{id}/{}", range.start))
            }
            Part::Hidden(range) => {
                let toggle_id = id.to_owned();
                row()
                    .key(format!("cmd-output-hidden/{id}/{}", range.start))
                    .role("button")
                    .label(format!("Show {} that are hidden", count(range.len())))
                    .w_full()
                    .h(22.0)
                    .px(6.0)
                    .gap(8.0)
                    .radius(5.0)
                    .center_y()
                    .cursor(Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState| s.toggle_command_output(&toggle_id))
                    .child(
                        text(format!("{} hidden", count(range.len())))
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .shrink_by(0.0),
                    )
                    .child(el().grow(1.0).h(1.0).fill(c.border_weak))
            }
        });
    }
    body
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

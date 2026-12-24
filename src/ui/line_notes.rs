#![forbid(unsafe_code)]

//! Comments on lines of the open thread's diff: under their lines, and with the message that
//! takes them to the agent.

use rune::{Cursor, El, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit, TextArea};

use crate::app::{AppState, DIFF_NOTE_FIELD, DiffNote};
use crate::protocol::LineNote;
use crate::ui::theme::{
    ICON_DIFF, TabStop as _, close_icon_btn, meta_text, small_button, small_prose,
};

/// A comment under its lines of the diff, or the field it is written in.
pub(crate) fn note_card(s: &AppState, id: &str, k: &Kit) -> Option<El> {
    let c = &k.c;
    let card = col()
        .key(format!("diff-note/{id}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base);
    if let Some(open) = s.diff_note.as_ref().filter(|open| open.note.id == id) {
        return Some(
            card.on_escape(|s: &mut AppState, _| s.close_diff_note()).child(note_field(open, k)),
        );
    }
    let note = s.composer_line_notes.iter().find(|n| n.id == id)?;
    let (edit, remove) = (note.id.clone(), note.id.clone());
    let head = row()
        .key(format!("diff-note-head/{id}"))
        .w_full()
        .h(22.0)
        .gap(6.0)
        .center_y()
        .child(text("You").font(k.ty.ui_medium).color(c.text_strong))
        .child(meta_text("Goes with your next message", k).shrink().min_w(0.0).truncate())
        .child(el().grow(1.0))
        .child(
            small_button(format!("diff-note-remove/{id}"), "Remove", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState| s.remove_line_note(&remove))
                .build(k)
                .shrink_by(0.0),
        )
        .child(
            small_button(format!("diff-note-edit/{id}"), "Edit", ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.edit_line_note(&edit);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .shrink_by(0.0),
        );
    let words = text(note.text.clone())
        .key(format!("diff-note-text/{id}"))
        .w_full()
        .font(small_prose(k))
        .color(c.text_base)
        .wrap_anywhere()
        .selectable(true);
    Some(card.child(head).child(words))
}

fn note_field(open: &DiffNote, k: &Kit) -> El {
    let c = &k.c;
    let id = open.note.id.clone();
    let blank = open.body.text.trim().is_empty();
    // A new one has nothing to take away yet.
    let remove = if blank && open.note.text.is_empty() { "Cancel" } else { "Remove" };
    col()
        .key("diff-note-field")
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(c.bg_base)
                .border(1.0, if open.body.focused { c.border_focus } else { c.border_base })
                .child(
                    TextArea::new(&open.body)
                        .plain()
                        .width(None)
                        .label(format!("Comment on {}", open.note.label()))
                        .placeholder("Tell the agent about these lines")
                        .auto_grow(2, 8)
                        .return_inserts_newline(true)
                        .on_edit(|s: &mut AppState| s.diff_note_body())
                        .on_submit(|s: &mut AppState, _: &mut Tx| s.close_diff_note())
                        .build(k)
                        .grow(1.0)
                        .key(DIFF_NOTE_FIELD),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text("⌘↩ to add")
                        .key("diff-note-hint")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                )
                .child(
                    small_button("diff-note-discard", remove, ButtonVariant::Ghost)
                        .on_press(move |s: &mut AppState| s.remove_line_note(&id))
                        .build(k)
                        .shrink_by(0.0),
                )
                .child(
                    small_button("diff-note-add", "Add to message", ButtonVariant::Contrast)
                        .disabled(blank)
                        .on_press(|s: &mut AppState| s.close_diff_note())
                        .build(k)
                        .shrink_by(0.0),
                ),
        )
}

/// A comment that waits in the composer. A press shows its lines.
pub(crate) fn note_chip(note: &LineNote, k: &Kit) -> El {
    let c = &k.c;
    let label = note.label();
    let (show, remove) = (note.id.clone(), note.id.clone());
    row()
        .key(format!("composer-line-note/{}", note.id))
        .h(26.0)
        .px(8.0)
        .gap(5.0)
        .radius(7.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(
            row()
                .key(format!("composer-line-note-show/{}", note.id))
                .role("button")
                .label(format!("Show your comment on {label}: {}", note.text))
                .tab_stop(k)
                .max_w(360.0)
                .gap(5.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.show_line_note(&show, tx))
                .child(icon(&ICON_DIFF, 12.0).color(c.bg_accent))
                .child(
                    text(label)
                        .max_w(240.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    text(note.text.split_whitespace().collect::<Vec<_>>().join(" "))
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .child(
            close_icon_btn(16.0, "Remove comment", k)
                .key(format!("composer-line-note-rm/{}", note.id))
                .hover_fill(c.layer_03)
                .on_press(move |s: &mut AppState| s.remove_line_note(&remove)),
        )
}

#![forbid(unsafe_code)]

//! Where the user writes a comment on a pull request or an issue.

use rune::{El, TextEdit, Tx, row, text};
use rune_kit::{ButtonVariant, Kit, TextArea};

use crate::app::AppState;
use crate::ui::theme::{meta_font, small_button};

pub(crate) struct CommentBox<'a> {
    pub key: &'static str,
    pub input_key: &'static str,
    pub send_key: &'static str,
    pub edit: &'a TextEdit,
    pub edit_of: fn(&mut AppState) -> &mut TextEdit,
    pub send: fn(&mut AppState),
    pub is_sending: bool,
    /// Whether this comment or something else is on its way, which must be done first.
    pub is_busy: bool,
}

impl CommentBox<'_> {
    /// Puts the text field and the button below it on `card`.
    pub fn view(&self, card: El, k: &Kit) -> El {
        let c = &k.c;
        let (edit_of, send) = (self.edit_of, self.send);
        let input = TextArea::new(self.edit)
            .plain()
            .width(None)
            .placeholder("Add a comment…")
            .auto_grow(2, 8)
            .read_only(self.is_sending)
            .return_inserts_newline(true)
            .on_edit(edit_of)
            .on_submit(move |s: &mut AppState, _: &mut Tx| send(s))
            .build(k)
            .grow(1.0)
            .key(self.input_key);
        let field = row()
            .w_full()
            .px(10.0)
            .py(7.0)
            .radius(k.radius.md)
            .fill(c.bg_base)
            .border(1.0, if self.edit.focused { c.border_focus } else { c.border_base })
            .opacity(if self.is_sending { 0.6 } else { 1.0 })
            .child(input);
        let hint = text("⌘↩ to comment").grow(1.0).font(meta_font(k)).color(c.text_faint);
        let label = if self.is_sending { "Commenting…" } else { "Comment" };
        let button = small_button(self.send_key, label, ButtonVariant::Contrast)
            .disabled(self.is_busy || self.edit.text.trim().is_empty())
            .on_press(send)
            .build(k);
        card.key(self.key)
            .child(field)
            .child(row().w_full().gap(8.0).center_y().child(hint).child(button))
    }
}

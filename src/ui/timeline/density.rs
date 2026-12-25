#![forbid(unsafe_code)]

//! How tightly a conversation is set, from Settings → Customize → Chat text.

use std::rc::Rc;

use rune::TextStyle;
use rune_kit::markdown::TableShrink;
use rune_kit::{Kit, MarkdownStyle};

use crate::app::AppState;

/// Space between one message, work summary or checkpoint and the next.
pub(crate) fn message_gap(s: &AppState) -> f32 {
    if s.persisted.compact_chat { 6.0 } else { 12.0 }
}

/// Space above and below the text of a user's bubble.
pub(super) fn bubble_padding(s: &AppState) -> f32 {
    if s.persisted.compact_chat { 7.0 } else { 10.0 }
}

/// `k` with the conversation's text sizes. The rest of the app keeps its own.
pub(crate) fn chat_kit(s: &AppState, k: &Kit) -> Rc<Kit> {
    if !s.persisted.compact_chat {
        return crate::ui::custom::base_kit_rc(k);
    }
    crate::ui::custom::derived_kit_rc(k, crate::ui::custom::KIT_SLOT_CHAT_COMPACT, |k| {
        let mut k = k.clone();
        k.ty.body = TextStyle { size: 13.0, line_height: 19.0, ..k.ty.body };
        k.ty.mono = TextStyle { size: 12.0, line_height: 17.5, ..k.ty.mono };
        k
    })
}

/// Markdown style configured with the known column width (`text_w`) so wide tables lay out
/// columns cleanly and scroll horizontally when wider than the column, plus compact chat spacing
/// when enabled. `k` is the [`chat_kit`].
pub(super) fn markdown_style(s: &AppState, text_w: f32, k: &Kit) -> MarkdownStyle {
    let heading = |size: f32, lh: f32| TextStyle { size, weight: 600.0, line_height: lh, ..k.ty.body };
    let mut style = MarkdownStyle::from_kit(k)
        .text_width(text_w)
        .table_shrink(TableShrink::WidestFirst)
        .strong_weight(600.0)
        .list(24.0, 4.0)
        .heading_font(1, heading(18.0, 25.0))
        .heading_margin(1, 20.0, 8.0)
        .heading_font(2, heading(16.0, 23.0))
        .heading_margin(2, 16.0, 6.0)
        .heading_font(3, heading(15.0, 22.0))
        .heading_margin(3, 14.0, 5.0);
    for level in 4..=6 {
        style = style.heading_font(level, heading(14.0, 21.0)).heading_margin(level, 12.0, 4.0);
    }
    if !s.persisted.compact_chat {
        return style;
    }
    let body = k.ty.body;
    style = style
        .body_font(body)
        .paragraph_margin(0.0, 7.0)
        .list(22.0, 2.0)
        .list_margin(4.0, 7.0)
        .quote_margin(8.0, 8.0)
        .rule_margin(14.0, 14.0)
        .table_margin(6.0, 8.0)
        .image_margin(10.0, 10.0)
        .heading_font(1, heading(15.0, 21.0))
        .heading_margin(1, 16.0, 6.0)
        .heading_font(2, heading(14.0, 20.0))
        .heading_margin(2, 14.0, 5.0);
    for level in 3..=6 {
        style = style.heading_font(level, heading(13.0, 19.0)).heading_margin(level, 10.0, 4.0);
    }
    style
}

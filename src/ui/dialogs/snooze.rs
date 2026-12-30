#![forbid(unsafe_code)]

//! Typing when a snoozed thread wakes.

use jiff::Zoned;
use rune::{El, Tx, col, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};

use crate::app::{
    ActiveModal, AppState, SNOOZE_INPUT_KEY, SnoozeError, SnoozeTarget, describe_wake,
    parse_snooze_spec,
};
use crate::protocol::single_line_title;
use crate::ui::theme::{Button, field_kit, small_prose};

pub(super) fn mount_custom_snooze(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(asked) = s.custom_snooze.as_ref().filter(|_| s.active_modal == ActiveModal::CustomSnooze)
    else {
        return;
    };
    let c = &k.c;
    let (title, name) = match &asked.target {
        SnoozeTarget::Thread(id) => ("Snooze thread", s.thread_by_id(id).map(|t| t.title.clone())),
        SnoozeTarget::Group(id) => ("Snooze group", s.group_name(id)),
        SnoozeTarget::EnvThread {
            env_id, thread_id, ..
        } => (
            "Snooze thread",
            s.thread_in_env(env_id, thread_id).map(|t| t.title.clone()),
        ),
    };
    let now = Zoned::now();
    let wakes = parse_snooze_spec(&asked.input.text, &now);
    let (says, color) = match &wakes {
        Ok(at) => (format!("Wakes {}", describe_wake(at, &now)), c.text_base),
        Err(SnoozeError::Empty) => (SnoozeError::Empty.hint().to_owned(), c.text_muted),
        Err(why) => (why.hint().to_owned(), c.warning.fg),
    };
    let body = col()
        .w_full()
        .gap(8.0)
        .children(name.filter(|n| !n.trim().is_empty()).map(|name| {
            text(single_line_title(&name)).w_full().font(k.ty.ui).color(c.text_muted).truncate()
        }))
        .child(
            TextInput::new(&asked.input)
                .width(None)
                .placeholder("30m, 14:30, tomorrow 09:00…")
                .on_edit(AppState::custom_snooze_input)
                .on_submit(|s: &mut AppState, tx: &mut Tx| s.submit_custom_snooze(tx))
                .build(&field_kit(k))
                .w_full()
                .label("When to wake")
                .key(SNOOZE_INPUT_KEY),
        )
        .child(
            text(says).key("snooze-until-preview").w_full().font(small_prose(k)).color(color).wrap(),
        );
    Dialog::new("snooze-until", title)
        .open(true)
        .width(400.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(
            row()
                .gap(8.0)
                .child(
                    Button::new("Cancel")
                        .variant(ButtonVariant::Neutral)
                        .on_press(AppState::close_modals)
                        .build(k)
                        .press_on_return()
                        .key("snooze-until-cancel"),
                )
                .child(
                    Button::new("Snooze")
                        .variant(ButtonVariant::Contrast)
                        .disabled(wakes.is_err())
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.submit_custom_snooze(tx))
                        .build(k)
                        .press_on_return()
                        .key("snooze-until-submit"),
                ),
        )
        .on_close(AppState::close_modals)
        .build(k, layer);
}

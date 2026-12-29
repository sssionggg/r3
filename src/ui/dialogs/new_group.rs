#![forbid(unsafe_code)]

//! Naming a new sidebar group for a thread.

use rune::{El, Tx, col, row, text};
use rune_kit::{ButtonVariant, Dialog, Kit, TextInput};

use crate::app::{
    ActiveModal, AppState, MAX_THREAD_GROUP_NAME_CHARS, NEW_GROUP_INPUT_KEY, NewGroupResolution,
};
use crate::protocol::single_line_title;
use crate::ui::theme::{Button, field_kit, small_prose};

pub(super) fn mount_new_group(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(asked) = s
        .new_group_dialog
        .as_ref()
        .filter(|_| s.active_modal == ActiveModal::NewGroup)
    else {
        return;
    };
    let c = &k.c;
    let thread_title = s
        .thread_by_id(&asked.thread_id)
        .map(|t| t.title.clone())
        .filter(|n| !n.trim().is_empty());
    let resolved = s.resolve_new_group_name(&asked.thread_id, &asked.input.text);
    let (hint, can_submit, submit_label) = match &resolved {
        NewGroupResolution::Empty => (None, false, "Create group"),
        NewGroupResolution::TooLong => (
            Some((
                format!("Group name must be {MAX_THREAD_GROUP_NAME_CHARS} characters or fewer."),
                c.warning.fg,
            )),
            false,
            "Create group",
        ),
        NewGroupResolution::AlreadyMember(existing) => (
            Some((
                format!("Already in \"{}\".", AppState::group_label(existing)),
                c.text_muted,
            )),
            false,
            "Add to group",
        ),
        NewGroupResolution::JoinExisting(existing) => (
            Some((
                format!(
                    "Matches existing group \"{}\".",
                    AppState::group_label(existing)
                ),
                c.text_muted,
            )),
            true,
            "Add to group",
        ),
        NewGroupResolution::CreateNew(_) => (None, true, "Create group"),
    };
    let body = col()
        .w_full()
        .gap(8.0)
        .children(thread_title.map(|name| {
            text(single_line_title(&name))
                .w_full()
                .font(k.ty.ui)
                .color(c.text_muted)
                .truncate()
        }))
        .child(
            TextInput::new(&asked.input)
                .width(None)
                .placeholder("Group name")
                .on_edit(AppState::new_group_input)
                .on_submit(|s: &mut AppState, tx: &mut Tx| s.submit_new_group_dialog(tx))
                .build(&field_kit(k))
                .w_full()
                .label("Group name")
                .key(NEW_GROUP_INPUT_KEY),
        )
        .children(hint.map(|(says, color)| {
            text(says)
                .key("new-group-hint")
                .w_full()
                .font(small_prose(k))
                .color(color)
                .wrap()
        }));
    Dialog::new("new-group", "New group")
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
                        .key("new-group-cancel"),
                )
                .child(
                    Button::new(submit_label)
                        .variant(ButtonVariant::Contrast)
                        .disabled(!can_submit)
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.submit_new_group_dialog(tx))
                        .build(k)
                        .press_on_return()
                        .key("new-group-submit"),
                ),
        )
        .on_close(AppState::close_modals)
        .build(k, layer);
}

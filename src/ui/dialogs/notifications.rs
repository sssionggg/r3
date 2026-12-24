#![forbid(unsafe_code)]

//! What the banners said this session.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, ControlSize, Dialog, Kit};

use crate::app::{ActiveModal, AppState, Notification, Severity};
use crate::protocol::{format_relative_time, iso8601_utc_from_epoch_secs, single_line_title};
use crate::ui::theme::{Button, small_prose, status_dot};

fn item_row(s: &AppState, item: &Notification, k: &Kit) -> El {
    let c = &k.c;
    let (color, name) = match item.severity {
        Severity::Error => (c.danger.fg, "Error"),
        Severity::Notice => (c.info.fg, "Notice"),
    };
    let mut facts = vec![name.to_owned()];
    facts.push(match format_relative_time(&iso8601_utc_from_epoch_secs(item.at_secs)).as_str() {
        "now" => "just now".to_owned(),
        age => format!("{age} ago"),
    });
    if item.times > 1 {
        facts.push(format!("{} times", item.times));
    }
    let thread = s.notification_thread(item).map(str::to_owned);
    if let Some(thread) = thread.as_deref().and_then(|id| s.thread_by_id(id)) {
        facts.push(single_line_title(&thread.title));
    }
    let id = item.id;
    let copied = s.notifications.copied() == Some(id);
    let buttons = row()
        .gap(6.0)
        .center_y()
        .shrink_by(0.0)
        .children(thread.map(|thread| {
            Button::new("Go to thread")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_listed_thread(&thread);
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .press_on_return()
                .key(format!("notifications-thread/{id}"))
        }))
        .child(
            Button::new(if copied { "Copied" } else { "Copy" })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.copy_notification(id, tx))
                .build(k)
                .press_on_return()
                .key(format!("notifications-copy/{id}")),
        );
    row()
        .key(format!("notifications-item/{id}"))
        .w_full()
        .px(12.0)
        .py(9.0)
        .gap(10.0)
        .items_start()
        .radius(10.0)
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(row().pt(6.0).shrink_by(0.0).child(status_dot(color)))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(item.message.clone())
                        .w_full()
                        .font(small_prose(k))
                        .color(c.text_base)
                        .selectable(true)
                        .wrap(),
                )
                .child(
                    text(facts.join(" · "))
                        .w_full()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                ),
        )
        .child(buttons)
}

pub(super) fn mount_notifications(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::Notifications {
        return;
    }
    let c = &k.c;
    let empty = s.notifications.is_empty();
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Errors and notices since r3 started, newest first.")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(small_prose(k))
                .color(c.text_muted)
                .wrap(),
        )
        .children((!empty).then(|| {
            Button::new("Clear all")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|s: &mut AppState| s.notifications.clear())
                .build(k)
                .press_on_return()
                .shrink_by(0.0)
                .key("notifications-clear")
        }));
    let list = if empty {
        col()
            .key("notifications-empty")
            .w_full()
            .py(28.0)
            .center()
            .child(text("Nothing yet").font(k.ty.ui_medium).color(c.text_muted))
    } else {
        col()
            .key("notifications-list")
            .w_full()
            .gap(8.0)
            .children(s.notifications.entries().map(|item| item_row(s, item, k)))
    };
    Dialog::new("notifications", "Notifications")
        .open(true)
        .width(600.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(col().w_full().gap(12.0).child(head).child(list))
        .footer(
            row().w_full().child(el().grow(1.0)).child(
                Button::new("Done")
                    .variant(ButtonVariant::Neutral)
                    .on_press(AppState::close_modals)
                    .build(k)
                    .press_on_return()
                    .key("notifications-close"),
            ),
        )
        .on_close(AppState::close_modals)
        .build(k, layer);
}

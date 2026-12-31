#![forbid(unsafe_code)]

//! The approvals inbox: everything that waits on the user, from every thread. It leads to where
//! each is answered and answers nothing itself, so it can't be mistaken for the request.

use rune::{Color, El, Tx, col, el, icon, row, text};
use rune_kit::{ButtonVariant, ControlSize, Dialog, Kit};

use crate::app::{ActiveModal, AppState, AttentionItem, AttentionKind};
use crate::protocol::sanitize_for_security_display;
use crate::ui::theme::{Button, ICON_CHECK_CIRCLE, small_prose, status_dot};

fn color(kind: AttentionKind, k: &Kit) -> Color {
    match kind {
        AttentionKind::Failed => k.c.danger.fg,
        AttentionKind::Approval | AttentionKind::Unloaded => k.c.warning.fg,
        AttentionKind::PlanReady => k.c.text_accent,
        _ => k.c.info.fg,
    }
}

fn item_row(s: &AppState, item: &AttentionItem, k: &Kit) -> El {
    let c = &k.c;
    let key = item.key();
    let (raw_source, raw_title) = s.attention_source(item);
    let source = sanitize_for_security_display(&raw_source).0;
    let title = sanitize_for_security_display(&raw_title).0;
    let mut what = sanitize_for_security_display(&item.what).0;
    if !source.is_empty() {
        what = format!("{what} · {source}");
    }
    let mut words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(3.0)
        .child(text(title.clone()).w_full().font(k.ty.ui_medium).color(c.text_strong).truncate())
        .child(text(what).w_full().font(k.ty.small_medium).color(color(item.kind, k)).truncate());
    if !item.summary.is_empty() {
        let is_command = item.kind == AttentionKind::Approval;
        let summary = sanitize_for_security_display(&item.summary).0;
        words = words.child(
            text(summary.clone())
                .w_full()
                .font(if is_command { k.ty.small.mono() } else { small_prose(k) })
                .color(c.text_muted)
                .truncate()
                .help_when_truncated(summary),
        );
    }

    let mut buttons = row().gap(6.0).center_y().shrink_by(0.0);
    if item.sending {
        buttons = buttons.child(text("Sending…").font(k.ty.small).color(c.text_faint));
    } else if item.kind == AttentionKind::Approval {
        let review = item.clone();
        buttons = buttons.child(
            Button::new("Review")
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Contrast)
                .disabled(!s.can_respond())
                .on_press(move |s: &mut AppState, tx: &mut Tx| s.review_attention_item(&review, tx))
                .build(k)
                .press_on_return()
                .label(format!("Review: {}, {title}", item.what))
                .key(format!("approvals-inbox-review/{key}")),
        );
    }
    let jump = item.clone();
    let there = match item.kind {
        AttentionKind::Workflow => "Open automations",
        AttentionKind::PlanReady => "Review plan",
        AttentionKind::Unloaded | AttentionKind::Failed => "Open thread",
        _ => "Jump to thread",
    };
    buttons = buttons.child(
        Button::new(there)
            .control_size(ControlSize::Small)
            .variant(ButtonVariant::Outline)
            .on_press(move |s: &mut AppState, tx: &mut Tx| s.open_attention_item(&jump, tx))
            .build(k)
            .press_on_return()
            .label(format!("{there}: {title}"))
            .key(format!("approvals-inbox-jump/{key}")),
    );

    row()
        .key(format!("approvals-inbox-item/{key}"))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(10.0)
        .radius(10.0)
        .center_y()
        .fill(c.layer_02)
        .border(1.0, c.border_weak)
        .child(status_dot(color(item.kind, k)).shrink_by(0.0))
        .child(words)
        .child(buttons)
}

pub(super) fn mount_approvals_inbox(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::ApprovalsInbox {
        return;
    }
    let c = &k.c;
    let items = s.attention_items();
    let body = if items.is_empty() {
        col()
            .key("approvals-inbox-empty")
            .w_full()
            .py(28.0)
            .gap(8.0)
            .center()
            .child(icon(&ICON_CHECK_CIRCLE, 22.0).color(c.success.fg))
            .child(
                text("All clear — no threads waiting on you").font(k.ty.ui_medium).color(c.text_base),
            )
    } else {
        col()
            .key("approvals-inbox-list")
            .w_full()
            .gap(8.0)
            .children(items.iter().map(|item| item_row(s, item, k)))
    };
    Dialog::new("approvals-inbox", "Approvals inbox")
        .open(true)
        .width(640.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(match items.len() {
                        0 => String::new(),
                        1 => "1 thing needs you".to_owned(),
                        n => format!("{n} things need you"),
                    })
                    .font(k.ty.small)
                    .color(c.text_muted),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Done")
                        .variant(ButtonVariant::Neutral)
                        .on_press(AppState::close_modals)
                        .build(k)
                        .press_on_return()
                        .key("approvals-inbox-close"),
                ),
        )
        .on_close(AppState::close_modals)
        .build(k, layer);
}

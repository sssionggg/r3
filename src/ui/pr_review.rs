#![forbid(unsafe_code)]

//! Writing a review: the comments under the lines of a diff, the dialog that sends them, and the
//! question before a pull request is closed.

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{
    ButtonVariant, Callout, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Placement,
    TextArea,
};

use crate::app::{
    AppState, LINE_COMMENT_FIELD, LineComment, OpenPullRequestView, REVIEW_SUMMARY_FIELD,
    ReviewPlan,
};
use crate::protocol::ReviewVerdict;
use crate::ui::pr_detail_view::{PrGate, host_name, pr_markdown_memo, view_state, view_title};
use crate::ui::theme::{
    Button, ICON_MORE_HORIZONTAL, count_label, field_kit, h_rule, icon_tooltip, meta_text,
    segmented, small_button,
};

/// The height that the comments in the dialog share before they scroll.
const COMMENTS_H: f32 = 260.0;

/// An unsent comment under its lines of the diff, or the field it is written in.
pub(crate) fn line_comment_card(
    s: &AppState,
    view: &OpenPullRequestView,
    comment: &LineComment,
    k: &Kit,
) -> El {
    let c = &k.c;
    let sending = s.pr_reviews.is_sending(&view.key);
    let card = col()
        .key(format!("pr-line-comment/{}", comment.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(10.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base);
    if s.pr_reviews.is_writing_comment(&comment.id) {
        return card
            .on_escape(|s: &mut AppState, _| s.close_line_comment())
            .child(comment_field(comment, k));
    }
    let head = row()
        .w_full()
        .h(22.0)
        .gap(6.0)
        .center_y()
        .child(text("You").font(k.ty.ui_medium).color(c.text_strong))
        .child(meta_text(if sending { "Sending…" } else { "Not sent yet" }, k))
        .child(el().grow(1.0))
        .children((!sending).then(|| remove_button(&view.key, comment, k)))
        .children((!sending).then(|| {
            let id = comment.id.clone();
            small_button(
                format!("pr-line-comment-edit/{}", comment.id),
                "Edit",
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.write_line_comment(&id);
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
        }));
    card.child(head).child(pr_markdown_memo(
        format!("pr-md/line/{}", comment.id),
        comment.body.text.trim(),
        656.0,
        k,
    ))
}

fn remove_button(key: &str, comment: &LineComment, k: &Kit) -> El {
    let (key, id) = (key.to_owned(), comment.id.clone());
    small_button(
        format!("pr-line-comment-remove/{}", comment.id),
        "Remove",
        ButtonVariant::Ghost,
    )
    .on_press(move |s: &mut AppState| s.remove_line_comment(&key, &id))
    .build(k)
}

fn comment_field(comment: &LineComment, k: &Kit) -> El {
    let c = &k.c;
    let id = comment.id.clone();
    let blank = comment.body.text.trim().is_empty();
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .fill(c.bg_base)
                .border(1.0, if comment.body.focused { c.border_focus } else { c.border_base })
                .child(
                    TextArea::new(&comment.body)
                        .plain()
                        .width(None)
                        .label(format!("Comment on {}", comment.place()))
                        .placeholder("Write a comment")
                        .auto_grow(2, 8)
                        .return_inserts_newline(true)
                        .on_edit(|s: &mut AppState| s.line_comment_body())
                        .on_submit(|s: &mut AppState, _: &mut Tx| s.close_line_comment())
                        .build(k)
                        .grow(1.0)
                        .key(LINE_COMMENT_FIELD),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text("⌘↩ to add. It’s sent with your review.")
                        .key("pr-line-comment-hint")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                )
                .child(
                    small_button(
                        "pr-line-comment-discard",
                        if blank { "Cancel" } else { "Remove" },
                        ButtonVariant::Ghost,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(key) = s.active_pr_view.as_ref().map(|v| v.key.clone()) {
                            s.remove_line_comment(&key, &id);
                        }
                    })
                    .build(k),
                )
                .child(
                    small_button("pr-line-comment-add", "Add to review", ButtonVariant::Contrast)
                        .disabled(blank)
                        .on_press(|s: &mut AppState| s.close_line_comment())
                        .build(k),
                ),
        )
}

/// Opens the review of the pull request in view, with how many comments wait in it.
pub(crate) fn review_button(
    s: &AppState,
    view: &OpenPullRequestView,
    gate: &PrGate,
    k: &Kit,
) -> Option<El> {
    let waiting = s.pr_reviews.comments(&view.key).len();
    let started = s.pr_reviews.is_started(&view.key);
    if gate.verdicts.is_empty() && !started {
        return None;
    }
    let label = if s.pr_reviews.is_sending(&view.key) {
        "Sending review…".to_owned()
    } else if waiting > 0 {
        format!("Finish review ({waiting})")
    } else if started {
        "Finish review".to_owned()
    } else if gate.verdicts == [ReviewVerdict::Comment] {
        "Comment…".to_owned()
    } else {
        // "Review PR" beside it has an agent do it.
        "Write review…".to_owned()
    };
    Some(
        Button::new(label)
            .variant(if started { ButtonVariant::Contrast } else { ButtonVariant::Outline })
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.open_pr_review(None);
                s.apply_pending_layout_effects(tx);
            })
            .build(k)
            .key("pr-page-review"),
    )
}

/// Lists what else can be done to the pull request in view, when there is anything.
pub(crate) fn more_button(gate: &PrGate, compact: bool, k: &Kit) -> Option<El> {
    if gate.verdicts.is_empty() && !gate.can_close {
        return None;
    }
    let key = if compact { "pr-view-more" } else { "pr-page-more" };
    let mut button = IconButton::new(&ICON_MORE_HORIZONTAL)
        .variant(IconButtonVariant::GhostMuted)
        .label("More actions")
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            crate::ui::native_menus::open_pr_more_menu(s, key, tx);
        });
    if compact {
        button = button.control_size(ControlSize::Small);
    }
    Some(icon_tooltip(button.build(k), key, "More actions", None, Placement::Bottom))
}

/// Opens a closed pull request again.
pub(crate) fn reopen_button(
    view: &OpenPullRequestView,
    gate: &PrGate,
    compact: bool,
    k: &Kit,
) -> Option<El> {
    let label = if view.action_busy.as_deref() == Some("reopen-pr") {
        "Reopening…"
    } else {
        "Reopen"
    };
    let press = |s: &mut AppState| s.reopen_active_pr();
    let busy = view.action_busy.is_some();
    gate.can_reopen.then(|| {
        if compact {
            small_button("pr-view-reopen", label, ButtonVariant::Outline)
                .disabled(busy)
                .on_press(press)
                .build(k)
        } else {
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .disabled(busy)
                .on_press(press)
                .build(k)
                .key("pr-page-reopen")
        }
    })
}

fn listed_comment(plan: &ReviewPlan, comment: &LineComment, k: &Kit) -> El {
    let c = &k.c;
    let mut head = row().w_full().h(22.0).gap(4.0).center_y().child(
        text(comment.place())
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.small.mono())
            .color(c.text_muted)
            .truncate_head(),
    );
    if !plan.sending {
        let (key, id) = (plan.key.clone(), comment.id.clone());
        head = head.child(if comment.outdated {
            small_button(
                format!("confirm-pr-review-move/{}", comment.id),
                "Move to summary",
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState| s.move_line_comment_to_summary(&key, &id))
            .build(k)
        } else {
            small_button(
                format!("confirm-pr-review-show/{}", comment.id),
                "Show",
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| s.show_line_comment(&id, tx))
            .build(k)
        });
        let (key, id) = (plan.key.clone(), comment.id.clone());
        head = head.child(
            small_button(
                format!("confirm-pr-review-remove/{}", comment.id),
                "Remove",
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState| s.remove_line_comment(&key, &id))
            .build(k),
        );
    }
    col()
        .key(format!("confirm-pr-review-comment/{}", comment.id))
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(4.0)
        .child(head)
        .children(comment.outdated.then(|| {
            text("These lines changed since you wrote this.")
                .font(k.ty.small)
                .color(c.warning.fg)
                .wrap()
        }))
        .child(pr_markdown_memo(
            format!("pr-md/review-confirm/{}", comment.id),
            comment.body.text.trim(),
            448.0,
            k,
        ))
}

fn verdict_picker(plan: &ReviewPlan, k: &Kit) -> El {
    let options: Vec<(&'static str, &'static str, ReviewVerdict)> = plan
        .verdicts
        .iter()
        .map(|verdict| {
            let key = match verdict {
                ReviewVerdict::Comment => "confirm-pr-review-as/comment",
                ReviewVerdict::Approve => "confirm-pr-review-as/approve",
                ReviewVerdict::RequestChanges => "confirm-pr-review-as/request-changes",
            };
            (key, verdict.label(), *verdict)
        })
        .collect();
    segmented(
        "confirm-pr-review-as",
        &options,
        plan.verdict,
        |s: &mut AppState, verdict, _| s.set_review_verdict(verdict),
        k,
    )
}

pub fn mount_pr_review(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(plan) = s.review_plan() else {
        return;
    };
    let (Some(view), Some(draft)) = (s.pr_view(&plan.key), s.pr_reviews.draft(&plan.key)) else {
        return;
    };
    let c = &k.c;
    let mut body = col().w_full().gap(14.0).child(
        text(view_title(view).to_owned()).font(k.ty.ui).color(c.text_muted).truncate(),
    );
    if plan.verdicts.len() > 1 {
        body = body.child(verdict_picker(&plan, k));
    }
    body = body.child(
        TextArea::new(&draft.summary)
            .width(None)
            .label("Summary")
            .placeholder(match plan.verdict {
                ReviewVerdict::Approve => "Summary (optional)",
                ReviewVerdict::Comment => "Write a comment",
                ReviewVerdict::RequestChanges => "What needs to change?",
            })
            .auto_grow(3, 8)
            .read_only(plan.sending)
            .return_inserts_newline(true)
            .on_edit(|s: &mut AppState| s.review_summary())
            .on_submit(|s: &mut AppState, _: &mut Tx| s.submit_pr_review())
            .build(&field_kit(k))
            .key(REVIEW_SUMMARY_FIELD)
            .w_full(),
    );
    if !draft.comments.is_empty() {
        let mut list = col().w_full();
        for (i, comment) in draft.comments.iter().enumerate() {
            if i > 0 {
                list = list.child(h_rule(k));
            }
            list = list.child(listed_comment(&plan, comment, k));
        }
        body = body.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(format!(
                        "{} on lines, sent with it",
                        count_label(draft.comments.len(), "comment", "comments"),
                    ))
                    .key("confirm-pr-review-count")
                    .font(k.ty.small_medium)
                    .color(c.text_muted),
                )
                .child(
                    col()
                        .key("confirm-pr-review-comments")
                        .w_full()
                        .max_h(COMMENTS_H)
                        .radius(k.radius.md)
                        .border(1.0, c.border_base)
                        .clip_rounded(k.radius.md)
                        .scroll(ScrollSpec::default())
                        .child(list),
                ),
        );
    }
    if let Some(error) = &plan.lines_unchecked {
        body = body.child(
            Callout::warning()
                .title("Couldn’t read the changed files")
                .description(error.clone())
                .action(
                    small_button(
                        "confirm-pr-review-retry-diff",
                        "Try again",
                        ButtonVariant::Neutral,
                    )
                    .on_press(|s: &mut AppState| s.retry_active_pr_diff())
                    .build(k),
                )
                .build(k)
                .key("confirm-pr-review-unchecked"),
        );
    }
    if let Some(error) = &plan.error {
        body = body.child(
            Callout::danger()
                .description(error.clone())
                .build(k)
                .key("confirm-pr-review-error"),
        );
    }

    let send = match (plan.sending, plan.verdict) {
        (true, _) => "Sending…",
        (false, ReviewVerdict::Comment) => "Send comment",
        (false, ReviewVerdict::Approve) => "Approve",
        (false, ReviewVerdict::RequestChanges) => "Request changes",
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(plan.blocked.clone().unwrap_or_else(|| "⌘↩".to_owned()))
                .key("confirm-pr-review-hint")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(if plan.blocked.is_some() { c.text_muted } else { c.text_faint })
                .truncate(),
        )
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Neutral)
                .on_press(AppState::close_pr_review)
                .build(k)
                .press_on_return()
                .key("confirm-pr-review-close"),
        )
        .child(
            Button::new(send)
                .variant(ButtonVariant::Contrast)
                .disabled(plan.sending || plan.blocked.is_some())
                .on_press(AppState::submit_pr_review)
                .build(k)
                .press_on_return()
                .key("confirm-pr-review-send"),
        );
    Dialog::new("confirm-pr-review", format!("Review #{} on {}", plan.number, plan.host))
        .open(true)
        .width(580.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::close_pr_review)
        .build(k, layer);
}

pub fn mount_confirm_close_pr(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(view) = s.closing_pr() else {
        return;
    };
    let still_open = view_state(view).eq_ignore_ascii_case("open");
    let reopens = view
        .detail
        .as_ref()
        .and_then(|d| d.capabilities.as_ref())
        .is_none_or(|c| c.actions.iter().any(|a| a == "reopen"));
    let body = if still_open && reopens {
        "Nothing is merged, and its branch stays. It can be reopened later.".to_owned()
    } else if still_open {
        format!(
            "Nothing is merged, and its branch stays. {} can’t reopen it later.",
            host_name(view)
        )
    } else {
        format!("It is {} already.", view_state(view).to_lowercase())
    };
    let mut footer = row().gap(8.0).child(
        Button::new("Cancel")
            .variant(ButtonVariant::Neutral)
            .on_press(AppState::cancel_close_pr)
            .build(k)
            .default_button()
            .press_on_return()
            .key("confirm-pr-close-cancel"),
    );
    if still_open {
        footer = footer.child(
            Button::new("Close pull request")
                .destructive()
                .on_press(AppState::confirm_close_pr)
                .build(k)
                .press_on_return()
                .key("confirm-pr-close-btn"),
        );
    }
    Dialog::new("confirm-pr-close", format!("Close #{} without merging?", view.number))
        .open(true)
        .width(420.0)
        .fit()
        .body_padded(true)
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(text(view_title(view).to_owned()).font(k.ty.ui_medium).color(k.c.text_base).wrap())
                .child(text(body).font(k.ty.ui).color(k.c.text_muted).wrap()),
        )
        .footer(footer)
        .on_close(AppState::cancel_close_pr)
        .build(k, layer);
}

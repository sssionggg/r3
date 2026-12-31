#![forbid(unsafe_code)]

use rune::{Color, Cursor, El, TextEdit, col, el, icon, row, text};
use rune_kit::{ButtonVariant, Kit, TextInput};

use super::items::{Feed, approval_title, request_header, request_state};
use crate::app::{AppState, QuestionDraft};
use crate::client::RuntimeKey;
use crate::protocol::{
    HIDDEN_CHARS_WARNING, TimelineItem, UserInputOption, UserInputQuestion,
    approval_has_hidden_chars, is_runtime_request_pending, sanitize_for_security_display,
};
use crate::ui::theme::{
    ICON_CHECK, ICON_COMPOSE, ICON_SHIELD, key_cap_mono, small_button,
};

pub(super) fn request_card(
    s: &AppState,
    feed: Feed<'_>,
    item: &TimelineItem,
    k: &Kit,
) -> El {
    let c = &k.c;
    let thread = feed.thread;
    let (id, request_id, status, title) = match item {
        TimelineItem::ApprovalRequest(req) => {
            (&req.id, &req.request_id, &req.status, approval_title(&req.request_kind))
        }
        TimelineItem::UserInputRequest {
            id,
            request_id,
            status,
            questions,
            ..
        } => (
            id,
            request_id,
            status,
            if questions.len() == 1 {
                "Question from the agent".to_owned()
            } else {
                format!("{} questions from the agent", questions.len())
            },
        ),
        _ => unreachable!(),
    };
    let key = RuntimeKey {
        thread_id: thread.map(|t| t.id.clone()).unwrap_or_default(),
        request_id: request_id.clone(),
    };
    let pending =
        is_runtime_request_pending(status) && !s.runtime_requests.dismissed.contains(&key);
    // The message box asks the same under the main column, and there only.
    let handled_by_composer = matches!(item, TimelineItem::UserInputRequest { .. })
        && pending
        && feed.main
        && s.is_chat_composer_mounted()
        && s.active_pending_user_input()
            .is_some_and(|(active_key, _, _, _)| active_key == key);
    let (enabled, state) = request_state(s, &key, status);
    let enabled = enabled && thread.is_some();
    let glyph = if matches!(item, TimelineItem::ApprovalRequest(_)) {
        &ICON_SHIELD
    } else {
        &ICON_COMPOSE
    };
    let mut card = super::items::request_card(id, pending && !handled_by_composer, k)
        .min_w(0.0)
        .child(request_header(glyph, title, pending, state, k));
    if let TimelineItem::ApprovalRequest(req) = item {
        let request_kind = &req.request_kind;
        card = card.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(8.0)
                .radius(k.radius.sm)
                .fill(c.bg_deep)
                .border(1.0, c.border_weak)
                .child(
                    text(sanitize_for_security_display(&req.prompt).0)
                        .w_full()
                        .min_w(0.0)
                        .font(if request_kind == "command" {
                            k.ty.small.mono()
                        } else {
                            k.ty.small
                        })
                        .color(c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                ),
        );
        if let Some(r) = req.reason.as_ref().filter(|r| !r.is_empty()) {
            card = card.child(
                text(sanitize_for_security_display(r).0)
                    .w_full()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap_anywhere(),
            );
        }
        if approval_has_hidden_chars(req) {
            card = card.child(
                text(HIDDEN_CHARS_WARNING)
                    .w_full()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.warning.fg)
                    .wrap(),
            );
        }
        if pending && enabled {
            card = card.child(
                row().child(
                    small_button(
                        format!("review-request/{request_id}"),
                        "Review request",
                        ButtonVariant::Contrast,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.review_approval_in_window(key.clone(), tx)
                    })
                    .build(k),
                ),
            );
        }
    } else if let TimelineItem::UserInputRequest {
        questions,
        answered_map,
        ..
    } = item
    {
        if handled_by_composer {
            let folded = s.runtime_requests.collapsed_questions.contains(&key);
            return card.child(if folded {
                row().child(
                    small_button(
                        format!("open-composer-question/{request_id}"),
                        "Answer in composer",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.runtime_requests.collapsed_questions.remove(&key);
                    })
                    .build(k),
                )
            } else {
                text("Answer below")
                    .key(format!("answer-below/{request_id}"))
                    .font(k.ty.small)
                    .color(c.text_muted)
            });
        }
        for q in questions {
            let mut question = col()
                .key(format!("question/{request_id}/{}", q.id))
                .w_full()
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text(q.question.clone())
                        .w_full()
                        .min_w(0.0)
                        .font(k.ty.ui)
                        .color(c.text_base)
                        .wrap_anywhere(),
                );
            if pending {
                question = question.child(answer_choices(s, &key, q, enabled, k));
            } else if let Some(ans) = answered_map.get(&q.id)
            {
                question = question.child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(6.0)
                        .items_start()
                        .child(
                            row()
                                .h(16.0)
                                .center_y()
                                .shrink_by(0.0)
                                .child(icon(&ICON_CHECK, 11.5).color(c.success.fg)),
                        )
                        .child(
                            text(ans.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small_medium)
                                .color(c.text_muted)
                                .wrap_anywhere(),
                        ),
                );
            }
            card = card.child(question);
        }
        if handled_by_composer && s.runtime_requests.collapsed_questions.contains(&key) {
            let key_expand = key.clone();
            card = card.child(
                row().child(
                    small_button(
                        format!("open-composer-question/{request_id}"),
                        "Answer in composer",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.runtime_requests.collapsed_questions.remove(&key_expand);
                    })
                    .build(k),
                ),
            );
        } else if pending && enabled && !handled_by_composer {
            let complete = s.runtime_requests.answers(&key, questions).is_some();
            card = card.child(
                row().key(format!("submit-row/{request_id}")).child(
                    small_button(
                        format!("submit-answers/{request_id}"),
                        if questions.len() == 1 {
                            "Submit answer"
                        } else {
                            "Submit answers"
                        },
                        ButtonVariant::Contrast,
                    )
                    .disabled(!complete)
                    .on_press(move |s: &mut AppState| s.submit_answers(key.clone()))
                    .build(k),
                ),
            );
        }
    }
    card
}

/// Shared selectable option row for agent `user_input_request` prompts, used both inline in the
/// timeline card (`composer_style = false`) and docked in the composer panel (`composer_style = true`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn question_option_row(
    row_key: String,
    req_key: RuntimeKey,
    q: &UserInputQuestion,
    opt: &UserInputOption,
    value: String,
    selected: bool,
    enabled: bool,
    shortcut: Option<String>,
    composer_style: bool,
    k: &Kit,
) -> El {
    let k = &crate::ui::custom::kit::solid(k);
    let c = &k.c;

    let indicator = if composer_style {
        let dot = el()
            .size(14.0, 14.0)
            .shrink_by(0.0)
            .radius(if q.multi_select { 3.5 } else { 7.0 })
            .fill(if selected {
                c.info.fg
            } else {
                Color::TRANSPARENT
            })
            .border(1.0, if selected { c.info.fg } else { c.border_strong })
            .center()
            .children(selected.then(|| {
                if q.multi_select {
                    icon(&ICON_CHECK, 10.0).color(c.bg_deep)
                } else {
                    el().size(5.5, 5.5).radius(3.0).fill(c.bg_deep)
                }
            }));
        row().h(16.0).center_y().shrink_by(0.0).child(dot)
    } else {
        el().size(14.0, 14.0)
            .shrink_by(0.0)
            .radius(if q.multi_select { 3.0 } else { 7.0 })
            .border(1.0, if selected { c.info.fg } else { c.text_faint })
            .center()
            .children(selected.then(|| icon(&ICON_CHECK, 11.0).color(c.info.fg)))
    };

    let mut label_text = text(opt.label.clone())
        .font(k.ty.small_medium)
        .color(if composer_style && selected {
            c.text_strong
        } else {
            c.text_base
        });
    label_text = if composer_style {
        label_text.wrap_anywhere()
    } else {
        label_text.wrap()
    };

    let desc_text = opt
        .description
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.eq_ignore_ascii_case(opt.label.trim()))
        .map(|d| {
            let t = text(d.to_owned()).font(k.ty.small).color(c.text_muted);
            if composer_style {
                t.wrap_anywhere()
            } else {
                t.wrap()
            }
        });

    let preview_text = composer_style
        .then(|| {
            opt.preview
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| {
                    text(p.to_owned())
                        .font(k.ty.small.mono())
                        .color(c.text_faint)
                        .wrap_anywhere()
                })
        })
        .flatten();

    let mut label_col = col().grow(1.0).min_w(0.0).gap(2.0);
    if composer_style {
        label_col = label_col.shrink();
    }
    label_col = label_col
        .child(label_text)
        .children(desc_text)
        .children(preview_text);

    let mut choice = row()
        .key(row_key)
        .w_full()
        .px(10.0)
        .py(if composer_style { 8.0 } else { 7.0 })
        .gap(if composer_style { 9.0 } else { 8.0 })
        .radius(if composer_style { 8.0 } else { k.radius.sm })
        .fill(if composer_style {
            if selected {
                c.info.bg.alpha(0.18)
            } else {
                c.layer_02.alpha(0.45)
            }
        } else if selected {
            c.bg_accent.alpha(0.12)
        } else {
            c.layer_02
        })
        .border(
            1.0,
            if composer_style {
                if selected {
                    c.info.fg.alpha(0.55)
                } else {
                    c.border_weak
                }
            } else if selected {
                c.bg_accent
            } else {
                c.border_weak
            },
        );
    choice = if composer_style {
        choice.items_start()
    } else {
        choice.center_y()
    };
    choice = choice.child(indicator).child(label_col);
    if let Some(sc) = shortcut {
        choice = choice.child(key_cap_mono(&sc, k));
    }

    if enabled {
        let qid = q.id.clone();
        let multiple = q.multi_select;
        let (return_key, return_qid, return_value) =
            (req_key.clone(), qid.clone(), value.clone());
        choice = choice
            .role("button")
            .focusable(true)
            .keyboard_focus_only()
            // Answering is the one thing to do here, so Tab reaches the choices even where the
            // system keeps it to text fields.
            .tab_always(true)
            .focus_ring(2.0, 0.0, c.border_focus)
            // Space picks. Return picks too, and on what is already picked sends/advances.
            .on_key(move |s: &mut AppState, ev, _| {
                if ev.key != rune::Key::Enter {
                    return false;
                }
                if selected {
                    if composer_style {
                        s.advance_or_submit_pending_question(return_key.clone());
                    } else {
                        s.submit_answers(return_key.clone());
                    }
                } else if composer_style {
                    s.select_pending_question_option(
                        return_key.clone(),
                        return_qid.clone(),
                        return_value.clone(),
                        multiple,
                        true,
                    );
                } else {
                    s.choose_answer(
                        return_key.clone(),
                        return_qid.clone(),
                        return_value.clone(),
                        multiple,
                    );
                }
                true
            })
            .cursor(Cursor::Pointer)
            .hover_fill(if composer_style {
                if selected {
                    c.info.bg.alpha(0.24)
                } else {
                    c.layer_02
                }
            } else if selected {
                c.bg_accent.alpha(0.18)
            } else {
                c.layer_03
            })
            .label(if selected {
                format!("{} (selected)", opt.label)
            } else {
                opt.label.clone()
            })
            .on_press(move |s: &mut AppState| {
                if composer_style {
                    s.select_pending_question_option(
                        req_key.clone(),
                        qid.clone(),
                        value.clone(),
                        multiple,
                        true,
                    );
                } else {
                    s.choose_answer(req_key.clone(), qid.clone(), value.clone(), multiple);
                }
            });
    }
    choice
}

fn answer_choices(
    s: &AppState,
    key: &RuntimeKey,
    q: &UserInputQuestion,
    enabled: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let draft = s
        .runtime_requests
        .drafts
        .get(key)
        .and_then(|d| d.get(&q.id));
    let mut list = col().w_full().gap(5.0);
    if q.multi_select {
        let hint = match q.min_selections {
            Some(n) => format!("Choose at least {n}"),
            None => "Choose all that apply".to_owned(),
        };
        list = list.child(text(hint).font(k.ty.small).color(c.text_muted));
    }
    for (i, opt) in q.options.iter().enumerate() {
        let value = opt.value.as_ref().unwrap_or(&opt.label).clone();
        let selected = draft.is_some_and(|d| d.selected(&value));
        if !enabled && !selected {
            list = list.child(
                text(opt.label.clone())
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap(),
            );
            continue;
        }
        list = list.child(question_option_row(
            format!("qopt/{}/{}/{i}", key.request_id, q.id),
            key.clone(),
            q,
            opt,
            value,
            selected,
            enabled,
            None,
            false,
            k,
        ));
    }
    if !enabled && let Some(QuestionDraft::Custom(edit)) = draft {
        list = list.child(
            text(edit.text.clone())
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        );
    }
    if enabled
        && q.allow_custom
        && !(q.multi_select && q.required == Some(true) && q.min_selections.is_some())
    {
        let qid = q.id.clone();
        let request = key.clone();
        let field = format!("qtext/{}/{qid}", key.request_id);
        if matches!(draft, Some(QuestionDraft::Custom(_)))
            || q.options.is_empty()
            || (draft.is_none() && q.initial_answer.is_some())
        {
            let initial = q.initial_answer.clone().unwrap_or_default();
            let fallback = TextEdit::new(&initial);
            let edit: &TextEdit = match draft {
                Some(QuestionDraft::Custom(edit)) => edit,
                _ => &fallback,
            };
            let submit = key.clone();
            list = list.child(
                TextInput::new(edit)
                    .width(None)
                    .placeholder("Your answer")
                    .on_submit(move |s: &mut AppState, _| s.submit_answers(submit.clone()))
                    .on_edit(move |s: &mut AppState| {
                        let answer = s
                            .runtime_requests
                            .drafts
                            .entry(request.clone())
                            .or_default()
                            .entry(qid.clone())
                            .or_insert_with(|| {
                                QuestionDraft::Custom(Box::new(TextEdit::new(&initial)))
                            });
                        if !matches!(answer, QuestionDraft::Custom(_)) {
                            *answer = QuestionDraft::Custom(Box::new(TextEdit::new(&initial)));
                        }
                        let QuestionDraft::Custom(edit) = answer else {
                            unreachable!()
                        };
                        edit
                    })
                    .build(k)
                    .key(field),
            );
        } else {
            list = list.child(
                row().child(
                    small_button(
                        format!("qother/{}/{}", key.request_id, q.id),
                        "Something else",
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                        s.runtime_requests
                            .drafts
                            .entry(request.clone())
                            .or_default()
                            .insert(
                                qid.clone(),
                                QuestionDraft::Custom(Box::new(TextEdit::new(""))),
                            );
                        tx.focus(field.clone(), false);
                    })
                    .build(k),
                ),
            );
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn render_approval_card(
        prompt: &str,
        reason: Option<&str>,
        viewport: (f32, f32),
    ) -> Runtime<AppState> {
        let mut s = AppState::new_with_fixtures();
        let tid = "thr-ws-backpressure".to_owned();
        s.select_thread(tid.clone());
        let items = s.timelines.get_mut(&tid).unwrap();
        let req = items
            .iter_mut()
            .find_map(|item| match item {
                TimelineItem::ApprovalRequest(req) => Some(req),
                _ => None,
            })
            .expect("fixture approval request");
        req.id = "apr-overflow-test".into();
        req.request_kind = "command".into();
        req.status = "completed".into();
        req.prompt = prompt.to_owned();
        req.reason = reason.map(str::to_owned);

        let mut rt = Runtime::new(s, crate::ui::view, viewport, Env::new(true, 1.0));
        rt.update(|_, _| {});
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        rt
    }

    #[test]
    fn approval_command_wraps_inside_card_without_overflow() {
        let prompt = concat!(
            "/bin/zsh -lc 'cat \"${XDG_CACHE_HOME:-$HOME/.cache}/r3-hub-github/",
            "00000000-0000-4000-8000-000000000001/send.jsonl\" && mv ",
            "\"${XDG_CACHE_HOME:-$HOME/.cache}/r3-hub-github/",
            "00000000-0000-4000-8000-000000000001/send.jsonl\" ",
            "\"${XDG_CACHE_HOME:-$HOME/.cache}/r3-hub-github/",
            "00000000-0000-4000-8000-000000000001/send.jsonl.done\"'\n",
            "cwd /workspace/example-repo"
        );
        let reason = "command_failed_with_an_extremely_long_unbroken_token_".repeat(4);
        let rt = render_approval_card(prompt, Some(&reason), (1100.0, 820.0));
        let elements = rt.elements();

        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("request/apr-overflow-test"))
            .expect("approval card should render");
        let prompt_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(prompt))
            .expect("approval prompt text should render");
        let reason_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(reason.as_str()))
            .expect("approval reason text should render");

        let card_right = card.rect[0] + card.rect[2];
        let prompt_right = prompt_el.rect[0] + prompt_el.rect[2];
        let reason_right = reason_el.rect[0] + reason_el.rect[2];

        assert!(
            prompt_right <= card_right - 14.0 - 10.0 + 0.5,
            "prompt {:?} overflows card {:?} (prompt_right={prompt_right}, max_inner_right={})",
            prompt_el.rect,
            card.rect,
            card_right - 24.0
        );
        assert!(
            prompt_el.rect[3] > 40.0,
            "long prompt should wrap across multiple lines, got height {}",
            prompt_el.rect[3]
        );
        assert!(
            reason_right <= card_right - 14.0 + 0.5,
            "reason {:?} overflows card {:?}",
            reason_el.rect,
            card.rect
        );
    }

    #[test]
    fn approval_unbroken_command_wraps_inside_narrow_card() {
        let prompt = format!("curl https://example.com/{}", "a".repeat(220));
        let rt = render_approval_card(&prompt, None, (800.0, 820.0));
        let elements = rt.elements();

        let card = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("request/apr-overflow-test"))
            .expect("approval card should render");
        let prompt_el = elements
            .iter()
            .find(|e| e.text.as_deref() == Some(prompt.as_str()))
            .expect("approval prompt text should render");

        let card_right = card.rect[0] + card.rect[2];
        let prompt_right = prompt_el.rect[0] + prompt_el.rect[2];

        assert!(
            prompt_right <= card_right - 14.0 - 10.0 + 0.5,
            "unbroken prompt {:?} overflows card {:?}",
            prompt_el.rect,
            card.rect
        );
        assert!(
            prompt_el.rect[3] > 40.0,
            "unbroken prompt should wrap across multiple lines, got height {}",
            prompt_el.rect[3]
        );
    }
}

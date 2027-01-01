#![forbid(unsafe_code)]

mod add_project;
mod attention;
mod commit;
mod github_onboarding;
mod palette;
mod connect;
mod peer_link;
mod new_group;
mod snooze;
pub(in crate::ui) mod settings;


use add_project::mount_add_project;
use connect::*;
use palette::*;
use settings::*;


use rune::{El, TextStyle, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, Dialog, DialogMetrics, Kit, TextInput};
use crate::app::{ActiveModal, AppState};
use crate::protocol::{
    HIDDEN_CHARS_WARNING, approval_has_hidden_chars, approval_revision_hash,
    sanitize_for_security_display,
};
use crate::ui::theme::{
    Button, elevate_overlay, field_kit, h_rule, loading_spinner, meta_font, meta_medium_font,
    small_prose,
};

/// The kit for everything over the scrim: dialogs stand on the floating surface behind a quiet
/// rim, with the corners of r3's other large panels. The fields in them are filled like the main
/// pane, where the sidebar's color would be a hole in the dialog.
pub(super) fn dialog_kit(k: &Kit) -> Kit {
    let mut k = k.clone();
    k.c.bg_base = k.c.bg_deep;
    k.metrics.dialog = Some(DialogMetrics {
        radius: k.radius.lg,
        fill: Some(k.c.surface_float),
        border_width: 1.0,
        border_color: Some(k.c.border_weak),
        ..DialogMetrics::kit(&k)
    });
    k
}

pub(super) fn field_label(label: &str, k: &Kit) -> El {
    text(label)
        .font(meta_medium_font(k))
        .color(k.c.text_muted)
}

pub(super) fn labeled_field(label: &str, input: El, k: &Kit) -> El {
    col()
        .w_full()
        .gap(5.0)
        .child(field_label(label, k))
        .child(input)
}

pub(super) fn mount_palette_overlay(
    key: &'static str,
    header: El,
    body: El,
    footer: El,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let c = &k.c;
    let card = col()
        .key(key)
        .role("dialog")
        .label(match key {
            "command-palette" => "Command palette",
            "add-project" => "Add project",
            _ => "New thread",
        })
        .modal_tx(true, |s: &mut AppState, tx| s.close_picker(tx))
        .w_full()
        .max_w((k.ty.ui.size * 46.0).clamp(600.0, 900.0))
        .min_h(0.0)
        .shrink()
        .radius(k.radius.lg)
        .fill(c.surface_float)
        .border(1.0, c.border_weak)
        .clip_rounded(k.radius.lg)
        .child(header.shrink_by(0.0))
        .child(h_rule(k).key(format!("{key}-header-div")))
        .child(body.min_h(0.0).shrink())
        .child(h_rule(k).key(format!("{key}-footer-div")))
        .child(
            footer
                .shrink_by(0.0)
                .scroll_x()
                .scroll_x_wheel(true)
                .scroll_edge_fade(crate::ui::theme::SCROLL_FADE),
        );

    let scrim = col()
        .key(format!("{key}-scrim"))
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(c.scrim)
        .items_center()
        .px(16.0)
        .pt(rune_kit::shell::toolbar_height(k) + 12.0)
        .pb(16.0)
        .child(elevate_overlay(card, k));

    layer.push(scrim);
}

pub fn mount_confirm_commit(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    commit::mount_confirm_commit(s, &dialog_kit(k), layer);
}

pub fn mount_dialogs(s: &AppState, k: &Kit, window: (f32, f32), layer: &mut Vec<El>) {
    // Settings has panes of its own, like the window's.
    let window_kit = k;
    let k = &dialog_kit(k);
    if let Some((switching, body)) = s.disconnect_prompt() {
        let (title, action) = if switching {
            ("Switch servers and discard unsaved work?", "Discard & switch")
        } else {
            ("Disconnect and discard unsaved work?", "Discard & disconnect")
        };
        Dialog::new("confirm-disconnect", title)
            .open(true)
            .width(440.0)
            .fit()
            .body_padded(true)
            .child(text(body).font(k.ty.ui).color(k.c.text_muted).wrap())
            .footer(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Cancel")
                            .variant(ButtonVariant::Neutral)
                            .on_press(AppState::cancel_disconnect)
                            .build(k)
                            .default_button()
                            .press_on_return()
                            .key("confirm-disconnect-cancel"),
                    )
                    .child(
                        Button::new(action)
                            .destructive()
                            .on_press(AppState::confirm_disconnect)
                            .build(k)
                            .press_on_return()
                            .key("confirm-disconnect-btn"),
                    ),
            )
            .on_close(AppState::cancel_disconnect)
            .build(k, layer);
        return;
    }
    if mount_guest_share_dialog(s, k, layer) {
        return;
    }
    if mount_thread_handoff_dialog(s, k, layer) {
        return;
    }
    mount_approval(s, None, k, layer);
    if s.active_modal == ActiveModal::PreparingScratch {
        Dialog::new("preparing-scratch", "Opening a scratch folder…")
            .open(true)
            .width(380.0)
            .fit()
            .body_padded(true)
            .child(
                row()
                    .gap(8.0)
                    .center_y()
                    .child(loading_spinner(14.0, k.c.text_muted))
                    .child(
                        text("Waiting for the connected server.")
                            .font(k.ty.ui)
                            .color(k.c.text_muted),
                    ),
            )
            .footer(
                Button::new("Cancel")
                    .on_press(AppState::close_modals)
                    .build(k)
                    .key("cancel-scratch"),
            )
            .on_close(AppState::close_modals)
            .build(k, layer);
        return;
    }
    attention::mount_approvals_inbox(s, k, layer);
    snooze::mount_custom_snooze(s, k, layer);
    new_group::mount_new_group(s, k, layer);
    mount_command_palette(s, k, layer);
    mount_new_thread(s, k, layer);
    mount_add_project(s, k, layer);
    mount_connect(s, k, layer);
    github_onboarding::mount_github_onboarding(s, k, window, layer);
    mount_settings(s, window_kit, window, layer);
    mount_wrapped_dialog(s, k, layer);
    peer_link::mount_peer_link_dialogs(s, k, layer);
}

fn format_wrapped_duration(ms: u64) -> String {
    if ms < 60_000 {
        return format!("{}s", ms / 1000);
    }
    let mins = ms / 60_000;
    if mins < 60 {
        return format!("{mins}m");
    }
    let hours = mins / 60;
    let rem_m = mins % 60;
    if hours < 24 {
        format!("{hours}h {rem_m:02}m")
    } else {
        let days = hours / 24;
        let rem_h = hours % 24;
        format!("{days}d {rem_h}h")
    }
}

fn mount_wrapped_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.active_modal != ActiveModal::Wrapped {
        return;
    }
    let c = &k.c;
    let mut body = col().w_full().gap(16.0);

    if let Some(err) = &s.wrapped_error {
        body = body.child(
            text(err.clone())
                .key("wrapped-error")
                .font(k.ty.ui)
                .color(c.danger.fg)
                .wrap(),
        );
    } else if s.wrapped_loading && s.wrapped_history.is_none() {
        body = body.child(
            row()
                .key("wrapped-loading")
                .py(28.0)
                .gap(8.0)
                .center()
                .child(loading_spinner(15.0, c.text_muted))
                .child(
                    text("Reading this year’s history…")
                        .font(k.ty.ui)
                        .color(c.text_muted),
                ),
        );
    } else if let Some(history) = s.wrapped_history.as_deref() {
        let sum = crate::protocol::WrappedSummary::from_history(history);
        let stat_card = |label: &str, value: String, sub: Option<String>| {
            let mut card = col()
                .grow(1.0)
                .flex_basis(140.0)
                .px(12.0)
                .py(10.0)
                .gap(3.0)
                .radius(k.radius.md)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(text(label).font(meta_font(k)).color(c.text_muted))
                .child(
                    text(value)
                        .font(TextStyle {
                            size: 20.0,
                            weight: 650.0,
                            line_height: 24.0,
                            ..k.ty.ui
                        })
                        .color(c.text_strong),
                );
            if let Some(sub) = sub {
                card = card.child(text(sub).font(meta_font(k)).color(c.text_faint));
            }
            card
        };

        let spend_str = sum
            .total_spend_usd
            .map(|usd| format!("${usd:.2}"))
            .unwrap_or_else(|| "—".to_owned());
        let peak_spend_sub = sum
            .peak_spend_day
            .as_ref()
            .map(|(day, usd)| format!("Peak ${usd:.2} on {day}"));
        let busiest_sub = sum
            .busiest_day
            .as_ref()
            .map(|(day, count)| format!("Peak {count} on {day}"));
        let settled_sub = (sum.settled_threads > 0)
            .then(|| format!("{} settled", sum.settled_threads));

        body = body.child(
            row()
                .key("wrapped-hero-stats")
                .w_full()
                .gap(10.0)
                .flex_wrap()
                .child(stat_card(
                    "Prompts sent",
                    crate::ui::theme::group_digits(sum.typed_prompts as u64),
                    busiest_sub,
                ))
                .child(stat_card(
                    "Threads",
                    crate::ui::theme::group_digits(sum.unique_threads as u64),
                    settled_sub,
                ))
                .child(stat_card(
                    "Active days",
                    crate::ui::theme::group_digits(sum.active_days as u64),
                    (sum.phone_prompts > 0)
                        .then(|| format!("{} from mobile", sum.phone_prompts)),
                ))
                .child(stat_card(
                    "Agent runtime",
                    format_wrapped_duration(sum.total_agent_ms),
                    (sum.delegated_tasks > 0)
                        .then(|| format!("{} delegated tasks", sum.delegated_tasks)),
                ))
                .child(stat_card("Estimated API spend", spend_str, peak_spend_sub)),
        );

        if !sum.top_models.is_empty() {
            let max_prompts = sum
                .top_models
                .iter()
                .map(|m| m.prompts)
                .max()
                .unwrap_or(1)
                .max(1) as f32;
            let mut models_col = col().key("wrapped-top-models").w_full().gap(8.0).child(
                text("Top models")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong),
            );
            for m in &sum.top_models {
                let pct = (m.prompts as f32 / max_prompts).clamp(0.04, 1.0);
                let meta = if m.spend_usd > 0.0 {
                    format!("{} prompts · ${:.2}", m.prompts, m.spend_usd)
                } else {
                    format!("{} prompts", m.prompts)
                };
                models_col = models_col.child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(m.name.clone())
                                        .font(k.ty.ui_medium)
                                        .color(c.text_base)
                                        .grow(1.0)
                                        .shrink()
                                        .truncate(),
                                )
                                .child(text(meta).font(meta_font(k)).color(c.text_muted)),
                        )
                        .child(
                            row()
                                .w_full()
                                .h(6.0)
                                .radius(3.0)
                                .fill(c.layer_02)
                                .child(
                                    el().w_frac(pct)
                                        .h(6.0)
                                        .radius(3.0)
                                        .fill(c.bg_accent),
                                ),
                        ),
                );
            }
            body = body.child(models_col);
        }

        if !sum.top_families.is_empty() {
            let mut fam_row = row().key("wrapped-families").w_full().gap(6.0).flex_wrap();
            for fam in &sum.top_families {
                let pct = (fam.share * 100.0).round() as u32;
                fam_row = fam_row.child(
                    row()
                        .px(9.0)
                        .py(4.0)
                        .gap(6.0)
                        .radius(999.0)
                        .fill(c.layer_01)
                        .border(1.0, c.border_weak)
                        .child(
                            text(crate::ui::theme::sentence_case(&fam.family))
                                .font(meta_medium_font(k))
                                .color(c.text_strong),
                        )
                        .child(
                            text(format!("{pct}%"))
                                .font(meta_font(k))
                                .color(c.text_muted),
                        ),
                );
            }
            body = body.child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(text("Model families").font(k.ty.ui_medium).color(c.text_strong))
                    .child(fam_row),
            );
        }

        if sum.total_prompts == 0 && sum.unique_threads == 0 {
            body = body.child(
                text("No history recorded on this server for this year yet.")
                    .font(k.ty.ui)
                    .color(c.text_muted),
            );
        }
    }

    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            Button::new(if s.wrapped_loading { "Refreshing…" } else { "Refresh" })
                .variant(ButtonVariant::Outline)
                .disabled(s.wrapped_loading)
                .on_press(|s: &mut AppState| s.load_wrapped_history())
                .build(k)
                .key("wrapped-refresh-btn"),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("Close")
                .variant(ButtonVariant::Contrast)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.close_modals();
                    s.apply_pending_layout_effects(tx);
                })
                .build(k)
                .key("wrapped-close-btn"),
        );

    Dialog::new("wrapped-dialog", "Year in review")
        .open(true)
        .width(620.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
        .on_close(|s: &mut AppState| s.close_modals())
        .build(k, layer);
}

/// Asks before a thread, project, or scheduled task is deleted. Sits over whatever asked.
///
/// Return cancels: the button that deletes answers to it only once the keyboard is on it.
pub fn mount_confirm_delete(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(prompt) = s.delete_prompt() else {
        return;
    };
    let k = &dialog_kit(k);
    let mut footer = row().gap(8.0).child(
        Button::new(if prompt.action.is_some() { "Cancel" } else { "Close" })
            .variant(ButtonVariant::Neutral)
            .on_press(AppState::cancel_delete)
            .build(k)
            .default_button()
            .press_on_return()
            .key("confirm-delete-cancel"),
    );
    if let Some(action) = prompt.action {
        footer = footer.child(
            Button::new(action)
                .destructive()
                .on_press(|s: &mut AppState, tx: &mut Tx| s.confirm_delete(tx))
                .build(k)
                .press_on_return()
                .key("confirm-delete-btn"),
        );
    }
    Dialog::new("confirm-delete", prompt.title)
        .open(true)
        .width(420.0)
        .fit()
        .body_padded(true)
        .child(text(prompt.body).font(k.ty.ui).color(k.c.text_muted).wrap())
        .footer(footer)
        .on_close(AppState::cancel_delete)
        .build(k, layer);
}

/// Asks before a thread goes back to a checkpoint, and what to do with the files on disk.
///
/// `popout` is the thread whose own window is being drawn, or `None` for the main window. The
/// question shows only in the window that asked it.
pub fn mount_confirm_rollback(
    s: &AppState,
    popout: Option<&str>,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let here = s.pending_rollback.as_ref().is_some_and(|pending| match popout {
        Some(thread_id) => pending.in_popout && pending.target.thread_id == thread_id,
        None => !pending.in_popout,
    });
    let Some(prompt) = s.rollback_prompt().filter(|_| here) else {
        return;
    };
    let k = &dialog_kit(k);
    let enabled = s.can_respond();
    // None of these is the bright default button: Return cancels, and that button would promise
    // it reverts. The one that also overwrites files on disk is red, and last as in a delete.
    let footer = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Neutral)
                .on_press(AppState::cancel_rollback)
                .build(k)
                .default_button()
                .press_on_return()
                .key("confirm-rollback-cancel"),
        )
        .child(
            Button::new("Revert & keep file changes")
                .variant(ButtonVariant::Outline)
                .disabled(!enabled)
                .on_press(|s: &mut AppState| s.confirm_rollback(false))
                .build(k)
                .press_on_return()
                .key("confirm-rollback-keep-files"),
        )
        .child(
            Button::new("Revert & restore files")
                .destructive()
                .disabled(!enabled)
                .on_press(|s: &mut AppState| s.confirm_rollback(true))
                .build(k)
                .press_on_return()
                .key("confirm-rollback-restore-files"),
        );
    Dialog::new("confirm-rollback", prompt.title)
        .open(true)
        .width(520.0)
        .fit()
        .body_padded(true)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(text(prompt.body).font(k.ty.ui).color(k.c.text_base).wrap())
                .child(text(prompt.files).font(k.ty.ui).color(k.c.text_muted).wrap()),
        )
        .footer(footer)
        .on_close(AppState::cancel_rollback)
        .build(k, layer);
}

fn mount_thread_handoff_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> bool {
    let Some(dialog) = s.thread_handoff_dialog.as_ref() else {
        return false;
    };
    let c = &k.c;
    let thread_name = s
        .thread_by_id(&dialog.thread_id)
        .map(|t| t.title.trim())
        .filter(|t| !t.is_empty())
        .map_or_else(|| "this thread".to_owned(), |t| format!("“{t}”"));

    let mut body = col().w_full().gap(10.0).child(
        text(format!(
            "Choose a linked machine to continue {thread_name}. Its conversation and workspace state move over the link."
        ))
        .font(small_prose(k))
        .color(c.text_muted)
        .wrap(),
    );

    if dialog.loading {
        body = body.child(
            row()
                .key("handoff-dialog-loading")
                .gap(8.0)
                .py(8.0)
                .center_y()
                .child(loading_spinner(14.0, c.text_muted))
                .child(text("Loading linked machines…").font(k.ty.ui).color(c.text_muted)),
        );
    } else if dialog.options.is_empty() && dialog.error.is_none() {
        body = body.child(
            text("No linked machines are available to move this thread to.")
                .font(k.ty.ui)
                .color(c.text_muted)
                .wrap(),
        );
    } else if !dialog.options.is_empty() {
        let mut env_list = col().w_full().gap(4.0);
        for opt in &dialog.options {
            let available = opt.reason.is_none();
            let selected = dialog.selected_env_id.as_deref() == Some(opt.environment_id.as_str());
            let eid = opt.environment_id.clone();
            let mut opt_row = row()
                .key(format!("handoff-env/{}", opt.environment_id))
                .role("button")
                .label(opt.label.clone())
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(k.radius.md)
                .center_y()
                .fill(if selected {
                    c.layer_02
                } else {
                    c.layer_01
                })
                .border(
                    1.0,
                    if selected {
                        c.border_strong
                    } else {
                        c.border_weak
                    },
                );
            if available {
                opt_row = opt_row
                    .cursor(rune::Cursor::Pointer)
                    .hover_fill(c.layer_02)
                    .on_press(move |s: &mut AppState| s.select_handoff_environment(&eid));
            }
            let mut info_col = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
                text(opt.label.clone())
                    .font(k.ty.ui_medium)
                    .color(if available { c.text_base } else { c.text_muted })
                    .truncate(),
            );
            if let Some(reason) = opt.reason.as_deref() {
                info_col = info_col.child(
                    text(reason.to_owned())
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .wrap(),
                );
            }
            opt_row = opt_row.child(info_col);
            env_list = env_list.child(opt_row);
        }
        body = body.child(env_list);

        if let Some(selected_opt) = dialog
            .selected_env_id
            .as_deref()
            .and_then(|eid| dialog.options.iter().find(|o| o.environment_id == eid))
            && !selected_opt.project_choices.is_empty()
        {
            let mut proj_col = col().w_full().gap(4.0).child(
                text("Destination project")
                    .font(k.ty.small_medium)
                    .color(c.text_muted),
            );
            for choice in &selected_opt.project_choices {
                let picked = dialog.selected_project_id.as_deref() == Some(choice.id.as_str());
                let pid = choice.id.clone();
                proj_col = proj_col.child(
                    row()
                        .key(format!("handoff-project/{}", choice.id))
                        .role("button")
                        .label(choice.title.clone())
                        .w_full()
                        .px(10.0)
                        .py(6.0)
                        .gap(6.0)
                        .radius(k.radius.sm)
                        .center_y()
                        .cursor(rune::Cursor::Pointer)
                        .fill(if picked { c.layer_02 } else { c.layer_01 })
                        .border(1.0, if picked { c.border_strong } else { c.border_weak })
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState| s.select_handoff_project(&pid))
                        .child(
                            text(choice.title.clone())
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .truncate(),
                        )
                        .child(
                            text(choice.workspace_root.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small.mono())
                                .color(c.text_faint)
                                .truncate(),
                        ),
                );
            }
            body = body.child(proj_col);
        }
    }

    if let Some(err) = dialog.error.as_deref() {
        body = body.child(text(err.to_owned()).font(k.ty.small).color(c.danger.fg).wrap());
    }

    let can_confirm = !dialog.loading
        && !dialog.submitting
        && dialog
            .selected_env_id
            .as_deref()
            .and_then(|eid| dialog.options.iter().find(|o| o.environment_id == eid))
            .is_some_and(|opt| {
                opt.reason.is_none()
                    && (opt.project_selection_required != Some(true)
                        || dialog
                            .selected_project_id
                            .as_deref()
                            .or(opt.project_id.as_deref())
                            .is_some_and(|p| !p.trim().is_empty()))
            });

    let footer = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Outline)
                .on_press(AppState::close_thread_handoff_dialog)
                .build(k)
                .key("handoff-dialog-cancel"),
        )
        .child(
            Button::new(if dialog.submitting { "Moving…" } else { "Move thread" })
                .variant(ButtonVariant::Contrast)
                .disabled(!can_confirm)
                .on_press(AppState::confirm_thread_handoff)
                .build(k)
                .press_on_return()
                .key("handoff-dialog-confirm"),
        );

    Dialog::new("handoff-dialog", "Move thread to another machine")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::close_thread_handoff_dialog)
        .build(k, layer);
    true
}

fn mount_guest_share_dialog(s: &AppState, k: &Kit, layer: &mut Vec<El>) -> bool {
    let Some(pending) = s.pending_guest_share.as_ref() else {
        return false;
    };
    let tid = pending.thread_id.clone();
    let thread_name = s
        .thread_by_id(&tid)
        .map(|t| t.title.trim())
        .filter(|t| !t.is_empty())
        .map_or_else(|| "this thread".to_owned(), |t| format!("“{t}”"));
    let existing_url = s.guest_share_url(&tid).map(str::to_owned);
    let has_share = s.thread_has_guest_share(&tid);
    let revoking = s.revoking_guest_shares.contains(&tid);
    let can_revoke = s.can_revoke_guest_link();

    let mut body = col().w_full().gap(10.0);
    let mut footer = row().gap(8.0);

    if has_share {
        let tid_revoke = tid.clone();
        body = body.child(
            text(format!(
                "Anyone with this link can watch {thread_name} over T3 Connect and propose \
                 messages for you to approve or dismiss. Links expire after 24 hours."
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        );
        if let Some(url) = existing_url.as_ref() {
            let share_edit = rune::TextEdit::new(url);
            let url_action = url.clone();
            body = body.child(
                TextInput::new(&share_edit)
                    .width(None)
                    .read_only(true)
                    .copy_button()
                    .on_action(move |s: &mut AppState, tx: &mut Tx| {
                        let _ = tx.copy_secret(
                            url_action.clone(),
                            std::time::Duration::from_secs(60),
                        );
                        s.set_notice_banner("Copied guest share link");
                    })
                    .build(&field_kit(k))
                    .key("confirm-guest-share-url"),
            );
        } else {
            body = body.child(
                text("A guest link is active for this thread. Its URL is only shown when created; create a new link to replace it, or revoke access now.")
                    .font(small_prose(k))
                    .color(k.c.text_muted)
                    .wrap(),
            );
        }
        if let Some(err) = pending.error.as_deref() {
            body = body.child(text(err.to_owned()).font(k.ty.small).color(k.c.danger.fg).wrap());
        }
        if can_revoke {
            footer = footer.child(
                Button::new(if revoking { "Revoking…" } else { "Revoke link" })
                    .destructive()
                    .disabled(revoking || pending.creating)
                    .on_press(move |s: &mut AppState| s.revoke_guest_share_for_thread(&tid_revoke))
                    .build(k)
                    .key("confirm-guest-share-revoke"),
            );
        }
        footer = footer.child(el().grow(1.0));
        if let Some(url_copy) = existing_url {
            footer = footer.child(
                Button::new("Copy link")
                    .variant(ButtonVariant::Contrast)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        let _ = tx.copy_secret(
                            url_copy.clone(),
                            std::time::Duration::from_secs(60),
                        );
                        s.set_notice_banner("Copied guest share link");
                    })
                    .build(k)
                    .key("confirm-guest-share-copy"),
            );
        } else if s.can_share_guest_link() {
            footer = footer.child(
                Button::new(if pending.creating {
                    "Creating…"
                } else {
                    "Replace link"
                })
                .variant(ButtonVariant::Contrast)
                .disabled(pending.creating || revoking)
                .on_press(AppState::confirm_create_guest_share)
                .build(k)
                .key("confirm-guest-share-create"),
            );
        }
        footer = footer.child(
            Button::new("Done")
                .variant(ButtonVariant::Neutral)
                .on_press(AppState::cancel_guest_share)
                .build(k)
                .default_button()
                .press_on_return()
                .key("confirm-guest-share-cancel"),
        );
    } else {
        body = body.child(
            text(format!(
                "Create a 24-hour guest link for {thread_name}? One unauthenticated browser \
                 can watch the conversation over T3 Connect and propose messages (which you must \
                 still approve before sending). Creating a new link replaces any previous link."
            ))
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap(),
        );
        if let Some(err) = pending.error.as_deref() {
            body = body.child(text(err.to_owned()).font(k.ty.small).color(k.c.danger.fg).wrap());
        }
        footer = footer
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Neutral)
                    .on_press(AppState::cancel_guest_share)
                    .build(k)
                    .default_button()
                    .press_on_return()
                    .key("confirm-guest-share-cancel"),
            )
            .child(
                Button::new(if pending.creating {
                    "Creating…"
                } else {
                    "Create guest link"
                })
                .variant(ButtonVariant::Contrast)
                .disabled(pending.creating || !s.can_share_guest_link())
                .on_press(AppState::confirm_create_guest_share)
                .build(k)
                .press_on_return()
                .key("confirm-guest-share-create"),
            );
    }

    Dialog::new("confirm-guest-share", "Share thread with guest")
        .open(true)
        .width(460.0)
        .fit()
        .body_padded(true)
        .child(body)
        .footer(footer)
        .on_close(AppState::cancel_guest_share)
        .build(k, layer);
    true
}

pub fn mount_approval(s: &AppState, popout: Option<&str>, k: &Kit, layer: &mut Vec<El>) {
    let review_key = match popout {
        Some(thread_id) => s.runtime_requests.popout_reviews.get(thread_id),
        None if s.active_modal == ActiveModal::ReviewApproval => {
            s.runtime_requests.review.as_ref()
        }
        None => return,
    };
    if popout.is_some() && review_key.is_none() {
        return;
    }
    let k = &dialog_kit(k);
    let request = review_key.and_then(|key| s.pending_request(key));
    let popout_owned = popout.map(str::to_owned);
    let mut body = col().w_full().gap(12.0);
    let mut footer = row().w_full().center_y().gap(8.0);
    if let Some(item @ crate::protocol::TimelineItem::ApprovalRequest(req)) = request {
        let (request_kind, prompt, reason, request_id, options) =
            (&req.request_kind, &req.prompt, &req.reason, &req.request_id, &req.options);
        let revision = approval_revision_hash(req);
        // What is shown has hidden characters written out. What is decided on is the prompt itself.
        let shown = |raw: &str| sanitize_for_security_display(raw).0;
        // Where it comes from, close above what it is.
        let mut asks = col().w_full().gap(4.0);
        if let Some(thread) = review_key.and_then(|rk| s.thread_by_id(&rk.thread_id)) {
            let project = s
                .project_for(&thread.project_id)
                .map(|p| crate::protocol::single_line_title(&p.title))
                .filter(|p| !p.is_empty());
            let title = crate::protocol::single_line_title(&thread.title);
            let title = if title.is_empty() { "New thread".to_owned() } else { title };
            let where_from = match project {
                Some(proj) => format!("{proj} · {title}"),
                None => title,
            };
            asks = asks.child(
                text(shown(&where_from))
                    .key("approval-review-source")
                    .w_full()
                    .font(meta_font(k))
                    .color(k.c.text_faint)
                    .truncate(),
            );
        }
        body = body
            .child(
                asks.child(
                    text(crate::ui::timeline::approval_title(request_kind))
                        .font(TextStyle { weight: 600.0, ..k.ty.body_medium })
                        .color(k.c.text_strong),
                ),
            )
            // Above the prompt, which can be long enough to push what follows it out of sight.
            .children(approval_has_hidden_chars(req).then(|| {
                text(HIDDEN_CHARS_WARNING).font(k.ty.ui).color(k.c.warning.fg).wrap()
            }))
            .child(
                col()
                    .w_full()
                    .min_w(0.0)
                    .px(12.0)
                    .py(10.0)
                    .radius(k.radius.md)
                    .fill(k.c.bg_deep)
                    .border(1.0, k.c.border_weak)
                    .child(
                        text(shown(prompt))
                            .key("review-command")
                            .w_full()
                            .min_w(0.0)
                            .selectable(true)
                            .font(TextStyle {
                                size: k.ty.ui.size,
                                line_height: k.ty.ui.line_height,
                                ..k.ty.mono
                            })
                            .color(k.c.text_base)
                            .wrap_anywhere(),
                    ),
            );
        if let Some(reason) = reason.as_ref().filter(|r| !r.is_empty()) {
            body = body.child(
                text(shown(reason))
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap_anywhere(),
            );
        }
        let missing = item.missing_command();
        if missing {
            body = body.child(text("The agent did not provide the command. Ask it to include the command before approving.")
                .font(k.ty.ui).color(k.c.warning.fg).wrap());
        }
        // Keep provider labels and warnings together, even for project-scoped choices.
        let mut actions = col().w_full().gap(6.0);
        // A press that began on the buttons of one version of the request can't end on those of the
        // next: they are inside another element then.
        footer = footer.key(format!("approval-choices/{revision:x}"));
        for (action, fallback, decision) in [
            ("cancel", "Cancel", "cancel"),
            ("decline", "Decline", "decline"),
            ("approve-always", "Always allow", "acceptAlways"),
            ("approve-session", "Allow for session", "acceptForSession"),
            ("approve", "Approve once", "accept"),
        ] {
            if !s.can_offer_approval(item, decision) {
                continue;
            }
            let option = options
                .as_ref()
                .and_then(|opts| opts.iter().find(|o| o.decision == decision));
            let label = shown(option.map_or(fallback, |o| o.label.as_str()));
            let reviewed = prompt.clone();
            let popout_decide = popout_owned.clone();
            let button = Button::new(label)
                .variant(match decision {
                    "accept" => ButtonVariant::Contrast,
                    _ => ButtonVariant::Outline,
                })
                .disabled(!s.can_respond() || (missing && decision.starts_with("accept")))
                .on_press(move |s: &mut AppState| {
                    s.decide_approval_in(popout_decide.as_deref(), decision, &reviewed, revision);
                    if popout_decide.is_none() {
                        s.resume_workspace_focus();
                    }
                })
                .build(k)
                .key(format!("{action}/{request_id}"));
            if let Some(option) = option {
                let mut choice = row().w_full().center_y().gap(8.0).child(button);
                if let Some(warning) = &option.warning {
                    choice = choice.child(
                        text(shown(warning))
                            .font(small_prose(k))
                            .color(k.c.warning.fg)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .wrap_anywhere(),
                    );
                }
                actions = actions.child(choice);
            } else {
                footer = footer.child(button);
                if decision == "decline" {
                    footer = footer.child(el().grow(1.0));
                }
            }
        }
        if options.is_some() {
            footer = footer.child(actions);
        }
    } else {
        body = body.child(
            text("This request is no longer pending.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    }
    let popout_close = popout_owned;
    Dialog::new("approval-review", "Review request")
        .open(true)
        .width(570.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .child(body)
        .footer(footer)
        .on_close(move |s: &mut AppState| {
            s.close_approval_review(popout_close.as_deref());
            if popout_close.is_none() {
                s.resume_workspace_focus();
            }
        })
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::RuntimeKey;
    use crate::protocol::{ApprovalOption, ApprovalRequestItem, TimelineItem};
    use rune::{Env, Runtime};

    fn request(s: &mut AppState) -> &mut ApprovalRequestItem {
        let items = s.timelines.get_mut("thr-ws-backpressure").unwrap();
        let req = items.iter_mut().find_map(|item| match item {
            TimelineItem::ApprovalRequest(req) => Some(req),
            _ => None,
        });
        req.unwrap()
    }

    /// The approval of the fixtures, changed and in review.
    fn reviewing(change: impl FnOnce(&mut ApprovalRequestItem)) -> Runtime<AppState> {
        let mut s = AppState::new_with_fixtures();
        let key =
            RuntimeKey { thread_id: "thr-ws-backpressure".into(), request_id: "req-42".into() };
        s.select_thread(key.thread_id.clone());
        change(request(&mut s));
        s.review_approval(key);
        let mut rt = Runtime::new(s, crate::ui::view, (1320.0, 820.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<AppState>) {
        rt.update(|_, _| {});
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn times_shown(rt: &Runtime<AppState>, wanted: &str) -> usize {
        rt.elements().iter().filter(|e| e.text.as_deref() == Some(wanted)).count()
    }

    #[test]
    fn hidden_characters_in_an_approval_are_written_out() {
        let rt = reviewing(|req| req.prompt = "cat notes.txt".into());
        // In the timeline and in the dialog over it.
        assert_eq!(times_shown(&rt, "cat notes.txt"), 2);
        assert_eq!(times_shown(&rt, HIDDEN_CHARS_WARNING), 0);

        let rt = reviewing(|req| {
            req.prompt = "cat \u{202E}txt.seton\u{200B}".into();
            req.reason = Some("To\u{E0041} read".into());
        });
        assert_eq!(times_shown(&rt, "cat ⟨U+202E⟩txt.seton⟨U+200B⟩"), 2);
        assert_eq!(times_shown(&rt, "To⟨U+E0041⟩ read"), 2);
        assert_eq!(times_shown(&rt, HIDDEN_CHARS_WARNING), 2);

        // What the choices say is part of it, also where only the dialog shows them.
        let rt = reviewing(|req| {
            req.options = Some(vec![ApprovalOption {
                decision: "accept".into(),
                label: "Run".into(),
                warning: Some("Safe\u{2066}".into()),
                scope: None,
            }]);
        });
        assert_eq!(times_shown(&rt, "Safe⟨U+2066⟩"), 1);
        assert_eq!(times_shown(&rt, HIDDEN_CHARS_WARNING), 2);
    }

    #[test]
    fn a_prompt_with_hidden_characters_is_decided_on_as_it_is() {
        let mut rt = reviewing(|req| req.prompt = "echo \u{200B}".into());
        rt.click("approve/req-42");
        settle(&mut rt);
        assert_eq!(rt.state.error_banner, None);
        assert!(!matches!(request(&mut rt.state).status.as_str(), "pending" | "waiting"));
    }

    #[test]
    fn a_press_cant_end_on_a_request_that_took_the_place_of_another() {
        for changes in [false, true] {
            let mut rt = reviewing(|_| {});
            let (x, y) = rt.find("approve/req-42").unwrap();
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            if changes {
                rt.update(|s, _| request(s).request_kind = "permission".into());
                rt.frame(1.0 / 60.0);
            }
            let (x, y) = rt.find("approve/req-42").unwrap();
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            let pending = matches!(request(&mut rt.state).status.as_str(), "pending" | "waiting");
            assert_eq!(pending, changes);
        }
    }

    #[test]
    fn review_dialog_wraps_long_command_inside_dialog_bounds() {
        let prompt = format!(
            "/bin/zsh -lc 'cat \"${{XDG_CACHE_HOME:-$HOME/.cache}}/{}/send.jsonl\"'",
            "x".repeat(160)
        );
        let rt = reviewing(|req| req.prompt = prompt.clone());
        let elements = rt.elements();
        let cmd = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("review-command"))
            .expect("review-command should render");
        // Dialog width is 570pt with body + box padding; command text must wrap well inside it.
        assert!(
            cmd.rect[2] <= 570.0 - 24.0,
            "review-command {:?} overflows 570pt dialog",
            cmd.rect
        );
        assert!(
            cmd.rect[3] > 24.0,
            "long review-command should wrap across multiple lines, got height {}",
            cmd.rect[3]
        );
    }
}

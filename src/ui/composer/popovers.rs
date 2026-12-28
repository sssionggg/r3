#![forbid(unsafe_code)]


use rune::{
    Color, Cursor, El, PointerButton, PointerEvent, ScrollSpec, Tx, col, el, icon, row, text,
};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit,
};

use crate::app::{
    AppState, ComposerMenuItem, ComposerTrigger,
    ComposerTriggerKind,
};
use crate::protocol::{
    PendingBackgroundTaskSummary, ThreadShell, TimelineItem, collapse_single_line,
    format_work_duration, line_notes_to_plain_text, parse_iso8601_utc_secs,
};
use crate::ui::theme::{
    Button, ICON_ALERT, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP, ICON_CIRCLE_DOT_DASHED,
    ICON_CIRCLE_STOP, ICON_CPU, ICON_FILE,
    ICON_PEN, ICON_PLAY, ICON_PR, ICON_SHIELD, ICON_SLASH, ICON_SPARK, ICON_STASHED, ICON_STOP,
    ICON_TERMINAL, ICON_TRASH, ICON_ZAP, SCROLL_FADE, TabStop as _, close_icon_btn, group_label,
    h_rule, icon_tile, is_dark, small_button, thread_state,
};


/// Floating Electron-style autocomplete menu directly above the composer card
/// (`/` slash commands & skills, `$`/`:` skills, `#` pull requests, `@` workspace files).
pub(super) fn render_composer_command_menu(
    s: &AppState,
    trigger: &ComposerTrigger,
    items: &[ComposerMenuItem],
    k: &Kit,
) -> El {
    let c = &k.c;
    let (heading, trigger_icon) = match trigger.kind {
        ComposerTriggerKind::SlashCommand => ("Commands", &ICON_SLASH),
        ComposerTriggerKind::Skill => ("Skills", &ICON_SPARK),
        ComposerTriggerKind::PullRequest => ("Pull requests", &ICON_PR),
        ComposerTriggerKind::Path => ("Workspace files", &ICON_FILE),
    };
    let active_idx = if items.is_empty() {
        0
    } else {
        s.composer_menu_index.min(items.len() - 1)
    };

    let header = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .child(icon(trigger_icon, 12.0).color(c.text_faint))
        .child(text(heading).font(k.ty.small_medium).color(c.text_muted))
        .child(el().grow(1.0))
        .child(
            text("↑↓ Navigate · ↵ Select · Esc")
                .font(k.ty.small)
                .color(c.text_faint),
        );

    let mut list = col()
        .key("composer-command-list")
        .w_full()
        .max_h(240.0)
        .min_h(0.0)
        .shrink()
        .px(6.0)
        .py(5.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE);

    if items.is_empty() {
        let empty_text = if trigger.kind == ComposerTriggerKind::Path && !s.has_file_index() {
            "Loading files…".to_owned()
        } else if matches!(
            trigger.kind,
            ComposerTriggerKind::Skill | ComposerTriggerKind::SlashCommand
        ) && s.is_active_workspace_skills_scanning()
        {
            "Searching workspace skills…".to_owned()
        } else if trigger.kind == ComposerTriggerKind::Skill && trigger.query.trim().is_empty() {
            "No skills found. Try / to browse provider commands.".to_owned()
        } else {
            format!("No matching {heading}")
        };
        list = list.child(
            row().w_full().px(8.0).py(10.0).child(
                text(empty_text)
                    .font(k.ty.small)
                    .color(c.text_faint),
            ),
        );
    } else {
        for (idx, item) in items.iter().enumerate() {
            let is_active = idx == active_idx;
            let show_leading_icon = match trigger.kind {
                // Electron `ComposerCommandMenu`: slash commands already carry `/` in `item.label`,
                // so omit a duplicate leading `/` icon (only show icon for skills/PRs/files).
                ComposerTriggerKind::SlashCommand => false,
                ComposerTriggerKind::Skill
                | ComposerTriggerKind::PullRequest
                | ComposerTriggerKind::Path => true,
            };
            let mut row_el = row()
                .key(format!("composer-cmd/{}", item.id))
                .role("button")
                .label(format!("{} — {}", item.label, item.description))
                .w_full()
                // As tall as a row with a badge, so every row is the same height.
                .min_h(29.0)
                .px(8.0)
                .gap(8.0)
                .radius(7.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .a11y_selected(is_active)
                .hover_fill(c.layer_02)
                .fill(if is_active {
                    crate::ui::theme::selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.composer_menu_accept(idx);
                    tx.focus("composer-input", false);
                });

            if show_leading_icon {
                row_el = row_el.child(icon(trigger_icon, 12.5).color(if is_active {
                    c.text_base
                } else {
                    c.text_faint
                }));
            }

            row_el = row_el
                .child(
                    text(item.label.clone())
                        .font(k.ty.small_medium)
                        .color(if is_active {
                            c.text_strong
                        } else {
                            c.text_base
                        }),
                )
                .child(
                    text(item.description.clone())
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                );

            if let Some(badge) = item.badge.as_deref() {
                row_el = row_el.child(
                    row()
                        .px(6.0)
                        .py(1.5)
                        .radius(4.0)
                        .fill(c.layer_03)
                        .child(text(badge).font(k.ty.small).color(c.text_muted)),
                );
            }
            list = list.child(row_el);
        }
    }

    col()
        .key("composer-command-menu")
        .w_full()
        .radius(12.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .clip_rounded(12.0)
        .child(header)
        .child(h_rule(k))
        .child(list)
}

// A child summary only includes the request kind. Open the full thread before deciding.
pub(super) fn render_child_requests(s: &AppState, k: &Kit) -> Option<El> {
    let requests = s.active_child_thread_approvals();
    if requests.is_empty() {
        return None;
    }
    let c = &k.c;
    let mut list = col()
        .key("child-thread-approvals-banner")
        .w_full()
        .max_h(100.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .gap(4.0);
    for (child, request) in requests {
        let id = child.id.clone();
        let kind = request.request_kind.as_deref().unwrap_or("request");
        let label = crate::ui::theme::thread_attention(child, k).map_or("Needs you", |a| a.0);
        let title = if child.title.trim().is_empty() {
            "Subagent"
        } else {
            child.title.as_str()
        };
        list = list.child(
            row()
                .key(format!("child-approval/{id}"))
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(7.0)
                .center_y()
                .fill(c.warning.bg.alpha(0.18))
                .child(icon(&ICON_SHIELD, 13.0).color(c.warning.fg))
                .child(text(label).font(k.ty.small_medium).color(c.warning.fg))
                .child(
                    text(format!("{title} · {kind}"))
                        .font(k.ty.small)
                        .color(c.text_base)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    Button::new("Review in thread")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.select_thread(id.clone());
                            s.apply_pending_layout_effects(tx);
                        })
                        .build(k)
                        .key(format!("child-approval-open/{}", child.id)),
                ),
        );
    }
    Some(list)
}

fn match_background_command_item<'a>(
    timeline: &'a [TimelineItem],
    task: &PendingBackgroundTaskSummary,
) -> Option<(&'a str, Option<&'a str>)> {
    let keys = [
        task.item_id.as_deref(),
        task.native_item_id.as_deref(),
        Some(task.task_id.as_str()),
    ];
    for item in timeline.iter().rev() {
        if let TimelineItem::CommandExecution(cmd) = item
            && keys.iter().flatten().any(|k| *k == cmd.id.as_str())
        {
            return Some((cmd.command.as_str(), cmd.started_at.as_deref()));
        }
    }
    if task.kind != "subagent" {
        for item in timeline.iter().rev() {
            if let TimelineItem::CommandExecution(cmd) = item
                && cmd.running
            {
                return Some((cmd.command.as_str(), cmd.started_at.as_deref()));
            }
        }
    }
    None
}

/// Notice for a thread moving to or arriving from a linked machine (`threadHandoff.*`).
pub(super) fn render_thread_handoff_banner(
    s: &AppState,
    thread: &ThreadShell,
    k: &Kit,
) -> Option<El> {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let tid = thread.id.clone();

    if thread.awaits_handoff_adoption() {
        let origin = thread
            .link_origin
            .as_deref()
            .map(|o| o.label.as_str())
            .filter(|l| !l.trim().is_empty())
            .unwrap_or("a linked machine");
        let adopting = s.adopting_handoff_threads.contains(&thread.id);
        let mut bar = row()
            .key(format!("handoff-banner/{}", thread.id))
            .w_full()
            .min_h(30.0)
            .px(12.0)
            .py(5.0)
            .center_y()
            .gap(8.0)
            .child(icon(&ICON_SHIELD, 13.0).color(c.info.fg))
            .child(
                text(format!(
                    "Moved here over a limited link from {origin}. Make it a normal thread for full access."
                ))
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.small)
                .color(c.text_base)
                .wrap(),
            );
        if can_operate {
            bar = bar.child(
                small_button(
                    format!("handoff-adopt/{}", thread.id),
                    if adopting { "Updating…" } else { "Make it a normal thread" },
                    ButtonVariant::Outline,
                )
                .disabled(adopting)
                .on_press(move |s: &mut AppState| s.adopt_thread_handoff(&tid))
                .build(k),
            );
        }
        return Some(bar);
    }

    let handoff = thread.handoff.as_deref()?;
    let state = handoff.state.as_deref()?;
    let machine = handoff
        .label
        .as_deref()
        .filter(|l| !l.trim().is_empty())
        .unwrap_or("linked machine");
    let cancelling = s.cancelling_handoff_threads.contains(&thread.id);
    let hid = handoff.handoff_id.clone();

    match state {
        "pending" => {
            let mut bar = row()
                .key(format!("handoff-banner/{}", thread.id))
                .w_full()
                .min_h(30.0)
                .px(12.0)
                .py(5.0)
                .center_y()
                .gap(8.0)
                .child(icon(&ICON_SPARK, 13.0).color(c.info.fg))
                .child(
                    text(format!(
                        "Moving to {machine} when this turn ends · Sending a message keeps it here."
                    ))
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.small)
                    .color(c.text_base)
                    .truncate(),
                );
            if can_operate {
                bar = bar.child(
                    small_button(
                        format!("handoff-cancel/{}", thread.id),
                        if cancelling { "Cancelling…" } else { "Cancel" },
                        ButtonVariant::Outline,
                    )
                    .disabled(cancelling)
                    .on_press(move |s: &mut AppState| s.cancel_thread_handoff(&tid, hid.clone()))
                    .build(k),
                );
            }
            Some(bar)
        }
        "departing" => Some(
            row()
                .key(format!("handoff-banner/{}", thread.id))
                .w_full()
                .min_h(30.0)
                .px(12.0)
                .py(5.0)
                .center_y()
                .gap(8.0)
                .child(icon(&ICON_SPARK, 13.0).color(c.info.fg))
                .child(
                    text(format!("Moving to {machine}…"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                ),
        ),
        "departed" => {
            let mut bar = row()
                .key(format!("handoff-banner/{}", thread.id))
                .w_full()
                .min_h(30.0)
                .px(12.0)
                .py(5.0)
                .center_y()
                .gap(8.0)
                .child(icon(&ICON_SPARK, 13.0).color(c.info.fg))
                .child(
                    text(format!("Continues on {machine}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                );
            if let (Some(env_id), Some(remote_tid)) = (
                handoff.environment_id.clone().filter(|v| !v.is_empty()),
                handoff.thread_id.clone().filter(|v| !v.is_empty()),
            ) {
                bar = bar.child(
                    small_button(
                        format!("handoff-open/{}", thread.id),
                        format!("Open on {machine}"),
                        ButtonVariant::Outline,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.open_departed_handoff_thread(&env_id, &remote_tid);
                    })
                    .build(k),
                );
            }
            Some(bar)
        }
        "failed" => {
            let err = handoff
                .last_error
                .as_deref()
                .filter(|e| !e.trim().is_empty())
                .unwrap_or("The move did not complete.");
            let tid_retry = tid.clone();
            let mut bar = row()
                .key(format!("handoff-banner/{}", thread.id))
                .w_full()
                .min_h(30.0)
                .px(12.0)
                .py(5.0)
                .center_y()
                .gap(8.0)
                .child(icon(&ICON_ALERT, 13.0).color(c.danger.fg))
                .child(
                    text(format!("Move to {machine} failed · {err}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_base)
                        .truncate(),
                );
            if can_operate {
                bar = bar
                    .child(
                        small_button(
                            format!("handoff-retry/{}", thread.id),
                            "Retry",
                            ButtonVariant::Outline,
                        )
                        .on_press(move |s: &mut AppState| {
                            s.open_thread_handoff_dialog(&tid_retry, None);
                        })
                        .build(k),
                    )
                    .child(
                        small_button(
                            format!("handoff-cancel/{}", thread.id),
                            if cancelling { "Dismissing…" } else { "Dismiss" },
                            ButtonVariant::Outline,
                        )
                        .disabled(cancelling)
                        .on_press(move |s: &mut AppState| {
                            s.cancel_thread_handoff(&tid, hid.clone());
                        })
                        .build(k),
                    );
            }
            Some(bar)
        }
        _ => None,
    }
}

/// A Stop that the agent has not finished, with Force stop once it doesn't answer,
/// or a Stop prompt when background work refused the latest message/run.
pub(crate) fn render_run_stop(s: &AppState, thread_id: &str, k: &Kit) -> Option<El> {
    let c = &k.c;
    let Some(stop) = s.run_stop(thread_id) else {
        let blocked = s
            .thread_by_id(thread_id)
            .is_some_and(ThreadShell::is_blocked_by_background_work);
        if !blocked || !s.can("orchestration:operate") {
            return None;
        }
        let tid = thread_id.to_owned();
        return Some(
            row()
                .key(format!("bg-work-stop/{thread_id}"))
                .w_full()
                .min_h(30.0)
                .px(12.0)
                .py(4.0)
                .center_y()
                .gap(8.0)
                .child(icon(&ICON_ALERT, 13.0).color(c.warning.fg))
                .child(
                    text("Background work is still running")
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .shrink_by(0.0),
                )
                .child(
                    text("Stop it before sending a new message.")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    small_button(format!("bg-work-stop-btn/{thread_id}"), "Stop", ButtonVariant::Danger)
                        .on_press(move |s: &mut AppState| s.stop_thread_by_id(&tid))
                        .build(k),
                ),
        );
    };
    let elapsed = stop
        .requested_at
        .as_deref()
        .and_then(parse_iso8601_utc_secs)
        .map(|asked| format_work_duration((s.clock_now_secs() - asked).max(0)));
    let (glyph, ink, title) = if stop.unresponsive {
        (&ICON_ALERT, c.warning.fg, "The agent isn’t responding to Stop")
    } else {
        (&ICON_CIRCLE_STOP, c.text_muted, "Stopping")
    };
    let mut line = row()
        .key(format!("run-stop/{thread_id}"))
        .w_full()
        .min_h(30.0)
        .px(12.0)
        .py(4.0)
        .center_y()
        .gap(8.0)
        .child(icon(glyph, 13.0).color(ink))
        .child(text(title).font(k.ty.small_medium).color(c.text_base).shrink_by(0.0))
        .child(
            text(if stop.unresponsive {
                "It may be short on memory. Force stop ends its processes."
            } else {
                ""
            })
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate(),
        )
        .children(elapsed.map(|elapsed| {
            text(elapsed)
                .font(k.ty.small)
                .font_features([(*b"tnum", 1)])
                .color(c.text_faint)
                .shrink_by(0.0)
        }));
    if stop.unresponsive && s.can_force_stop() {
        let working = s.force_stopping.contains(thread_id);
        let thread_id = thread_id.to_owned();
        line = line.child(
            small_button(
                format!("force-stop/{thread_id}"),
                if working { "Force stopping…" } else { "Force stop" },
                ButtonVariant::Danger,
            )
            .disabled(working)
            .on_press(move |s: &mut AppState| s.force_stop(&thread_id))
            .build(k),
        );
    }
    Some(line)
}

pub(super) fn render_activity(s: &AppState, can_operate: bool, k: &Kit) -> Option<El> {
    let thread = s.active_thread()?;
    // Match Electron: only surface subagents above the composer while at least one subagent is
    // actively working, waiting, or awaiting approval. Completed/historical subagents stay in the
    // Inspector pane instead of permanently cluttering the composer dock.
    let subs: Vec<&ThreadShell> = s
        .child_subagent_threads(&thread.id)
        .into_iter()
        .filter(|sub| {
            sub.is_busy() || sub.is_waiting() || sub.pending_runtime_request.is_some()
        })
        .collect();
    let tasks = &thread.pending_background_tasks;
    let queued = s.active_queued_runs().len();
    let mut parts = Vec::new();
    if !subs.is_empty() {
        parts.push(format!(
            "{} subagent{}",
            subs.len(),
            if subs.len() == 1 { "" } else { "s" }
        ));
    }
    if !tasks.is_empty() {
        parts.push(format!(
            "{} background task{}",
            tasks.len(),
            if tasks.len() == 1 { "" } else { "s" }
        ));
    }
    if queued > 0 {
        parts.push(format!("{queued} queued"));
    }
    if parts.is_empty() {
        return None;
    }
    let c = &k.c;
    let timeline = s.active_timeline();
    let needs_user = tasks.iter().any(|t| t.needs_user_action == Some(true));
    let single_bg_cmd = subs.is_empty() && queued == 0 && tasks.len() == 1 && tasks[0].kind != "subagent";
    let (title_label, summary_text, leading_icon, elapsed_label) = if single_bg_cmd && !needs_user {
        let t = &tasks[0];
        let matched = match_background_command_item(timeline, t);
        let raw_cmd = t
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .or_else(|| t.command.as_deref().filter(|cmd| !cmd.trim().is_empty()))
            .or_else(|| matched.map(|(cmd, _)| cmd).filter(|cmd| !cmd.trim().is_empty()))
            .unwrap_or(t.kind.as_str());
        let started_secs = matched
            .and_then(|(_, st)| st.and_then(parse_iso8601_utc_secs))
            .or_else(|| thread.waiting_started_secs())
            .or_else(|| thread.working_started_secs());
        let elapsed = started_secs.map(|start| format_work_duration((s.clock_now_secs() - start).max(0)));
        (
            "Waiting ·",
            collapse_single_line(raw_cmd),
            &ICON_TERMINAL,
            elapsed,
        )
    } else {
        (
            if needs_user { "Needs you" } else { "Activity" },
            parts.join("  ·  "),
            &ICON_CIRCLE_DOT_DASHED,
            None,
        )
    };
    let mut header = row()
        .key("activity-toggle")
        .role("button")
        .label(format!("{title_label} {summary_text}"))
        .tab_stop(k)
        .w_full()
        .h(30.0)
        .px(12.0)
        .center_y()
        .gap(8.0)
        .cursor(Cursor::Pointer)
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState| s.activity_expanded = !s.activity_expanded)
        .child(icon(leading_icon, 13.0).color(if needs_user {
            c.warning.fg
        } else {
            c.text_muted
        }))
        .child(
            text(title_label)
                .font(k.ty.small_medium)
                .color(if needs_user {
                    c.warning.fg
                } else {
                    c.text_base
                })
                .shrink_by(0.0),
        )
        .child(
            text(summary_text)
                .font(if single_bg_cmd { k.ty.small.mono() } else { k.ty.small })
                .color(c.text_muted)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    if let Some(dur) = elapsed_label {
        header = header.child(
            text(dur)
                .font(k.ty.small)
                .font_features([(*b"tnum", 1)])
                .color(c.text_faint)
                .shrink_by(0.0),
        );
    }
    if can_operate && !tasks.is_empty() {
        header = header.child(crate::ui::theme::icon_tooltip(
            row()
                .role("button")
                .label("Stop thread")
                .px(4.0)
                .py(2.0)
                .radius(4.0)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState| s.stop_active_thread())
                .child(text("Stop thread").font(k.ty.small_medium).color(c.text_base)),
            "background-work-stop",
            "Stop the active thread run, including its background work",
            s.can_esc_stop().then_some("Esc ×2"),
            rune_kit::Placement::Top,
        ));
    }
    header = header.child(
        icon(
            if s.activity_expanded {
                &ICON_CHEVRON_UP
            } else {
                &ICON_CHEVRON_DOWN
            },
            12.0,
        )
        .color(c.text_muted),
    );
    let mut panel = col().w_full().key("thread-activity").child(header);
    if !s.activity_expanded {
        return Some(panel);
    }
    let mut details = col()
        .key("activity-details")
        .w_full()
        .max_h(152.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .gap(5.0)
        .px(10.0)
        .pb(8.0);
    if !subs.is_empty() {
        let can_operate = s.can("orchestration:operate");
        let mut list = col().key("subagents-strip").w_full().gap(4.0);
        for sub in subs {
            let sid = sub.id.clone();
            let title = if sub.title.trim().is_empty() {
                "Subagent".to_owned()
            } else {
                sub.title.clone()
            };
            let title_open = title.clone();
            let driver_open = Some(sub.model_selection.provider_label().to_owned());
            let (st_label, st_color) = thread_state(sub, k);
            let can_stop_sub = can_operate
                && (sub.is_busy() || sub.is_waiting() || s.is_thread_effectively_busy(&sub.id))
                && s.can_stop_subagent_child(&sub.id);
            let open_btn = row()
                .key(format!("subagent-row/{}", sub.id))
                .role("button")
                .label(format!("Inspect subagent: {title}"))
                .tab_stop(k)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .radius(6.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .hover_fill(c.layer_03)
                .fill(c.layer_02.alpha(0.5))
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.open_subagent_thread(
                        sid.clone(),
                        title_open.clone(),
                        driver_open.clone(),
                        false,
                    );
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(&ICON_CPU, 11.5).color(st_color))
                .child(
                    text(title)
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.small)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(text(st_label).font(k.ty.small_medium).color(st_color));
            let item_row = if can_stop_sub {
                let stop_id = sub.id.clone();
                row()
                    .w_full()
                    .gap(4.0)
                    .center_y()
                    .child(open_btn)
                    .child(
                        IconButton::new(&ICON_STOP)
                            .label("Stop subagent")
                            .control_size(ControlSize::Small)
                            .variant(IconButtonVariant::GhostMuted)
                            .on_press(move |s: &mut AppState| s.stop_subagent_child(&stop_id))
                            .build(k)
                            .key(format!("subagent-row-stop/{}", sub.id))
                            .shrink_by(0.0),
                    )
            } else {
                open_btn.w_full()
            };
            list = list.child(item_row);
        }
        details = details.child(list);
    }
    if !tasks.is_empty() {
        let mut list = col().key("background-work-banner").w_full().gap(4.0);
        for task in tasks {
            let matched = match_background_command_item(timeline, task);
            let cmd_text = task
                .command
                .as_deref()
                .filter(|cmd| !cmd.trim().is_empty())
                .or_else(|| matched.map(|(cmd, _)| cmd).filter(|cmd| !cmd.trim().is_empty()));
            let desc_text = task
                .description
                .as_deref()
                .filter(|d| !d.trim().is_empty());
            let open_tid = task
                .child_thread_id
                .as_deref()
                .filter(|id| s.thread_by_id(id).is_some())
                .or_else(|| s.thread_by_id(&task.task_id).map(|_| task.task_id.as_str()))
                .map(str::to_owned);

            if task.kind == "subagent" {
                let title = collapse_single_line(desc_text.unwrap_or(&task.task_id));
                let mut item = row()
                    .key(format!("bg-task/{}", task.task_id))
                    .w_full()
                    .px(8.0)
                    .py(5.0)
                    .gap(7.0)
                    .radius(6.0)
                    .center_y()
                    .fill(c.layer_02.alpha(0.5))
                    .child(icon(&ICON_CPU, 12.0).color(c.text_faint))
                    .child(
                        text(title)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small)
                            .color(c.text_base)
                            .truncate(),
                    );
                if task.needs_user_action == Some(true) {
                    item = item.child(
                        text("Needs you")
                            .font(k.ty.small_medium)
                            .color(c.warning.fg),
                    );
                }
                if let Some(jump_tid) = open_tid {
                    item = item.child(
                        row()
                            .key(format!("bg-task-open/{}", task.task_id))
                            .role("button")
                            .label("Open background thread")
                            .px(6.0)
                            .py(2.0)
                            .radius(5.0)
                            .cursor(Cursor::Pointer)
                            .hover_fill(c.layer_03)
                            .fill(c.layer_02)
                            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                s.select_thread(jump_tid.clone());
                                s.apply_pending_layout_effects(tx);
                            })
                            .child(text("Open").font(k.ty.small_medium).color(c.text_base)),
                    );
                }
                list = list.child(item);
            } else {
                let kind_lbl = match task.kind.as_str() {
                    "pr_watch" | "pull_request_watch" => "PR watch",
                    "command" => "Command",
                    "monitor" => "Monitor",
                    _ => "Task",
                };
                let body_text = cmd_text.or(desc_text).unwrap_or(&task.task_id);
                let mut header = row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(icon(&ICON_TERMINAL, 11.5).color(c.text_faint))
                    .child(
                        text(kind_lbl)
                            .font(k.ty.small_medium)
                            .color(c.text_muted),
                    );
                if task.needs_user_action == Some(true) {
                    header = header.child(
                        text("Needs you")
                            .font(k.ty.small_medium)
                            .color(c.warning.fg),
                    );
                }
                let mut card = col()
                    .key(format!("bg-task/{}", task.task_id))
                    .w_full()
                    .gap(6.0)
                    .child(header)
                    .child(
                        col()
                            .w_full()
                            .px(9.0)
                            .py(7.0)
                            .radius(6.0)
                            .fill(c.layer_02.alpha(0.55))
                            .border(1.0, c.border_weak)
                            .child(
                                text(body_text.trim().to_owned())
                                    .font(k.ty.small.mono())
                                    .color(c.text_base)
                                    .wrap(),
                            ),
                    );
                if let Some(desc) = desc_text
                    && cmd_text.is_some_and(|cmd| cmd.trim() != desc.trim())
                {
                    card = card.child(
                        text(collapse_single_line(desc))
                            .font(k.ty.small)
                            .color(c.text_faint)
                            .wrap(),
                    );
                }
                list = list.child(card);
            }
        }
        details = details.child(list);
    }
    if let Some(queue) = render_queued_runs_strip(s, can_operate, k) {
        details = details.child(queue);
    }
    panel = panel.child(details);
    Some(panel)
}

pub(super) fn render_queued_runs_strip(s: &AppState, can_operate: bool, k: &Kit) -> Option<El> {
    let queued = s.active_queued_runs();
    if queued.is_empty() {
        return None;
    }
    let c = &k.c;
    let mut strip = col()
        .key("queued-runs-strip")
        .w_full()
        .gap(5.0)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.0)
                .child(group_label("Queued", Some(queued.len()), k))
                .child(el().grow(1.0))
                .children(can_operate.then(|| {
                    row()
                        .key("queued-runs-resume")
                        .role("button")
                        .label("Resume queue")
                        .px(6.0)
                        .py(2.0)
                        .radius(5.0)
                        .tab_stop(k)
                        .cursor(Cursor::Pointer)
                        .fill(c.layer_02)
                        .hover_fill(c.layer_03)
                        .on_press(|s: &mut AppState| s.resume_queue())
                        .child(text("Resume").font(k.ty.small_medium).color(c.text_base))
                })),
        );

    for (idx, q) in queued.iter().enumerate() {
        let preview: String = if q.text.trim().is_empty() {
            match q.attachments.len() {
                0 => "Queued message".to_owned(),
                1 => "1 attachment".to_owned(),
                n => format!("{n} attachments"),
            }
        } else {
            line_notes_to_plain_text(&q.text)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(86)
                .collect()
        };
        let rid_steer = q.run_id.clone();
        let rid_start = q.run_id.clone();
        let rid_edit = q.run_id.clone();
        let rid_cancel = q.run_id.clone();
        let mut qrow = row()
            .key(format!("queued-run/{}", q.run_id))
            .w_full()
            .px(8.0)
            .py(5.0)
            .gap(6.0)
            .radius(7.0)
            .center_y()
            .fill(c.layer_02.alpha(0.6))
            .child(
                text(format!("#{}", idx + 1))
                    .font(k.ty.small.mono())
                    .color(c.text_faint),
            )
            .child(
                text(preview)
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.small)
                    .color(c.text_base)
                    .truncate(),
            );
        if can_operate {
            qrow = qrow
                .child(crate::ui::theme::icon_tooltip(
                    row()
                        .tab_stop(k)
                        .role("button")
                        .label("Steer active run with this message")
                        .px(6.0)
                        .py(2.0)
                        .gap(3.0)
                        .radius(5.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .fill(c.bg_accent.alpha(0.16))
                        .hover_fill(c.bg_accent.alpha(0.28))
                        .on_press(move |s: &mut AppState| {
                            s.promote_queued_run_to_steer(&rid_steer);
                        })
                        .child(icon(&ICON_ZAP, 10.5).color(c.info.fg))
                        .child(text("Steer").font(k.ty.small_medium).color(c.info.fg)),
                    format!("queued-run-steer/{}", q.run_id),
                    "Move this message into the active run",
                    (idx == 0).then_some("⇧⌘↩"),
                    rune_kit::Placement::Top,
                )
                )
                .child(crate::ui::theme::icon_tooltip(
                    icon_tile(20.0, 5.0, "Run now", &ICON_PLAY, 10.5, c.text_muted, k)
                        .tab_stop(k)
                        .hover_fill(c.layer_03)
                        .on_press(move |s: &mut AppState| s.start_queued_run(&rid_start)),
                    format!("queued-run-start/{}", q.run_id),
                    "Run this queued message now",
                    None,
                    rune_kit::Placement::Top,
                ))
                .child(crate::ui::theme::icon_tooltip(
                    icon_tile(
                        20.0,
                        5.0,
                        "Edit queued message",
                        &ICON_PEN,
                        10.5,
                        c.text_muted,
                        k,
                    )
                    .tab_stop(k)
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.begin_edit_queued_run(&rid_edit);
                        s.apply_pending_layout_effects(tx);
                    }),
                    format!("queued-run-edit/{}", q.run_id),
                    "Edit this queued message",
                    (idx + 1 == queued.len()).then_some("⌥↑"),
                    rune_kit::Placement::Top,
                ))
                .child(crate::ui::theme::icon_tooltip(
                    close_icon_btn(20.0, "Remove queued message", k)
                        .tab_stop(k)
                        .hover_fill(c.layer_03)
                        .on_press(move |s: &mut AppState| s.cancel_queued_run(&rid_cancel)),
                    format!("queued-run-cancel/{}", q.run_id),
                    "Remove this message from the queue",
                    None,
                    rune_kit::Placement::Top,
                )
                );
        }
        strip = strip.child(qrow);
    }
    Some(strip)
}

pub(super) fn render_composer_stash_popover(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let dark = is_dark(k);
    let mut list = col()
        .w_full()
        .gap(3.0)
        .max_h(220.0)
        .min_h(0.0)
        .shrink()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE);
    for entry in &s.composer_stashes {
        let id_restore = entry.id.clone();
        let id_delete = entry.id.clone();
        list = list.child(
            row()
                .key(format!("composer-stash-row/{}", entry.id))
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .radius(7.0)
                .center_y()
                .fill(c.layer_02.alpha(0.55))
                .hover_fill(c.layer_02)
                .child(
                    row()
                        .key(format!("composer-stash-restore/{}", entry.id))
                        .role("button")
                        .label(format!("Restore draft: {}", entry.preview))
                        .tab_stop(k)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .h_full()
                        .gap(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if s.restore_composer_stash(&id_restore) {
                                s.apply_pending_layout_effects(tx);
                                tx.focus("composer-input", false);
                            }
                        })
                        .child(icon(&ICON_STASHED, 12.0).color(c.text_muted))
                        .child(
                            text(entry.preview.clone())
                                .grow(1.0)
                                .shrink()
                                .font(k.ty.small)
                                .color(c.text_base)
                                .truncate(),
                        ),
                )
                .child(
                    icon_tile(
                        22.0,
                        5.0,
                        "Delete stashed draft",
                        &ICON_TRASH,
                        11.0,
                        c.text_faint,
                        k,
                    )
                    .key(format!("composer-stash-del/{}", entry.id))
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| s.delete_composer_stash(&id_delete)),
                ),
        );
    }

    col()
        .key("composer-stash-popover")
        .w(360.0)
        .px(10.0)
        .py(10.0)
        .gap(8.0)
        .radius(12.0)
        .fill(c.layer_01)
        .border(1.0, c.border_base)
        .on_any_press(|s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
            if (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h)
                && !tx.is_hovered("composer-stash-menu-btn")
            {
                s.composer_stash_menu_open = false;
            }
        })
        .drop_shadow(
            0.0,
            8.0,
            24.0,
            Color::BLACK.alpha(if dark { 0.45 } else { 0.16 }),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .child(group_label("Stashed drafts", Some(s.composer_stashes.len()), k))
                .child(el().grow(1.0))
                .child(
                    close_icon_btn(20.0, "Close stash menu", k)
                        .key("composer-stash-popover-close")
                        .on_press(|s: &mut AppState| s.composer_stash_menu_open = false),
                ),
        )
        .child(list)
}

/// What sits above the message field (approvals, subagents, background work, the queue) as one
/// box with a line between parts, instead of a box each.
pub(super) fn composer_status_stack(parts: Vec<El>, needs_you: bool, k: &Kit) -> Option<El> {
    if parts.is_empty() {
        return None;
    }
    let c = &k.c;
    let mut stack = col()
        .key("composer-status-stack")
        .w_full()
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(c.layer_01)
        .border(1.0, if needs_you { c.warning.fg.alpha(0.55) } else { c.border_weak });
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            stack = stack.child(h_rule(k));
        }
        stack = stack.child(part);
    }
    Some(stack)
}

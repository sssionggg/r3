#![forbid(unsafe_code)]

//! Window-global Master Thread UI (Option C — Website-Style Bottom-Left Chatbox):
//! - Minimized dock pinned at the bottom of the thread sidebar (`sidebar_master_dock`),
//!   falling back to a compact bottom-left pill (`master-dock-pill`) on pages without a sidebar
//! - Non-modal, corner-resizable floating chatbox (`mount_master_chatbox`, toggled with `⌘.` / `⌘0`)
//! - Shared composer, `@` mention picker, and header components reused by Hub (`src/ui/master_home.rs`)

use rune::{
    Color, Cursor, El, FileDialogOptions, Phase, PointerButton, PointerEvent, ScrollSpec, Tx, col,
    el, icon, row, text,
};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Placement, Popover, TextArea,
};

use crate::app::{
    AppState, ComposerMenuItem, ComposerTrigger, ComposerTriggerKind, HubRecipient,
    MASTER_ATTACHMENT_TARGET,
    MASTER_CHATBOX_MAX_H, MASTER_CHATBOX_MAX_W, MASTER_CHATBOX_MIN_H, MASTER_CHATBOX_MIN_W,
    MASTER_COMMAND_LIST_KEY, MASTER_INPUT_KEY, MASTER_MENTION_LIST_KEY, MASTER_SCROLL_KEY,
    MasterComposerMode, MasterMentionCandidate,
};
use crate::protocol::single_line_title;
use crate::ui::composer::{
    Rim, RoundAction, flush_textarea_kit, model_button, plan_button, render_attachment_chip,
    render_run_stop, round_action_icon_btn, side_chat_model_picker_popover, typing_card,
};
use crate::ui::theme::{
    Button, CONTROL_H_TOOLBAR, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_CHEVRON_UP,
    ICON_COMPOSE, ICON_FILE, ICON_FOLDER_GIT, ICON_MAXIMIZE, ICON_MIC, ICON_MINIMIZE,
    ICON_PAPERCLIP, ICON_PLUS, ICON_PR, ICON_SEND, ICON_SLASH, ICON_SPARK, ICON_STOP, SCROLL_FADE,
    TabStop as _, centered_status, close_icon_btn, elevate_floating, elevate_overlay, h_hairline,
    h_rule, icon_tile, icon_tooltip, is_dark, loading_spinner, neutral_selection_fill, pressable,
    scroll_pane, selection_fill, status_dot, voice_listening_pill,
};
use crate::ui::timeline;

/// Starter orchestration prompts matching daily cross-thread workflows.
const STARTER_PROMPTS: [(&str, &str, bool, bool); 4] = [
    (
        "Rank active threads by impact",
        "Rank my active threads by impact and highlight anything waiting on me.",
        true,
        false,
    ),
    (
        "Find a thread working on…",
        "Find the thread that is working on ",
        false,
        false,
    ),
    (
        "Open a new thread to investigate…",
        "Open a new thread to investigate ",
        false,
        false,
    ),
    (
        "Pass Thread A info to Thread B",
        "Pass the key findings from the first attached thread to the second thread and have it continue the work.",
        false,
        true,
    ),
];

fn attached_chips_strip(s: &AppState, can_operate: bool, k: &Kit) -> Option<El> {
    if s.master.attached_threads.is_empty()
        && s.master.attached_projects.is_empty()
        && s.master.attachments.is_empty()
    {
        return None;
    }
    let c = &k.c;
    let mut container = col().key("master-attachments").w_full().gap(6.0);

    // Keep tall image/file thumbnails on their own horizontal strip so compact context pills never
    // float awkwardly in mid-air next to 64px screenshot tiles.
    if !s.master.attachments.is_empty() {
        let mut media_row = row()
            .key("master-attachments-files")
            .w_full()
            .gap(6.0)
            .center_y()
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE);
        for att in &s.master.attachments {
            media_row = media_row.child(render_attachment_chip(
                att,
                can_operate,
                Some(MASTER_ATTACHMENT_TARGET),
                k,
            ));
        }
        media_row = media_row.child(el().grow(1.0));
        container = container.child(media_row);
    }

    if !s.master.attached_projects.is_empty() || !s.master.attached_threads.is_empty() {
        let home_env = s.home_master_env_id();
        let multi_server = s
            .other_servers
            .list()
            .iter()
            .any(|o| o.reach == crate::app::Reach::Live);
        let mut context_row = row()
            .key("master-attachments-threads")
            .w_full()
            .gap(6.0)
            .center_y()
            .scroll_x()
            .scroll_x_wheel(true)
            .scroll_edge_fade(SCROLL_FADE);
        for (env, pid, title) in &s.master.attached_projects {
            let rm_env = env.clone();
            let rm_pid = pid.clone();
            let env_norm = crate::app::master_feed::norm_env_id(env);
            let show_env = multi_server && env_norm != home_env;
            let mut chip = row()
                .key(format!("master-attach-project/{env}/{pid}"))
                .h(26.0)
                .pl(8.0)
                .pr(4.0)
                .gap(5.0)
                .radius(7.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_FOLDER_GIT, 12.0).color(c.text_muted))
                .child(
                    text(title.clone())
                        .max_w(220.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                );
            if show_env {
                chip = chip.child(
                    text(format!("· {}", s.env_label_for(env)))
                        .max_w(90.0)
                        .font(k.ty.small)
                        .color(c.text_faint)
                        .truncate(),
                );
            }
            chip = chip.child(
                close_icon_btn(16.0, "Remove tagged project", k)
                    .key(format!("master-attach-project-rm/{env}/{pid}"))
                    .hover_fill(c.layer_03)
                    .on_press(move |s: &mut AppState| {
                        s.remove_master_project_attachment(&rm_env, &rm_pid);
                    }),
            );
            context_row = context_row.child(chip);
        }
        for (env, tid, title) in &s.master.attached_threads {
            let rm_env = env.clone();
            let rm_id = tid.clone();
            let chip = row()
                .key(format!("master-attach/{env}/{tid}"))
                .h(26.0)
                .pl(8.0)
                .pr(4.0)
                .gap(5.0)
                .radius(7.0)
                .center_y()
                .shrink_by(0.0)
                .fill(c.layer_02)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_COMPOSE, 12.0).color(c.bg_accent))
                .child(
                    text(title.clone())
                        .max_w(220.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(
                    close_icon_btn(16.0, "Remove referenced thread", k)
                        .key(format!("master-attach-rm/{env}/{tid}"))
                        .hover_fill(c.layer_03)
                        .on_press(move |s: &mut AppState| {
                            s.remove_master_attachment_in_env(&rm_env, &rm_id);
                        }),
                );
            context_row = context_row.child(chip);
        }
        context_row = context_row.child(el().grow(1.0));
        container = container.child(context_row);
    }

    Some(container)
}

/// Floating command / skill / PR autocomplete popover directly above the Master composer card
/// (`/` slash commands & skills, `$`/`:` skills, `#` pull requests).
fn master_command_menu_popover(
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
        s.master.menu_index.min(items.len() - 1)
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
            text("↑↓ · ↵ · Esc")
                .font(k.ty.small)
                .color(c.text_faint),
        );

    let mut list = col()
        .key(MASTER_COMMAND_LIST_KEY)
        .w_full()
        .max_h(200.0)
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
        let empty_text = if matches!(
            trigger.kind,
            ComposerTriggerKind::Skill | ComposerTriggerKind::SlashCommand
        ) && s.is_active_workspace_skills_scanning()
        {
            "Searching workspace skills…".to_owned()
        } else if trigger.kind == ComposerTriggerKind::Skill && trigger.query.trim().is_empty() {
            "No skills found. Try / to browse commands.".to_owned()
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
            let show_leading_icon = trigger.kind != ComposerTriggerKind::SlashCommand;
            let mut row_el = row()
                .key(format!("master-cmd/{}", item.id))
                .role("button")
                .label(format!("{} — {}", item.label, item.description))
                .w_full()
                .min_h(28.0)
                .px(8.0)
                .gap(7.0)
                .radius(6.0)
                .center_y()
                .cursor(Cursor::Pointer)
                .a11y_selected(is_active)
                .hover_fill(c.layer_02)
                .fill(if is_active {
                    selection_fill(k)
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.master_menu_accept(idx, tx);
                });

            if show_leading_icon {
                row_el = row_el.child(icon(trigger_icon, 12.0).color(if is_active {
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
                        })
                        .nowrap(),
                )
                .child(
                    text(item.description.clone())
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                );

            if let Some(badge) = item.badge.as_deref() {
                row_el = row_el.child(
                    row()
                        .px(5.0)
                        .py(1.5)
                        .radius(4.0)
                        .shrink_by(0.0)
                        .fill(c.layer_03)
                        .child(text(badge).font(k.ty.small).color(c.text_muted)),
                );
            }
            list = list.child(row_el);
        }
    }

    let menu = col()
        .key("master-command-menu")
        .w_full()
        .radius(k.radius.md)
        .fill(c.surface_float)
        .border(1.0, c.border_base)
        .clip_rounded(k.radius.md)
        .on_press(|_: &mut AppState| {})
        .child(header)
        .child(h_rule(k))
        .child(list);

    elevate_floating(menu, k).on_any_press(
        |s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
            if (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h)
                && !tx.is_hovered(MASTER_INPUT_KEY)
            {
                s.dismiss_master_menu();
            }
        },
    )
}

/// Horizontal bounds and sizing for composer-anchored popovers inside a Master timeline stage.
#[derive(Clone, Copy)]
pub(crate) struct MasterPopoverLane {
    /// Horizontal outer inset matching the composer container's `px(...)`.
    pub inset_x: f32,
    /// Optional maximum width when the composer is centered inside a wider stage
    /// (e.g. Hub's `STREAM_MAX_W`).
    pub max_w: Option<f32>,
    /// Available composer width in points, used for responsive metadata widths and compact hints.
    pub composer_w: f32,
    /// Maximum scrollable list height for the `@` reference picker.
    pub mention_max_h: f32,
}

fn mention_popover(s: &AppState, compact: bool, max_list_h: f32, k: &Kit) -> Option<El> {
    if !s.master.mention_open {
        return None;
    }
    let c = &k.c;
    let candidates = s.master_mention_items();
    let selected = s.master.mention_selected.min(candidates.len().saturating_sub(1));
    let meta_max_w = if compact { 96.0 } else { 180.0 };
    let env_max_w = if compact { 110.0 } else { 180.0 };

    let header = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(6.0)
        .center_y()
        .child(
            text("Reference a project or thread (@)")
                .shrink()
                .min_w(0.0)
                .font(k.ty.small_medium)
                .color(c.text_muted)
                .truncate(),
        )
        .child(el().grow(1.0))
        .children((!compact).then(|| {
            text("↑↓ · ↵ · Esc")
                .font(k.ty.small)
                .color(c.text_faint)
                .nowrap()
        }));

    let mut list = col()
        .key(MASTER_MENTION_LIST_KEY)
        .w_full()
        .max_h(max_list_h)
        .min_h(0.0)
        .shrink()
        .px(6.0)
        .py(5.0)
        .gap(2.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE);

    if candidates.is_empty() {
        list = list.child(
            row().w_full().px(8.0).py(10.0).child(
                text("No matching projects or threads")
                    .font(k.ty.small)
                    .color(c.text_faint),
            ),
        );
    } else {
        let has_projects = candidates
            .iter()
            .any(|cnd| matches!(cnd, MasterMentionCandidate::Project { .. }));
        let has_threads = candidates
            .iter()
            .any(|cnd| matches!(cnd, MasterMentionCandidate::Thread { .. }));
        let has_active_thread = candidates.iter().any(|cnd| {
            matches!(
                cnd,
                MasterMentionCandidate::Thread {
                    settled: false,
                    snoozed: false,
                    ..
                }
            )
        });
        let has_snoozed_thread = candidates
            .iter()
            .any(|cnd| matches!(cnd, MasterMentionCandidate::Thread { snoozed: true, .. }));

        let section_div = |key_suffix: &str, lbl: &str, first: bool| {
            row()
                .key(format!("master-mention-section-div/{key_suffix}"))
                .w_full()
                .px(6.0)
                .pt(if first { 2.0 } else { 6.0 })
                .pb(2.0)
                .gap(8.0)
                .center_y()
                .child(
                    text(lbl)
                        .font(k.ty.small_medium)
                        .color(c.text_faint)
                        .nowrap(),
                )
                .child(
                    el().key(format!("master-mention-section-line-div/{key_suffix}"))
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .h(1.0)
                        .fill(c.border_weak),
                )
        };

        let mut inserted_projects_hdr = false;
        let mut inserted_threads_hdr = false;
        let mut inserted_settled_div = false;

        for (idx, item) in candidates.into_iter().enumerate() {
            let active = idx == selected;
            let pill_fill = if active { c.layer_03 } else { c.layer_02 };
            match item {
                MasterMentionCandidate::Project {
                    ref env_id,
                    ref env_label,
                    ref project_id,
                    ref title,
                } => {
                    if has_threads && !inserted_projects_hdr {
                        inserted_projects_hdr = true;
                        list = list.child(section_div("projects", "Projects", true));
                    }
                    let pick_item = item.clone();
                    let row_el = row()
                        .key(format!("master-mention-project/{env_id}/{project_id}"))
                        .role("button")
                        .label(format!("Tag project {title}"))
                        .w_full()
                        .h(28.0)
                        .px(7.0)
                        .gap(7.0)
                        .radius(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .a11y_selected(active)
                        .fill(if active {
                            neutral_selection_fill(k)
                        } else {
                            Color::TRANSPARENT
                        })
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.pick_master_mention_item(&pick_item, tx);
                        })
                        .child(icon(&ICON_FOLDER_GIT, 12.5).color(c.text_muted))
                        .child(
                            text(title.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small_medium)
                                .color(c.text_base)
                                .truncate(),
                        )
                        .children(env_label.as_ref().map(|elbl| {
                            row()
                                .key(format!("master-mention-proj-env/{env_id}/{project_id}"))
                                .h(18.0)
                                .px(5.0)
                                .radius(4.0)
                                .center()
                                .shrink_by(0.0)
                                .fill(pill_fill)
                                .child(
                                    text(elbl.clone())
                                        .max_w(env_max_w)
                                        .font(k.ty.small)
                                        .color(c.text_faint)
                                        .truncate(),
                                )
                        }))
                        .child(
                            text("Project")
                                .shrink_by(0.0)
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .nowrap(),
                        );
                    list = list.child(row_el);
                }
                MasterMentionCandidate::Thread {
                    ref thread_id,
                    ref title,
                    ref project_title,
                    settled,
                    snoozed,
                    needs_attention,
                    busy,
                    ..
                } => {
                    if has_projects && !inserted_threads_hdr {
                        inserted_threads_hdr = true;
                        list = list.child(section_div(
                            "threads",
                            "Threads",
                            !inserted_projects_hdr,
                        ));
                    }
                    let inactive = settled || snoozed;
                    if has_active_thread && inactive && !inserted_settled_div {
                        inserted_settled_div = true;
                        let section_lbl = if has_snoozed_thread {
                            "Settled & snoozed"
                        } else {
                            "Settled"
                        };
                        list = list.child(section_div(
                            "settled",
                            section_lbl,
                            !inserted_projects_hdr && !inserted_threads_hdr && idx == 0,
                        ));
                    }

                    let tid = thread_id.clone();
                    let leading = if settled {
                        icon(&ICON_CHECK, 10.5).color(c.text_faint)
                    } else if snoozed {
                        status_dot(c.text_faint)
                    } else if needs_attention {
                        status_dot(c.warning.fg)
                    } else if busy {
                        status_dot(c.text_accent)
                    } else {
                        status_dot(c.success.fg)
                    };
                    let state_badge = if settled {
                        Some("Settled")
                    } else if snoozed {
                        Some("Snoozed")
                    } else {
                        None
                    };
                    let row_el = row()
                        .key(format!("master-mention/{tid}"))
                        .role("button")
                        .label(format!("Reference thread {title}"))
                        .w_full()
                        .h(28.0)
                        .px(7.0)
                        .gap(7.0)
                        .radius(6.0)
                        .center_y()
                        .cursor(Cursor::Pointer)
                        .a11y_selected(active)
                        .fill(if active {
                            neutral_selection_fill(k)
                        } else {
                            Color::TRANSPARENT
                        })
                        .hover_fill(c.layer_02)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.pick_master_mention(&tid, tx);
                        })
                        .child(leading)
                        .child(
                            text(title.clone())
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(if inactive {
                                    k.ty.small
                                } else {
                                    k.ty.small_medium
                                })
                                .color(if inactive { c.text_muted } else { c.text_base })
                                .truncate(),
                        )
                        .children(state_badge.map(|lbl| {
                            row()
                                .key(format!("master-mention-state/{thread_id}"))
                                .h(18.0)
                                .px(5.0)
                                .radius(4.0)
                                .center()
                                .shrink_by(0.0)
                                .fill(pill_fill)
                                .child(text(lbl).font(k.ty.small).color(c.text_faint).nowrap())
                        }))
                        .child(
                            text(project_title.clone())
                                .max_w(meta_max_w)
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .truncate(),
                        );
                    list = list.child(row_el);
                }
            }
        }
    }

    let menu = col()
        .key("master-mention-popover")
        .w_full()
        .radius(k.radius.md)
        .fill(c.surface_float)
        .border(1.0, c.border_base)
        .clip_rounded(k.radius.md)
        .on_press(|_: &mut AppState| {})
        .child(header)
        .child(h_rule(k))
        .child(list);

    Some(elevate_floating(menu, k).on_any_press(
        |s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
            if (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h)
                && !tx.is_hovered("master-mention-trigger")
                && !tx.is_hovered(MASTER_INPUT_KEY)
            {
                s.master.mention_open = false;
            }
        },
    ))
}

fn switch_thread_popover(s: &AppState, k: &Kit) -> Option<El> {
    if !s.master.switch_menu_open || s.master_thread_id().is_none() {
        return None;
    }
    let c = &k.c;

    let menu = col()
        .key("master-switch-menu")
        .w_full()
        .px(6.0)
        .py(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(c.surface_float)
        .border(1.0, c.border_base)
        .on_press(|_: &mut AppState| {})
        .child(
            pressable(
                row()
                    .key("master-switch-open-main")
                    .role("button")
                    .label("Open Hub as main thread")
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(6.0)
                    .center_y()
                    .child(icon(&ICON_MAXIMIZE, 12.5).color(c.icon_muted))
                    .child(
                        text("Open as main thread")
                            .font(k.ty.small_medium)
                            .color(c.text_base),
                    ),
                false,
                k,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| s.open_master_in_main(tx)),
        )
        .child(
            pressable(
                row()
                    .key("master-switch-fresh")
                    .role("button")
                    .label("Start fresh Hub thread")
                    .w_full()
                    .h(30.0)
                    .px(8.0)
                    .gap(6.0)
                    .radius(6.0)
                    .center_y()
                    .child(icon(&ICON_PLUS, 13.0).color(c.icon_muted))
                    .child(
                        text("Start fresh Hub thread")
                            .font(k.ty.small_medium)
                            .color(c.text_base),
                    ),
                false,
                k,
            )
            .on_press(|s: &mut AppState, tx: &mut Tx| s.start_fresh_master_thread_tx(tx)),
        );
    Some(elevate_floating(menu, k).on_any_press(
        |s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
            if (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h)
                && !tx.is_hovered("master-chatbox-switch")
            {
                s.master.switch_menu_open = false;
            }
        },
    ))
}

fn starter_prompts_list(k: &Kit) -> El {
    let c = &k.c;
    let mut box_col = col()
        .key("master-chatbox-starters")
        .w_full()
        .gap(6.0)
        .child(
            col()
                .w_full()
                .px(4.0)
                .pb(4.0)
                .gap(4.0)
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(icon(&ICON_SPARK, 14.0).color(c.text_accent))
                        .child(
                            text("Hub")
                                .font(k.ty.ui_medium)
                                .color(c.text_strong),
                        ),
                )
                .child(
                    text("Ask anything across your projects — open threads, find work, rank by impact, or hand off context from one thread to another.")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap(),
                ),
        );

    for (idx, (label, prompt, auto_send, open_mentions)) in STARTER_PROMPTS.iter().enumerate() {
        let prompt_str = (*prompt).to_owned();
        let auto = *auto_send;
        let mentions = *open_mentions;
        let chip = pressable(
            row()
                .key(format!("master-starter/{idx}"))
                .role("button")
                .label(*label)
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(k.radius.md)
                .center_y()
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(icon(&ICON_SPARK, 12.0).color(c.text_accent))
                .child(
                    text(*label)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                ),
            false,
            k,
        )
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            if auto {
                s.submit_master_prompt(&prompt_str, tx);
            } else {
                s.prefill_master_prompt(&prompt_str, mentions, tx);
            }
            s.apply_pending_layout_effects(tx);
        });
        box_col = box_col.child(chip);
    }

    box_col
}

/// Who gets the message, in front of the input on Hub's page. The first word of the message can
/// change it, and the menu can start a thread instead.
fn hub_to_pill(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let recipient = s.hub_recipient();
    let (label, color, fill, border) = match recipient {
        HubRecipient::Hub => ("To Hub", c.text_base, c.layer_02, c.border_weak),
        HubRecipient::R3 => {
            ("Changes r3", c.text_accent, c.bg_accent.alpha(0.14), c.bg_accent.alpha(0.40))
        }
        HubRecipient::Events => ("r3 hub", c.text_base, c.layer_03, c.border_base),
    };
    row()
        .key("hub-to")
        .role("button")
        .tab_stop(k)
        .expanded(s.master_feed.to_menu_open)
        .label(format!("Recipient: {label}"))
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .shrink_by(0.0)
        .cursor(Cursor::Pointer)
        .fill(fill)
        .border(1.0, border)
        .hover_fill(c.layer_03)
        .on_press(|s: &mut AppState| {
            s.master_feed.to_menu_open = !s.master_feed.to_menu_open;
            s.master_feed.bump();
        })
        .child(text(label).font(k.ty.small_medium).color(color).nowrap())
        .child(icon(&ICON_CHEVRON_DOWN, 9.5).color(c.text_faint))
}

/// The menu of [`hub_to_pill`], in the window's overlay layer.
pub(crate) fn mount_hub_to_menu(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if !s.master_feed.to_menu_open {
        return;
    }
    let c = &k.c;
    let item = |key: String, title: String, detail: Option<String>, is_picked: bool| {
        row()
            .key(key)
            .role("menuitem")
            .tab_stop(k)
            .label(title.clone())
            .w_full()
            .min_h(28.0)
            .px(8.0)
            .gap(8.0)
            .radius(k.radius.sm)
            .center_y()
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .child(
                row().w(12.0).center().shrink_by(0.0).children(
                    is_picked.then(|| icon(&ICON_CHECK, 11.0).color(c.text_accent)),
                ),
            )
            .child(
                text(title)
                    .shrink()
                    .min_w(0.0)
                    .font(k.ty.ui)
                    .color(c.text_strong)
                    .truncate(),
            )
            .children(detail.map(|words| {
                text(words).font(k.ty.small).color(c.text_faint).nowrap()
            }))
    };
    let env = s.home_master_env_id();
    let projects: Vec<crate::protocol::ProjectShell> = s
        .projects_in_env(&env)
        .into_iter()
        .filter(|p| p.archived_at.is_none() && !s.is_project_scratch_in_env(&env, p))
        .collect();
    let mut list = col().w_full().gap(1.0).child(
        item(
            "hub-to-item/hub".to_owned(),
            "Hub".to_owned(),
            Some("knows every thread".to_owned()),
            s.hub_recipient() == HubRecipient::Hub,
        )
        .on_press(|s: &mut AppState, tx: &mut Tx| s.address_hub_message(None, tx)),
    );
    if !projects.is_empty() {
        list = list.child(
            row().w_full().h(24.0).px(8.0).center_y().child(
                text("New thread in").font(k.ty.small_medium).color(c.text_faint).nowrap(),
            ),
        );
    }
    let is_long = projects.len() > 7;
    for project in projects {
        let id = project.id.clone();
        list = list.child(
            item(format!("hub-to-item/project/{}", project.id), project.title, None, false)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.address_hub_message(Some(id.clone()), tx);
                }),
        );
    }
    if is_long {
        list = list.h(290.0).scroll(ScrollSpec { stick_bottom: false });
    }
    let body = col()
        .key("hub-to-menu")
        .role("menu")
        .w_full()
        .gap(4.0)
        .child(list)
        .child(h_hairline(k).key("hub-to-menu-div"))
        .child(
            row().w_full().px(8.0).py(3.0).child(
                text("/ui changes r3 · /hub adds a line without an agent")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
            ),
        );
    Popover::new("hub-to-menu-popover")
        .anchor_key("hub-to")
        .placement(Placement::TopStart)
        .gutter(6.0)
        .padding(6.0)
        .width(300.0)
        .label("Recipient")
        .close_on_escape(true)
        .open(true)
        .on_close(|s: &mut AppState| {
            s.master_feed.to_menu_open = false;
            s.master_feed.bump();
        })
        .child(body)
        .build_overlay(k, layer);
}

/// The composer of Hub's page (`on_page`), which says who gets the message, or of the chatbox.
pub(crate) fn master_composer_area(
    s: &AppState,
    input_key: &'static str,
    composer_w: f32,
    on_page: bool,
    k: &Kit,
) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let is_busy = s.is_master_busy();
    let can_send = s.can_send_master();
    let has_uploading = s.has_uploading_master_attachments();
    let has_failed = s.has_failed_master_attachments();
    let master_id = s.master_thread_id().map(str::to_owned);
    let model_target = s.master_model_picker_key().to_owned();
    let plan_mode = s.master_interaction_mode() == "plan";

    let input_k = flush_textarea_kit(k);
    let input_decos = crate::composer_md::composer_decorations(&s.master.input, &input_k);
    let input_strikes = input_decos.strikes;
    let placeholder = match &s.master_feed.composer_mode {
        crate::app::MasterComposerMode::ReplyThread(target) => {
            format!("Reply directly to {}…", target.title)
        }
        crate::app::MasterComposerMode::Master | crate::app::MasterComposerMode::NewWork(_) => {
            if plan_mode {
                "Describe what you want to plan…".to_owned()
            } else if on_page {
                "Ask, start work, or type /".to_owned()
            } else {
                "Ask Hub… @ threads, projects, # PRs, $ skills, / commands".to_owned()
            }
        }
    };
    let input = TextArea::new(&s.master.input)
        .plain()
        .width(None)
        .placeholder(placeholder)
        .auto_grow(1, 7)
        .max_height(180.0)
        .scroll_bar(true)
        .decorations(input_decos.spans)
        .on_edit(|s: &mut AppState| &mut s.master.input)
        .on_change(|s: &mut AppState, tx| s.master_input_changed(tx))
        .on_input_paste(|s: &mut AppState, content, tx| {
            if !s.can("orchestration:operate") {
                return false;
            }
            if let Some(img) = content.image() {
                s.attach_pasted_png_to_master(img.png());
                return true;
            }
            if !content.files().is_empty() {
                let paths: Vec<std::path::PathBuf> = content.files().to_vec();
                s.attach_files_to_master(&paths);
                return true;
            }
            if crate::composer_md::try_paste_html_fallback(
                &mut s.master.input,
                content.text(),
                content.html(),
            ) {
                s.master_input_changed(tx);
                return true;
            }
            false
        })
        .on_key_preview(|s: &mut AppState, ev, tx| s.master_input_key_preview(ev, tx))
        .on_key(|s: &mut AppState, ev, _| {
            crate::composer_md::handle_markdown_key(&mut s.master.input, ev)
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            if !s.is_master_model_picker_open()
                && let Some((_, items)) = s.master_menu_items()
                && !items.is_empty()
            {
                let idx = s.master.menu_index.min(items.len() - 1);
                s.master_menu_accept(idx, tx);
                return;
            }
            s.submit_master_message(tx);
            s.apply_pending_layout_effects(tx);
        })
        .build(&input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, input_strikes)
        .w_full()
        .chain_on_focus_within_change(|s: &mut AppState, within, _| {
            if within && s.master_feed.focused_row_key.take().is_some() {
                s.master_feed.bump();
            }
        })
        .py(3.0)
        .key(input_key);

    let has_draft_content = !s.master.input.text.trim().is_empty()
        || !s.master.attachments.is_empty()
        || !s.master.attached_threads.is_empty()
        || !s.master.attached_projects.is_empty();
    let stop_only = is_busy && !can_send && !has_draft_content;
    let show_run_controls = is_busy && !stop_only;

    let (send_icon, send_label) = if stop_only {
        (&ICON_STOP, "Stop Hub")
    } else if has_uploading {
        (&ICON_SEND, "Waiting for attachments to upload")
    } else if has_failed {
        (&ICON_SEND, "Retry or remove failed attachments before sending")
    } else if is_busy {
        (&ICON_SEND, "Send now to steer Hub")
    } else {
        (&ICON_SEND, "Send to Hub")
    };
    let send_btn = round_action_icon_btn(
        "master-send-btn",
        RoundAction::of(can_send, stop_only),
        send_icon,
        (send_label, if stop_only { None } else { can_send.then_some("↩") }),
        !can_operate || (!stop_only && !can_send),
        move |s: &mut AppState, tx: &mut Tx| {
            if stop_only {
                s.interrupt_master_thread();
            } else {
                s.submit_master_message(tx);
                s.apply_pending_layout_effects(tx);
            }
        },
        k,
    );

    let attach_btn = icon_tooltip(
        IconButton::new(&ICON_PAPERCLIP)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Regular)
            .label("Attach files or images")
            .disabled(!can_operate)
            .on_press(move |_: &mut AppState, tx: &mut Tx| {
                let options = FileDialogOptions {
                    title: "Attach images or files".into(),
                    ..Default::default()
                };
                tx.open_files(options, move |s: &mut AppState, result, tx| match result {
                    Ok(Some(paths)) if !paths.is_empty() => {
                        s.attach_files_to_master(&paths);
                        s.master.input.focused = true;
                        tx.focus(input_key, false);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        s.error_banner = Some(format!("Could not open file picker: {err}"));
                    }
                });
            })
            .build(k),
        "master-attach-btn",
        "Attach files or images",
        None,
        Placement::Top,
    );

    let can_attach_current = s.selected_thread.as_deref().is_some_and(|tid| {
        !s.is_master_thread(tid)
            && !s.draft_threads.contains(tid)
            && !s.master.attached_threads.iter().any(|(_, id, _)| id == tid)
    });

    let mut tools = row()
        .key("master-composer-tools")
        .gap(4.0)
        .center_y()
        .child(attach_btn);

    if cfg!(target_os = "macos") && s.speech_listening && s.dictating_master() {
        tools = tools.child(voice_listening_pill(
            "master-mic-btn",
            s.speech_level,
            composer_w >= 460.0,
            k,
        ));
    } else if cfg!(target_os = "macos") {
        tools = tools.child(icon_tooltip(
            IconButton::new(&ICON_MIC)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Regular)
                .label("Dictate with macOS Speech")
                .disabled(!can_operate)
                .on_press(|s: &mut AppState| s.toggle_master_speech_dictation())
                .build(k),
            "master-mic-btn",
            "Voice dictation (macOS Speech)",
            Some("⇧⌘D"),
            Placement::Top,
        ));
    }

    if can_attach_current {
        tools = tools.child(
            row()
                .key("master-attach-current")
                .role("button")
                .tab_stop(k)
                .label("Attach current thread as context")
                .h(24.0)
                .px(7.0)
                .gap(4.0)
                .radius(6.0)
                .center_y()
                .shrink_by(0.0)
                .cursor(Cursor::Pointer)
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .hover_fill(c.layer_02)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.attach_current_thread_to_master(tx);
                })
                .child(icon(&ICON_PLUS, 11.0).color(c.icon_muted))
                .child(
                    text("Current")
                        .font(k.ty.small_medium)
                        .color(c.text_muted)
                        .nowrap(),
                ),
        );
    }
    tools = tools.child(
        row()
            .key("master-mention-trigger")
            .role("button")
            .tab_stop(k)
            .label("Reference a thread or project (@)")
            .h(24.0)
            .px(7.0)
            .gap(3.0)
            .radius(6.0)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .fill(if s.master.mention_open {
                neutral_selection_fill(k)
            } else {
                c.layer_01
            })
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| s.toggle_master_mention_picker(tx))
            .child(
                text("@ Tag")
                    .font(k.ty.small_medium)
                    .color(c.text_muted)
                    .nowrap(),
            ),
    );
    tools = tools.child(plan_button(Some(&model_target), plan_mode, k));

    let split_tools = composer_w < 560.0;
    let compact_model = !split_tools || composer_w < 430.0;
    let model_trigger = model_button(s, Some(&model_target), compact_model, k);

    let mut actions = row()
        .key("master-composer-actions")
        .gap(6.0)
        .center_y();
    if split_tools {
        actions = actions.w_full().child(model_trigger).child(el().grow(1.0));
    } else {
        actions = actions
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .child(el().grow(1.0))
            .child(model_trigger);
    }
    if show_run_controls {
        if can_send && master_id.is_some() {
            actions = actions.child(icon_tooltip(
                Button::new("Queue")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if s.queue_master_message(tx) {
                            tx.focus(input_key, false);
                        }
                    })
                    .build(k)
                    .h(CONTROL_H_TOOLBAR)
                    .radius(k.radius.md),
                "master-queue-btn",
                "Send after the current run",
                Some("⌘↩"),
                Placement::Top,
            ));
        }
        actions = actions.child(round_action_icon_btn(
            "master-stop-btn",
            RoundAction::Stop,
            &ICON_STOP,
            ("Stop Hub", None),
            !can_operate,
            |s: &mut AppState| s.interrupt_master_thread(),
            k,
        ));
    }
    actions = actions.child(send_btn);

    let toolbar = if split_tools {
        col().w_full().gap(5.0).child(tools.w_full().flex_wrap()).child(actions)
    } else {
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(tools)
            .child(actions)
    };

    let rim = Rim::of(
        s.master.input.focused,
        s.active_tab == crate::app::WorkspaceTab::Chat && s.is_chat_composer_mounted(),
    );
    let mut card = typing_card("master-composer-card", rim, k)
        .w_full()
        .px(10.0)
        .pt(7.0)
        .pb(7.0)
        .gap(6.0)
        .on_drop_hover(|s: &mut AppState, hovered, _| {
            s.master.drop_hover = hovered;
        })
        .on_drop_files(move |s: &mut AppState, paths, tx| {
            if s.can("orchestration:operate") {
                s.attach_files_to_master(paths);
                s.master.input.focused = true;
                tx.focus(input_key, false);
            } else {
                s.master.drop_hover = false;
            }
        });
    if s.master.drop_hover {
        card = card
            .fill(c.layer_02)
            .border(1.5, c.bg_accent)
            .child(
                row()
                    .key("master-drop-hint")
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .gap(6.0)
                    .radius(8.0)
                    .fill(c.bg_accent.alpha(0.12))
                    .center_y()
                    .child(icon(&ICON_PAPERCLIP, 13.0).color(c.bg_accent))
                    .child(
                        text("Drop images or files to attach")
                            .font(k.ty.small_medium)
                            .color(c.bg_accent),
                    ),
            );
    }
    card = card
        .children(attached_chips_strip(s, can_operate, k))
        .child(
            // A direct reply has a line of its own above that says who gets it.
            if on_page && matches!(s.master_feed.composer_mode, MasterComposerMode::Master | MasterComposerMode::NewWork(_)) {
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(hub_to_pill(s, k))
                    .child(col().grow(1.0).shrink().min_w(0.0).child(input))
            } else {
                input
            },
        )
        .child(toolbar);

    let mut wrapper = col().w_full().gap(6.0);
    if let Some(ref tid) = master_id
        && let Some(stop_row) = render_run_stop(s, tid, k)
    {
        wrapper = wrapper.child(stop_row);
    }
    let queued = s.master_queued_runs();
    if !queued.is_empty() {
        let count = queued.len();
        let preview = queued
            .first()
            .map(|q| single_line_title(&q.text))
            .unwrap_or_default();
        let summary = if preview.is_empty() {
            format!("{count} queued")
        } else if count == 1 {
            format!("Queued: {preview}")
        } else {
            format!("{count} queued · {preview}")
        };
        wrapper = wrapper.child(
            row()
                .key("master-queued-bar")
                .w_full()
                .px(9.0)
                .py(5.0)
                .gap(6.0)
                .radius(8.0)
                .center_y()
                .fill(c.layer_01)
                .border(1.0, c.border_weak)
                .child(
                    text(summary)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .truncate(),
                )
                .child(
                    row()
                        .key("master-queued-steer")
                        .role("button")
                        .label("Steer first queued message")
                        .px(6.0)
                        .py(2.0)
                        .radius(5.0)
                        .shrink_by(0.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(c.layer_02)
                        .on_press(|s: &mut AppState| {
                            s.steer_first_master_queued_run();
                        })
                        .child(
                            text("Steer")
                                .font(k.ty.small_medium)
                                .color(c.text_accent),
                        ),
                ),
        );
    }
    wrapper.child(card)
}

/// Shared Master status colors + short status pill for both the sidebar dock and fallback pill.
fn dock_status_visuals(s: &AppState, k: &Kit) -> (Color, Color, Color, Option<(String, Color)>) {
    let c = &k.c;
    let dark = is_dark(k);
    let busy = s.is_master_busy();
    let unseen = s.has_unseen_master();
    let open = s.is_master_chatbox_visible();

    if open {
        (
            c.text_accent,
            c.bg_accent.alpha(0.55),
            c.bg_accent.alpha(if dark { 0.14 } else { 0.10 }),
            None,
        )
    } else if busy {
        (
            c.text_accent,
            c.bg_accent.alpha(0.45),
            c.bg_accent.alpha(if dark { 0.12 } else { 0.08 }),
            Some(("Working".to_owned(), c.text_accent)),
        )
    } else if unseen {
        (
            c.success.fg,
            c.success.fg.alpha(0.45),
            c.success.fg.alpha(if dark { 0.11 } else { 0.08 }),
            Some(("Reply".to_owned(), c.success.fg)),
        )
    } else {
        (
            c.text_accent,
            c.border_weak,
            if dark { c.layer_01.alpha(0.75) } else { c.layer_01 },
            None,
        )
    }
}

/// Option C resting dock: anchored cleanly at the bottom of the thread sidebar (never touches the
/// main chat composer). Clicking toggles the floating Master chatbox (`⌘.`).
pub fn sidebar_master_dock(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let busy = s.is_master_busy();
    let open = s.is_master_chatbox_visible();
    let (icon_color, border_color, fill_color, badge) = dock_status_visuals(s, k);

    let mut dock_btn = row()
        .key("master-dock-sidebar")
        .role("button")
        .tab_stop(k)
        .label(if open {
            "Minimize Hub chatbox"
        } else {
            "Open Hub chatbox"
        })
        .w_full()
        .h(34.0)
        .px(8.0)
        .gap(7.0)
        .radius(k.radius.md)
        .center_y()
        .cursor(Cursor::Pointer)
        .fill(fill_color)
        .border(1.0, border_color)
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.toggle_master_chatbox();
            s.apply_pending_layout_effects(tx);
        })
        .child(
            row()
                .size(20.0, 20.0)
                .radius(10.0)
                .center()
                .shrink_by(0.0)
                .fill(c.bg_accent.alpha(0.16))
                .child(if busy {
                    loading_spinner(11.0, icon_color)
                } else {
                    icon(&ICON_SPARK, 11.5).color(icon_color)
                }),
        )
        .child(
            text("Hub")
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .nowrap(),
        )
        .child(el().grow(1.0));

    if let Some((badge_text, badge_color)) = badge {
        dock_btn = dock_btn.child(
            row()
                .h(18.0)
                .px(6.0)
                .radius(9.0)
                .center()
                .shrink_by(0.0)
                .fill(badge_color.alpha(0.15))
                .child(
                    text(badge_text)
                        .font(k.ty.small_medium)
                        .color(badge_color)
                        .nowrap(),
                ),
        );
    } else {
        dock_btn = dock_btn.child(text("⌘.").font(k.ty.small).color(c.text_faint));
    }

    dock_btn = dock_btn.child(
        icon(if open { &ICON_CHEVRON_DOWN } else { &ICON_CHEVRON_UP }, 12.0).color(c.text_faint),
    );

    col()
        .key("master-dock-sidebar-wrap")
        .w_full()
        .px(8.0)
        .pt(4.0)
        .pb(8.0)
        .shrink_by(0.0)
        .child(dock_btn)
}

/// Shared timeline feed + popovers (switch menu, scroll-to-bottom, model picker) used by both the
/// floating Master chatbox and the detached Floating Master HUD window.
pub(crate) fn master_timeline_stage(
    s: &AppState,
    feed_w: f32,
    scroll_key: String,
    include_model_picker: bool,
    popover_lane: MasterPopoverLane,
    k: &Kit,
) -> El {
    let c = &k.c;
    let master_id = s.home_master_thread_id().map(str::to_owned);
    let master_shell = s.master_thread();

    let mut feed = col().w_full().min_w(0.0).gap(10.0);
    if let Some(ref tid) = master_id {
        let items = s.home_master_timeline_slice();
        if items.is_empty() {
            if s.is_focused_env_home_master() && s.loading_threads.contains(tid) {
                feed = feed.child(
                    centered_status(
                        Some(loading_spinner(14.0, c.text_muted)),
                        "Loading Hub…",
                        None,
                        None,
                        k,
                    )
                    .py(36.0),
                );
            } else {
                feed = feed.child(starter_prompts_list(k));
            }
        } else {
            let chat_k = timeline::chat_kit(s, k);
            let home_env = s.home_master_env_id();
            let restricted = !s.is_focused_env_home_master();
            feed = timeline::append_timeline_items_plain(
                feed,
                s,
                items,
                master_shell,
                Some(&home_env),
                feed_w,
                restricted,
                &chat_k,
            );
        }
    } else if s.is_master_launching() {
        feed = feed.child(
            centered_status(
                Some(loading_spinner(14.0, c.text_accent)),
                "Starting Hub…",
                Some("Preparing workspace on server."),
                None,
                k,
            )
            .py(36.0),
        );
    } else {
        feed = feed.child(starter_prompts_list(k));
    }

    let scroll_key_jump = scroll_key.clone();
    let scroll_area = scroll_pane(
        "master-area",
        scroll_key.clone(),
        col()
            .key(scroll_key)
            .px(12.0)
            .py(10.0)
            .scroll(ScrollSpec { stick_bottom: true })
            .scroll_anchor()
            .on_at_bottom_if(|s: &mut AppState, at_bottom: bool| {
                let next = !at_bottom;
                let changed = s.master.away_from_bottom != next;
                s.master.away_from_bottom = next;
                changed
            })
            .child(feed),
        k,
    );

    let stage = col()
        .key("master-stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll_area);

    attach_master_stage_popovers(
        stage,
        s,
        Some(scroll_key_jump),
        include_model_picker,
        popover_lane,
        k,
    )
}

/// Pins Master's floating popovers (switch menu, scroll-to-bottom jump, model picker, `@` mention
/// picker, and `/` command menu) onto any Master timeline stage container.
pub(crate) fn attach_master_stage_popovers(
    mut stage: El,
    s: &AppState,
    // Chatbox scroll key for its own scroll-to-bottom pill; `None` on Hub's page, whose stream
    // mounts `hub-scroll-newest` inside its own scroll container.
    chat_scroll_key: Option<String>,
    include_model_picker: bool,
    lane: MasterPopoverLane,
    k: &Kit,
) -> El {
    let c = &k.c;
    let by_composer = |align_end: bool, child: El| {
        let mut inner = col().w_full();
        if let Some(max_w) = lane.max_w {
            inner = inner.max_w(max_w);
        }
        if align_end {
            inner = inner.items_end();
        }
        col()
            .pin(Some(lane.inset_x), None, Some(lane.inset_x), Some(6.0))
            .items_center()
            .child(inner.child(child))
    };
    if let Some(switch_menu) = switch_thread_popover(s, k) {
        stage = stage.child(
            col()
                .pin(Some(10.0), Some(6.0), Some(10.0), None)
                .child(switch_menu),
        );
    }

    if s.master.away_from_bottom
        && let Some(scroll_key_jump) = chat_scroll_key.clone()
    {
        let jump = icon_tooltip(
            icon_tile(
                28.0,
                14.0,
                "Scroll to bottom",
                &ICON_CHEVRON_DOWN,
                13.0,
                c.text_base,
                k,
            )
            .fill(c.layer_01)
            .border(1.0, c.border_base)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.master.away_from_bottom = false;
                tx.scroll_to_bottom(scroll_key_jump.clone());
            }),
            "master-scroll-bottom",
            "Scroll to bottom",
            None,
            Placement::Top,
        );
        stage = stage.child(col().pin(None, None, Some(12.0), Some(10.0)).child(jump));
    }

    let picker_target = s.master_model_picker_key();
    if include_model_picker && s.side_chat_model_picker_thread.as_deref() == Some(picker_target) {
        stage = stage.child(by_composer(
            true,
            side_chat_model_picker_popover(s, picker_target, k),
        ));
    }

    let compact = lane.composer_w < 460.0;
    if let Some(mentions) = mention_popover(s, compact, lane.mention_max_h, k) {
        stage = stage.child(by_composer(false, mentions));
    } else if !s.is_master_model_picker_open()
        && let Some((trigger, items)) = s.master_menu_items()
    {
        stage = stage.child(by_composer(
            false,
            master_command_menu_popover(s, &trigger, &items, k),
        ));
    }

    stage
}

/// Mounts the bottom-left Master floating launcher (when the thread sidebar is hidden) OR the
/// open, corner-resizable website-style Master Chatbox in the window's overlay layer.
#[allow(clippy::too_many_arguments)]
pub fn mount_master_chatbox(
    s: &AppState,
    window: (f32, f32),
    rail_left: f32,
    rail_right: f32,
    toolbar_h: f32,
    bottom_taken: f32,
    sidebar_visible: bool,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if s.needs_connection() {
        return;
    }

    let c = &k.c;
    let (win_w, win_h) = window;

    // Minimized fallback pill: shown only when the sidebar is NOT visible (PRs, Automations,
    // Usage, custom panels, or collapsed sidebar via ⌘B) so Master is still one click away.
    if !s.is_master_chatbox_visible() {
        if sidebar_visible || s.is_master_page_active() {
            return;
        }
        let compact_orb = s.on_threads_page();
        let busy = s.is_master_busy();
        let (icon_color, border_color, fill_color, badge) = dock_status_visuals(s, k);

        let mut pill = row()
            .key("master-dock-pill")
            .role("button")
            .tab_stop(k)
            .label("Open Hub chatbox")
            .h(34.0)
            .px(if compact_orb { 8.0 } else { 10.0 })
            .gap(6.0)
            .radius(17.0)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(c.surface_float)
            .border(1.0, border_color)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.toggle_master_chatbox();
                s.apply_pending_layout_effects(tx);
            })
            .child(
                row()
                    .size(20.0, 20.0)
                    .radius(10.0)
                    .center()
                    .shrink_by(0.0)
                    .fill(fill_color)
                    .child(if busy {
                        loading_spinner(11.0, icon_color)
                    } else {
                        icon(&ICON_SPARK, 11.5).color(icon_color)
                    }),
            );

        if compact_orb {
            if s.has_unseen_master() {
                pill = pill.child(status_dot(c.success.fg));
            }
        } else {
            pill = pill.child(
                text("Hub")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .nowrap(),
            );
            if let Some((badge_text, badge_color)) = badge {
                pill = pill.child(
                    row()
                        .h(18.0)
                        .px(6.0)
                        .radius(9.0)
                        .center()
                        .shrink_by(0.0)
                        .fill(badge_color.alpha(0.15))
                        .child(
                            text(badge_text)
                                .font(k.ty.small_medium)
                                .color(badge_color)
                                .nowrap(),
                        ),
                );
            }
            pill = pill.child(icon(&ICON_CHEVRON_UP, 12.0).color(c.text_faint));
        }

        let left = rail_left + 12.0;
        let bottom = bottom_taken + 12.0;
        layer.push(
            col()
                .key("master-dock-pill-anchor")
                .pin(Some(left), None, None, Some(bottom))
                .child(elevate_floating(pill, k)),
        );
        return;
    }

    // Open website-style floating chatbox anchored at the bottom-left of the window.
    let left_anchor = rail_left + 8.0;
    let bottom_anchor = bottom_taken + 8.0;
    let avail_w = (win_w - left_anchor - rail_right - 16.0)
        .clamp(MASTER_CHATBOX_MIN_W, MASTER_CHATBOX_MAX_W);
    let avail_h = (win_h - toolbar_h - bottom_anchor - 12.0)
        .clamp(MASTER_CHATBOX_MIN_H, MASTER_CHATBOX_MAX_H);
    s.master.max_fit_w.set(avail_w);
    s.master.max_fit_h.set(avail_h);

    let expanded = s.is_master_expanded();
    let (pref_w, pref_h) = s.master_chatbox_preferred_size();
    let width = if expanded { avail_w } else { pref_w.min(avail_w) }.floor();
    let height = if expanded { avail_h } else { pref_h.min(avail_h) }.floor();
    s.master.chatbox_w.set(width);
    s.master.chatbox_h.set(height);

    let master_id = s.master_thread_id().map(str::to_owned);
    let is_busy = s.is_master_busy();

    let title_badge = row()
        .size(20.0, 20.0)
        .radius(10.0)
        .center()
        .shrink_by(0.0)
        .fill(c.bg_accent.alpha(0.16))
        .child(if is_busy {
            loading_spinner(11.0, c.text_accent)
        } else {
            icon(&ICON_SPARK, 11.5).color(c.text_accent)
        });
    let title_trigger = if master_id.is_some() {
        row()
            .key("master-chatbox-switch")
            .role("button")
            .tab_stop(k)
            .label("Hub options")
            .h(26.0)
            .px(6.0)
            .gap(5.0)
            .radius(k.radius.sm)
            .center_y()
            .shrink_by(0.0)
            .cursor(Cursor::Pointer)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState| s.toggle_master_switch_menu())
            .child(title_badge)
            .child(
                text("Hub")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .nowrap(),
            )
            .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.text_faint))
    } else {
        row()
            .key("master-chatbox-title")
            .h(26.0)
            .px(6.0)
            .gap(5.0)
            .center_y()
            .shrink_by(0.0)
            .child(title_badge)
            .child(
                text("Hub")
                    .font(k.ty.ui_medium)
                    .color(c.text_strong)
                    .nowrap(),
            )
    };

    let expand_btn = icon_tooltip(
        IconButton::new(if expanded { &ICON_MINIMIZE } else { &ICON_MAXIMIZE })
            .label(if expanded {
                "Restore Hub size"
            } else {
                "Expand Hub"
            })
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .on_press(|s: &mut AppState| s.toggle_master_expanded())
            .build(k),
        "master-chatbox-expand",
        if expanded { "Restore size" } else { "Expand Hub" },
        None,
        Placement::Bottom,
    );

    let minimize_btn = icon_tooltip(
        IconButton::new(&ICON_CHEVRON_DOWN)
            .label("Minimize Hub")
            .control_size(ControlSize::Small)
            .variant(IconButtonVariant::GhostMuted)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.close_master_chatbox();
                s.apply_pending_layout_effects(tx);
            })
            .build(k),
        "master-chatbox-minimize",
        "Minimize Hub",
        Some("⌘."),
        Placement::Bottom,
    );

    let header = row()
        .key("master-chatbox-header")
        .w_full()
        .h(40.0)
        .pl(8.0)
        .pr(12.0)
        .gap(5.0)
        .center_y()
        .shrink_by(0.0)
        .fill(c.layer_01.alpha(0.65))
        .child(title_trigger)
        .child(el().grow(1.0))
        .child(expand_btn)
        .child(minimize_btn);

    let feed_w = (width - 28.0).max(200.0).floor();
    let composer_w = (width - 20.0).max(260.0);
    let stage = master_timeline_stage(
        s,
        feed_w,
        MASTER_SCROLL_KEY.to_owned(),
        false,
        MasterPopoverLane {
            inset_x: 10.0,
            max_w: None,
            composer_w,
            mention_max_h: (height - 210.0).clamp(110.0, 280.0),
        },
        k,
    );

    let composer = col()
        .w_full()
        .px(10.0)
        .pt(6.0)
        .pb(10.0)
        .shrink_by(0.0)
        .child(master_composer_area(s, MASTER_INPUT_KEY, composer_w, false, k));

    let border_col = if is_dark(k) {
        c.bg_accent.alpha(0.36)
    } else {
        c.border_base
    };

    let card = col()
        .key("master-chatbox")
        .role("region")
        .label("Hub chatbox")
        .w(width)
        .h(height)
        .radius(k.radius.lg)
        .fill(c.bg_deep)
        .border(1.0, border_col)
        .clip_rounded(k.radius.lg)
        // Consume clicks on blank regions so they never fall through to the sidebar dock or
        // workspace underneath, while dismissing any open Master popover.
        .on_press(|s: &mut AppState| {
            s.master.switch_menu_open = false;
            s.master.mention_open = false;
            if s.detect_master_trigger().is_some() {
                s.dismiss_master_menu();
            }
            if s.is_master_model_picker_open() {
                s.side_chat_model_picker_thread = None;
                s.model_picker_search.focused = false;
                s.model_picker_permissions_open = false;
            }
        })
        .child(header)
        .child(h_hairline(k).key("master-header-div"))
        .child(stage)
        .child(h_rule(k).key("master-composer-div"))
        .child(composer);

    // Resize grips sit outside the card border so they never cover the minimize button or the
    // feed scrollbar.
    let right_grip = el()
        .key("master-chatbox-resize-right")
        .role("separator")
        .label("Resize Hub width (double-click to reset)")
        .w(6.0)
        .pin(None, Some(10.0), Some(-6.0), Some(10.0))
        .cursor(Cursor::ResizeEw)
        .hover_fill(c.border_focus.alpha(0.35))
        .radius(3.0)
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                if drag.clicks == 2 {
                    s.reset_master_chatbox_size();
                } else {
                    s.master.resizing = true;
                    drag.data_xy = [s.master.chatbox_w.get(), s.master.chatbox_h.get()];
                }
            }
            Phase::Move => {
                if s.master.resizing {
                    s.resize_master_chatbox(drag.data_xy[0] + drag.dx, drag.data_xy[1]);
                    tx.instant();
                }
            }
            Phase::Up => {
                if s.master.resizing {
                    s.master.resizing = false;
                    if drag.cancelled() {
                        s.resize_master_chatbox(drag.data_xy[0], drag.data_xy[1]);
                    } else {
                        s.save_persisted();
                    }
                }
            }
        });

    let top_grip = el()
        .key("master-chatbox-resize-top")
        .role("separator")
        .label("Resize Hub height (double-click to reset)")
        .h(6.0)
        .pin(Some(10.0), Some(-6.0), Some(10.0), None)
        .cursor(Cursor::ResizeNs)
        .hover_fill(c.border_focus.alpha(0.35))
        .radius(3.0)
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                if drag.clicks == 2 {
                    s.reset_master_chatbox_size();
                } else {
                    s.master.resizing = true;
                    drag.data_xy = [s.master.chatbox_w.get(), s.master.chatbox_h.get()];
                }
            }
            Phase::Move => {
                if s.master.resizing {
                    s.resize_master_chatbox(drag.data_xy[0], drag.data_xy[1] - drag.dy);
                    tx.instant();
                }
            }
            Phase::Up => {
                if s.master.resizing {
                    s.master.resizing = false;
                    if drag.cancelled() {
                        s.resize_master_chatbox(drag.data_xy[0], drag.data_xy[1]);
                    } else {
                        s.save_persisted();
                    }
                }
            }
        });

    let corner_grip = el()
        .key("master-chatbox-resize-corner")
        .role("separator")
        .label("Resize Hub chatbox (double-click to reset)")
        .size(12.0, 12.0)
        .pin(None, Some(-6.0), Some(-6.0), None)
        .cursor(Cursor::ResizeNesw)
        .hover_fill(c.border_focus.alpha(0.45))
        .radius(6.0)
        .on_drag(|s: &mut AppState, drag, tx: &mut Tx| match drag.phase {
            Phase::Down => {
                if drag.clicks == 2 {
                    s.reset_master_chatbox_size();
                } else {
                    s.master.resizing = true;
                    drag.data_xy = [s.master.chatbox_w.get(), s.master.chatbox_h.get()];
                }
            }
            Phase::Move => {
                if s.master.resizing {
                    s.resize_master_chatbox(
                        drag.data_xy[0] + drag.dx,
                        drag.data_xy[1] - drag.dy,
                    );
                    tx.instant();
                }
            }
            Phase::Up => {
                if s.master.resizing {
                    s.master.resizing = false;
                    if drag.cancelled() {
                        s.resize_master_chatbox(drag.data_xy[0], drag.data_xy[1]);
                    } else {
                        s.save_persisted();
                    }
                }
            }
        });

    let shell = col()
        .key("master-chatbox-shell")
        .pin(Some(left_anchor), None, None, Some(bottom_anchor))
        .child(elevate_overlay(card, k))
        .child(right_grip)
        .child(top_grip)
        .child(corner_grip);

    layer.push(shell);

    // Mount the 3-pane model picker in the outer overlay layer so shrinking the chatbox to
    // 320×320 never clips the picker inside the rounded card (works before and after first launch).
    let picker_target = s.master_model_picker_key();
    if s.side_chat_model_picker_thread.as_deref() == Some(picker_target) {
        let picker_max_w = (win_w - left_anchor - rail_right - 16.0).clamp(320.0, 620.0);
        let picker_bottom = (bottom_anchor + 86.0).min((win_h - toolbar_h - 320.0).max(12.0));
        layer.push(
            col()
                .key("master-model-picker-anchor")
                .pin(Some(left_anchor), None, None, Some(picker_bottom))
                .w(picker_max_w)
                .child(side_chat_model_picker_popover(s, picker_target, k)),
        );
    }
}

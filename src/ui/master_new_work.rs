#![forbid(unsafe_code)]

//! Centered New Thread popup over any tab (`+ New work` / `⌘N`), mirroring the full-page
//! Draft Hero canvas (`src/ui/timeline/draft_hero.rs`) with native project menu, Local/Worktree
//! toggle, searchable Base Branch & `#PR` picker, multi-environment selector, 3-pane Model +
//! Reasoning Effort picker, Plan/Build toggle, attachments, and permissions — launching
//! deterministically at 0 Hub tokens (`↩` background, `⌘↩` open).

use rune::{
    Color, Cursor, El, FileDialogOptions, Key, PointerButton, PointerEvent, ScrollSpec, TextEdit,
    Tx, col, el, icon, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, Placement, Popover, TextArea, TextInput};

use crate::app::{
    AppState, ComposerTriggerKind, MASTER_NEW_WORK_ATTACHMENT_TARGET,
    MASTER_NEW_WORK_COMMAND_LIST_KEY, MASTER_NEW_WORK_INPUT_KEY, MASTER_NEW_WORK_MODEL_TARGET,
    Reach,
};
use crate::protocol::single_line_title;
use crate::ui::composer::{
    Rim, RoundAction, flush_textarea_kit, master_new_work_model_picker_popover, model_button,
    plan_button, render_attachment_chip, round_action_icon_btn, typing_card,
};
use crate::ui::sidebar::project_monogram_badge;
use crate::ui::theme::{
    CONTROL_H_LG, CONTROL_H_MD, ICON_BRANCH, ICON_CHECK, ICON_CHEVRON_DOWN, ICON_FILE, ICON_FOLDER,
    ICON_MIC, ICON_MONITOR, ICON_PAPERCLIP, ICON_PR, ICON_SEARCH, ICON_SEND, ICON_SHIELD,
    ICON_SLASH, ICON_SPARK, SCROLL_FADE, close_icon_btn, elevate_floating, elevate_overlay, h_rule,
    icon_tooltip, menu_option_row, meta_font, pill_segment, pill_track, pr_look, selection_fill,
    status_dot, voice_listening_pill,
};

type NewWorkBasePrRow = (u64, String, String, String, String, bool);

fn popup_card_width(win_w: f32) -> f32 {
    (crate::ui::custom::chat_column_w() + 52.0).min((win_w - 32.0).max(300.0))
}

fn popup_pad_x(card_w: f32) -> f32 {
    if card_w < 540.0 { 16.0 } else { 26.0 }
}

fn new_work_base_picker_items(s: &AppState) -> (Vec<NewWorkBasePrRow>, Vec<String>) {
    let query = s.master_feed.new_work.base_search.text.trim();
    let q_lower = query.to_ascii_lowercase();
    let prs = s.master_new_work_base_pr_matches(query);
    let mut branches: Vec<String> = s
        .master_new_work_base_ref_candidates()
        .into_iter()
        .filter(|cand| q_lower.is_empty() || cand.to_ascii_lowercase().contains(&q_lower))
        .collect();
    if q_lower.is_empty() && branches.len() > 16 {
        branches.truncate(16);
    }
    (prs, branches)
}

fn project_choice(s: &AppState, width: f32, k: &Kit) -> El {
    let c = &k.c;
    let target_env = s.master_new_work_env_id();
    let project = s.master_new_work_project();
    let scratch = s.master_new_work_is_no_project();
    let scratch_root = s.scratch_workspace_root_in_env(&target_env);
    let label = if scratch {
        "Choose a project".to_owned()
    } else {
        project
            .as_ref()
            .map(|p| single_line_title(&p.title))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Choose a project".to_owned())
    };
    let open = s.master_feed.new_work.project_menu_open;
    let trigger = row()
        .key("master-launch-project")
        .role("button")
        .label(format!("Choose project, {label}"))
        .focusable(true)
        .focus_ring(2.0, 1.0, c.border_focus)
        .h(CONTROL_H_LG)
        .px(10.0)
        .gap(7.0)
        .center_y()
        .radius(k.radius.md)
        .cursor(Cursor::Pointer)
        .fill(if open { c.layer_02 } else { c.layer_01 })
        .border(1.0, if open { c.border_strong } else { c.border_weak })
        .hover_fill(c.layer_02)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            crate::ui::native_menus::open_master_new_work_project_menu(
                s,
                "master-launch-project",
                tx,
            );
        })
        .child(if scratch || project.is_none() {
            icon(&ICON_FOLDER, 15.0).color(c.icon_muted)
        } else {
            project_monogram_badge(&label, 18.0, k)
        })
        .child(
            text(label)
                .max_w((width - 240.0).clamp(96.0, 320.0))
                .font(k.ty.ui_medium)
                .color(c.text_strong)
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 13.0).color(c.icon_muted));

    let mut choices = row()
        .key("master-launch-project-choice")
        .center_y()
        .gap(6.0)
        .child(trigger);
    if scratch {
        if let Some(folder) = scratch_root {
            choices = choices.child(
                text(format!("Scratch · {folder}"))
                    .max_w((width - 185.0).max(80.0))
                    .truncate()
                    .font(k.ty.ui)
                    .color(c.text_muted),
            );
        }
    } else if scratch_root.is_some() {
        choices = choices.child(
            row()
                .key("master-launch-no-project")
                .role("button")
                .label("Start without a project")
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .press_on_return()
                .h(CONTROL_H_LG)
                .px(10.0)
                .center_y()
                .radius(k.radius.md)
                .hover_fill(c.hover)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.set_master_new_work_project(None);
                    s.apply_pending_layout_effects(tx);
                })
                .child(
                    text("Start without a project")
                        .font(k.ty.ui)
                        .color(c.text_muted),
                ),
        );
    }
    choices
}

fn workspace_mode(worktree: bool, k: &Kit) -> El {
    let c = &k.c;
    let choice = |want_worktree: bool, label: &'static str, key: &'static str, help: &'static str| {
        let selected = want_worktree == worktree;
        let ink = if selected { c.text_base } else { c.text_muted };
        let glyph = if want_worktree { &ICON_BRANCH } else { &ICON_FOLDER };
        icon_tooltip(
            pill_segment("", label, selected, Some(icon(glyph, 13.0).color(ink)), k)
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .h(26.0)
                .px(9.0)
                .gap(5.0)
                .radius(6.0)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if !selected {
                        s.set_master_new_work_worktree(want_worktree);
                        s.apply_pending_layout_effects(tx);
                    }
                }),
            key,
            help,
            Some("⇧⌘X"),
            Placement::Bottom,
        )
    };
    pill_track(k)
        .key("master-launch-workspace-mode")
        .gap(2.0)
        .radius(8.0)
        .child(choice(
            false,
            "Local",
            "master-launch-local-btn",
            "Use the project’s working directory",
        ))
        .child(choice(
            true,
            "Worktree",
            "master-launch-worktree",
            "Create a new Git worktree for this thread",
        ))
}

fn workspace_controls(s: &AppState, width: f32, k: &Kit) -> El {
    let c = &k.c;
    let scratch = s.master_new_work_is_no_project();
    let worktree = s.master_new_work_uses_worktree();
    let target_env = s.master_new_work_env_id();
    let host = s.env_label_for(&target_env);
    let compact = width < 505.0;

    let mut left_controls = row().gap(8.0).center_y().shrink().min_w(0.0);
    if !scratch {
        left_controls = left_controls.child(workspace_mode(worktree, k));
    }
    if worktree {
        let base = s.master_new_work_resolved_base_ref();
        let display = if base == "HEAD" {
            "Default branch".to_owned()
        } else if compact
            && base.chars().count() > 15
            && let Some((_, short)) = base.rsplit_once('/')
        {
            format!("…/{short}")
        } else {
            base.clone()
        };
        left_controls = left_controls.child(icon_tooltip(
            row()
                .role("button")
                .label(format!("Choose the base branch, currently {base}"))
                .focusable(true)
                .focus_ring(2.0, 1.0, c.border_focus)
                .h(CONTROL_H_MD)
                .px(8.0)
                .gap(5.0)
                .center_y()
                .radius(k.radius.md)
                .hover_fill(c.hover)
                .cursor(Cursor::Pointer)
                .fill(if s.master_feed.new_work.base_menu_open {
                    c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.toggle_master_new_work_base_menu(tx);
                })
                .children((!compact).then(|| text("from").font(k.ty.small).color(c.text_muted)))
                .child(
                    text(display)
                        .max_w(if compact {
                            (width - 230.0).max(60.0)
                        } else {
                            (width - 405.0).clamp(72.0, 180.0)
                        })
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(icon(&ICON_CHEVRON_DOWN, 12.0).color(c.icon_muted)),
            "master-launch-base-branch-btn",
            format!("Base branch · {base}"),
            Some("⇧⌘G"),
            Placement::Bottom,
        ));
    }

    let multi_env = s.live_environment_count() > 1;
    let mut host_el = row()
        .gap(5.0)
        .shrink()
        .min_w(0.0)
        .center_y()
        .child(icon(&ICON_MONITOR, 14.0).color(if multi_env { c.success.fg } else { c.icon_muted }))
        .child(
            text(host.clone())
                .max_w(if compact { 140.0 } else { 180.0 })
                .font(if multi_env { k.ty.small_medium } else { k.ty.small })
                .color(if multi_env { c.text_base } else { c.text_muted })
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    if multi_env {
        host_el = host_el
            .role("button")
            .label(format!("Switch environment, currently {host}"))
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_MD)
            .px(8.0)
            .radius(k.radius.md)
            .cursor(Cursor::Pointer)
            .fill(if s.master_feed.new_work.env_menu_open {
                c.layer_02
            } else {
                c.layer_01
            })
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState| {
                s.toggle_master_new_work_env_menu();
            })
            .child(icon(&ICON_CHEVRON_DOWN, 11.0).color(c.icon_muted));
    }
    let env_el = icon_tooltip(
        host_el,
        "master-launch-env",
        if multi_env {
            format!("Environment · {host} (click to switch)")
        } else {
            host
        },
        None,
        Placement::Bottom,
    );

    let runtime_mode = s.master_new_work_runtime_mode();
    let full_access = runtime_mode == "full-access";
    let mode = crate::ui::theme::runtime_mode_label(runtime_mode);
    let help = if full_access {
        "Switch to supervised approvals"
    } else {
        "Switch to full access"
    };
    let perm_el = icon_tooltip(
        row()
            .role("button")
            .label(format!("{mode}. {help}"))
            .focusable(true)
            .focus_ring(2.0, 1.0, c.border_focus)
            .h(CONTROL_H_MD)
            .px(9.0)
            .gap(6.0)
            .radius(k.radius.md)
            .center_y()
            .cursor(Cursor::Pointer)
            .fill(c.layer_01)
            .border(1.0, c.border_weak)
            .hover_fill(c.layer_02)
            .on_press(|s: &mut AppState, tx: &mut Tx| {
                s.toggle_master_new_work_runtime_mode();
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(&ICON_SHIELD, 14.0).color(if full_access {
                c.icon_muted
            } else {
                c.warning.fg
            }))
            .child(
                text(mode.to_owned())
                    .font(k.ty.small_medium)
                    .color(c.text_base)
                    .nowrap(),
            ),
        "master-launch-perm",
        help,
        None,
        Placement::Bottom,
    );

    if width < 540.0 {
        let mut stack = col().key("master-launch-workspace-bar").w_full().gap(8.0);
        if !scratch {
            stack = stack.child(left_controls.w_full());
        }
        stack.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(env_el)
                .child(el().grow(1.0))
                .child(perm_el),
        )
    } else {
        row()
            .key("master-launch-workspace-bar")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(left_controls)
            .child(el().grow(1.0))
            .child(env_el)
            .child(perm_el)
    }
}

fn composer_card(s: &AppState, width: f32, k: &Kit) -> El {
    let c = &k.c;
    let target_env = s.master_new_work_env_id();
    let can_operate = s.can_operate_in_env(&target_env);
    let can_send = s.can_send_master_new_work();
    let has_uploading = s.has_uploading_master_new_work_attachments();
    let has_failed = s.has_failed_master_new_work_attachments();
    let plan_mode = s.master_new_work_interaction_mode() == "plan";

    let input_k = flush_textarea_kit(k);
    let input_decos = crate::composer_md::composer_decorations(&s.master_feed.new_work.input, &input_k);
    let input_strikes = input_decos.strikes;
    let placeholder = if plan_mode {
        "Describe what you want to plan…"
    } else {
        "Ask anything. @ files, # pull requests, $ skills, / commands"
    };

    let input = TextArea::new(&s.master_feed.new_work.input)
        .plain()
        .width(None)
        .placeholder(placeholder)
        .auto_grow(2, 8)
        .max_height(200.0)
        .scroll_bar(true)
        .decorations(input_decos.spans)
        .on_edit(|s: &mut AppState| &mut s.master_feed.new_work.input)
        .on_change(|s: &mut AppState, tx| {
            s.after_master_new_work_text_edit(tx);
        })
        .on_input_paste(|s: &mut AppState, content, tx| {
            let env = s.master_new_work_env_id();
            if !s.can_operate_in_env(&env) {
                return false;
            }
            if let Some(img) = content.image() {
                s.attach_pasted_png_to_master_new_work(img.png());
                s.master_feed.bump();
                return true;
            }
            if !content.files().is_empty() {
                let paths: Vec<std::path::PathBuf> = content.files().to_vec();
                s.attach_files_to_master_new_work(&paths);
                s.master_feed.bump();
                return true;
            }
            if crate::composer_md::try_paste_html_fallback(
                &mut s.master_feed.new_work.input,
                content.text(),
                content.html(),
            ) {
                s.after_master_new_work_text_edit(tx);
                return true;
            }
            false
        })
        .on_key_preview(|s: &mut AppState, ev, tx| {
            if ev.key == Key::Escape && s.master_feed.new_work.input.preedit().is_none() {
                if s.is_master_new_work_model_picker_open() {
                    s.close_model_picker(tx);
                    return true;
                }
                if s.master_feed.new_work.has_open_submenu() {
                    s.master_feed.new_work.close_submenus();
                    s.request_focus_master_new_work_input();
                    s.master_feed.bump();
                    return true;
                }
                if s.master_new_work_menu_items().is_some() {
                    s.dismiss_master_new_work_menu();
                    return true;
                }
                if s.speech_listening && s.dictating_master_new_work() {
                    s.stop_dictation();
                    return true;
                }
                s.reset_master_composer_mode();
                s.restore_focus_after_master_new_work(tx);
                return true;
            }
            if !s.is_master_new_work_model_picker_open()
                && !s.master_feed.new_work.has_open_submenu()
                && let Some((_, items)) = s.master_new_work_menu_items()
            {
                match ev.key {
                    Key::Up | Key::Down if !items.is_empty() => {
                        let delta = if ev.key == Key::Up { -1 } else { 1 };
                        s.master_feed.new_work.menu_index = crate::app::step_selection(
                            s.master_feed.new_work.menu_index,
                            items.len(),
                            delta,
                        );
                        tx.scroll_into_view(format!(
                            "master-launch-cmd/{}",
                            items[s.master_feed.new_work.menu_index].id
                        ));
                        s.master_feed.bump();
                        return true;
                    }
                    Key::Tab
                        if !ev.mods.shift
                            && !ev.mods.cmd
                            && !ev.mods.ctrl
                            && !ev.mods.alt
                            && !items.is_empty() =>
                    {
                        let idx = s.master_feed.new_work.menu_index.min(items.len() - 1);
                        s.master_new_work_menu_accept(idx, tx);
                        return true;
                    }
                    _ => {}
                }
            }
            if ev.key == Key::Enter && ev.mods.cmd && !ev.mods.shift && !ev.mods.alt {
                if !tx.key_repeat() {
                    s.submit_master_new_work_popup(true, tx);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && (ev.is_command('m') || ev.is_command('e')) {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_model_picker();
                    s.apply_pending_layout_effects(tx);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('a') {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_interaction_mode();
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('g') {
                if !tx.key_repeat() && s.master_new_work_uses_worktree() {
                    s.toggle_master_new_work_base_menu(tx);
                }
                return true;
            }
            if ev.mods.shift
                && !ev.mods.alt
                && ev.is_command('x')
                && !(cfg!(target_os = "macos") && ev.mods.ctrl)
                && s.master_feed.new_work.input.anchor == s.master_feed.new_work.input.focus
            {
                if !tx.key_repeat() {
                    s.toggle_master_new_work_worktree();
                    s.apply_pending_layout_effects(tx);
                }
                return true;
            }
            if ev.mods.shift && !ev.mods.alt && ev.is_command('d') {
                let env = s.master_new_work_env_id();
                if cfg!(target_os = "macos") && s.can_operate_in_env(&env) && !tx.key_repeat() {
                    s.toggle_master_new_work_speech_dictation();
                }
                return true;
            }
            false
        })
        .on_key(|s: &mut AppState, ev, tx| {
            if ev.is_command('x')
                && ev.mods.shift
                && !ev.mods.alt
                && !(cfg!(target_os = "macos") && ev.mods.ctrl)
                && s.master_feed.new_work.input.anchor == s.master_feed.new_work.input.focus
            {
                return false;
            }
            let before = s.master_feed.new_work.input.text.clone();
            let handled = crate::composer_md::handle_markdown_key(&mut s.master_feed.new_work.input, ev);
            if handled && s.master_feed.new_work.input.text != before {
                s.after_master_new_work_text_edit(tx);
            }
            handled
        })
        .on_submit(|s: &mut AppState, tx: &mut Tx| {
            if !s.is_master_new_work_model_picker_open()
                && !s.master_feed.new_work.has_open_submenu()
                && let Some((_, items)) = s.master_new_work_menu_items()
                && !items.is_empty()
            {
                let idx = s.master_feed.new_work.menu_index.min(items.len() - 1);
                s.master_new_work_menu_accept(idx, tx);
                return;
            }
            s.submit_master_new_work_popup(false, tx);
        })
        .build(&input_k);
    let input = crate::composer_md::apply_composer_textarea_decorations(input, input_strikes)
        .w_full()
        .key(MASTER_NEW_WORK_INPUT_KEY);

    let (send_label, send_shortcut) = if !can_operate {
        ("You need write access on this server", None)
    } else if has_uploading {
        ("Waiting for attachments to upload", None)
    } else if has_failed {
        ("Retry or remove failed attachments before sending", None)
    } else {
        ("Start thread in background", can_send.then_some("↩"))
    };
    let send_btn = round_action_icon_btn(
        "master-launch-send",
        RoundAction::of(can_send, false),
        &ICON_SEND,
        (send_label, send_shortcut),
        !can_send,
        |s: &mut AppState, tx: &mut Tx| {
            s.submit_master_new_work_popup(false, tx);
        },
        k,
    );

    let attach_btn = icon_tooltip(
        IconButton::new(&ICON_PAPERCLIP)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Large)
            .label("Attach files or images")
            .disabled(!can_operate)
            .on_press(|_: &mut AppState, tx: &mut Tx| {
                let options = FileDialogOptions {
                    title: "Attach images or files".into(),
                    ..Default::default()
                };
                tx.open_files(options, |s: &mut AppState, result, tx| match result {
                    Ok(Some(paths)) if !paths.is_empty() => {
                        s.attach_files_to_master_new_work(&paths);
                        s.master_feed.new_work.input.focused = true;
                        s.master_feed.bump();
                        tx.focus(MASTER_NEW_WORK_INPUT_KEY, false);
                    }
                    Ok(_) => {}
                    Err(err) => {
                        s.error_banner = Some(format!("Could not open file picker: {err}"));
                    }
                });
            })
            .build(k),
        "master-launch-attach",
        "Attach files or images",
        None,
        Placement::Top,
    );

    let mut tools = row()
        .key("master-launch-tools")
        .gap(4.0)
        .center_y()
        .child(attach_btn);

    if cfg!(target_os = "macos") && s.speech_listening && s.dictating_master_new_work() {
        tools = tools.child(voice_listening_pill(
            "master-launch-mic",
            s.speech_level,
            width >= 460.0,
            k,
        ));
    } else if cfg!(target_os = "macos") {
        tools = tools.child(icon_tooltip(
            IconButton::new(&ICON_MIC)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label("Dictate with macOS Speech")
                .disabled(!can_operate)
                .on_press(|s: &mut AppState| s.toggle_master_new_work_speech_dictation())
                .build(k),
            "master-launch-mic",
            "Voice dictation (macOS Speech)",
            Some("⇧⌘D"),
            Placement::Top,
        ));
    }
    tools = tools.child(plan_button(Some(MASTER_NEW_WORK_MODEL_TARGET), plan_mode, k));

    let split_tools = width < 440.0;
    let compact_model = !split_tools && width < 520.0;
    let model_trigger = model_button(s, Some(MASTER_NEW_WORK_MODEL_TARGET), compact_model, k);

    let actions = if split_tools {
        row()
            .key("master-launch-actions")
            .w_full()
            .gap(6.0)
            .center_y()
            .child(model_trigger)
            .child(el().grow(1.0))
            .child(send_btn)
    } else {
        row()
            .key("master-launch-actions")
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .gap(6.0)
            .center_y()
            .child(el().grow(1.0))
            .child(model_trigger)
            .child(send_btn)
    };

    let toolbar = if split_tools {
        col().w_full().gap(6.0).child(tools.w_full()).child(actions)
    } else {
        row()
            .w_full()
            .gap(6.0)
            .center_y()
            .child(tools)
            .child(actions)
    };

    let rim = Rim::of(s.master_feed.new_work.input.focused, false);
    let mut card = typing_card("master-launch-composer-card", rim, k)
        .on_drop_hover(|s: &mut AppState, hovered, _| {
            s.master_feed.new_work.drop_hover = hovered;
        })
        .on_drop_files(|s: &mut AppState, paths, tx| {
            let env = s.master_new_work_env_id();
            if s.can_operate_in_env(&env) {
                s.attach_files_to_master_new_work(paths);
                s.master_feed.new_work.input.focused = true;
                s.master_feed.bump();
                tx.focus(MASTER_NEW_WORK_INPUT_KEY, false);
            } else {
                s.master_feed.new_work.drop_hover = false;
            }
        });

    if s.master_feed.new_work.drop_hover {
        card = card
            .fill(c.layer_02)
            .border(1.5, c.bg_accent)
            .child(
                row()
                    .key("master-launch-drop-hint")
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

    if !s.master_feed.new_work.attachments.is_empty() {
        let mut strip = row()
            .key("master-launch-attachments")
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .center_y();
        for att in &s.master_feed.new_work.attachments {
            strip = strip.child(render_attachment_chip(
                att,
                can_operate,
                Some(MASTER_NEW_WORK_ATTACHMENT_TARGET),
                k,
            ));
        }
        card = card.child(strip);
    }

    card.child(input).child(toolbar)
}

/// Centered Draft-Hero-style popup overlay mounted over the main window (any tab) when
/// `+ New work` / `⌘N` is active.
pub fn mount_master_new_work_popup(
    s: &AppState,
    win_size: (f32, f32),
    toolbar_h: f32,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_master_new_work_popup_visible() {
        return;
    }
    let c = &k.c;
    let (win_w, _win_h) = win_size;
    let card_w = popup_card_width(win_w);
    let pad_x = popup_pad_x(card_w);
    let inner_w = (card_w - 2.0 * pad_x).max(260.0);

    let hero_top = col()
        .key("master-launch-top")
        .w_full()
        .pt(6.0)
        .gap(12.0)
        .items_center()
        .child(
            text("What should we work on?")
                .key("master-launch-heading")
                .font(rune::TextStyle::new(if inner_w < 500.0 { 21.0 } else { 25.0 }, 600.0).lh(32.0))
                .color(c.text_strong),
        )
        .child(project_choice(s, inner_w, k));

    let shortcut_hint = row()
        .key("master-launch-hint")
        .w_full()
        .pt(2.0)
        .justify_center()
        .child(
            text("↩ Start in background  ·  ⌘↩ Start & open  ·  Esc Cancel")
                .font(meta_font(k))
                .color(c.text_faint)
                .truncate(),
        );

    let card_body = col()
        .w_full()
        .px(pad_x)
        .pt(20.0)
        .pb(16.0)
        .gap(14.0)
        .items_center()
        .child(hero_top)
        .child(composer_card(s, inner_w, k))
        .child(workspace_controls(s, inner_w, k))
        .child(shortcut_hint);

    let close_btn = close_icon_btn(24.0, "Close new thread popup", k)
        .key("master-launch-cancel")
        .pin(None, Some(10.0), Some(10.0), None)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.reset_master_composer_mode();
            s.restore_focus_after_master_new_work(tx);
        });

    let card = col()
        .key("master-launch-popup")
        .role("dialog")
        .label("New thread")
        .w(card_w)
        .radius(k.radius.lg)
        .fill(c.surface_float)
        .border(1.0, c.border_weak)
        .on_press(|s: &mut AppState| {
            s.close_master_new_work_submenus();
            s.master_feed.bump();
        })
        .child(card_body)
        .child(close_btn);

    let scrim = el()
        .key("master-launch-scrim")
        .role("button")
        .label("Close new thread popup")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(c.scrim)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            s.reset_master_composer_mode();
            s.restore_focus_after_master_new_work(tx);
        });

    let positioned = col()
        .key("master-launch-overlay")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .px(16.0)
        .pt(toolbar_h + 16.0)
        .pb(20.0)
        .center()
        .child(elevate_overlay(card, k));

    layer.push(scrim);
    layer.push(positioned);
}

/// Floating autocomplete menu anchored to the New Work popup's composer card
/// (`@` workspace files, `#` pull requests, `$`/`:` skills, `/` commands).
pub fn mount_master_new_work_command_popover(
    s: &AppState,
    win_size: (f32, f32),
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_master_new_work_popup_visible()
        || s.is_master_new_work_model_picker_open()
        || s.master_feed.new_work.has_open_submenu()
        || s.active_modal != crate::app::ActiveModal::None
    {
        return;
    }
    let Some((trigger, items)) = s.master_new_work_menu_items() else {
        return;
    };
    let c = &k.c;
    let card_w = popup_card_width(win_size.0);
    let inner_w = (card_w - 2.0 * popup_pad_x(card_w)).max(260.0);
    let (heading, trigger_icon) = match trigger.kind {
        ComposerTriggerKind::SlashCommand => ("Commands", &ICON_SLASH),
        ComposerTriggerKind::Skill => ("Skills", &ICON_SPARK),
        ComposerTriggerKind::PullRequest => ("Pull requests", &ICON_PR),
        ComposerTriggerKind::Path => ("Workspace files", &ICON_FILE),
    };
    let active_idx = if items.is_empty() {
        0
    } else {
        s.master_feed.new_work.menu_index.min(items.len() - 1)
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
        .key(MASTER_NEW_WORK_COMMAND_LIST_KEY)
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
        let empty_text = if trigger.kind == ComposerTriggerKind::Path
            && s.is_master_new_work_file_index_loading()
        {
            "Loading files…".to_owned()
        } else if matches!(
            trigger.kind,
            ComposerTriggerKind::Skill | ComposerTriggerKind::SlashCommand
        ) && s.is_master_new_work_skills_scanning()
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
            let show_leading_icon = trigger.kind != ComposerTriggerKind::SlashCommand;
            let mut row_el = row()
                .key(format!("master-launch-cmd/{}", item.id))
                .role("button")
                .label(format!("{} — {}", item.label, item.description))
                .w_full()
                .min_h(29.0)
                .px(8.0)
                .gap(8.0)
                .radius(7.0)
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
                    s.master_new_work_menu_accept(idx, tx);
                });

            if show_leading_icon {
                row_el = row_el.child(icon(trigger_icon, 12.5).color(if is_active {
                    c.text_base
                } else {
                    c.text_faint
                }));
            }

            if trigger.kind == ComposerTriggerKind::Path {
                row_el = row_el
                    .child(
                        text(item.label.clone())
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .font(k.ty.small_medium)
                            .color(if is_active {
                                c.text_strong
                            } else {
                                c.text_base
                            })
                            .truncate(),
                    )
                    .child(
                        text(item.description.clone())
                            .shrink_by(0.0)
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .nowrap(),
                    );
            } else {
                row_el = row_el
                    .child(
                        text(item.label.clone())
                            .shrink_by(0.0)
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
            }

            if let Some(badge) = item.badge.as_deref() {
                row_el = row_el.child(
                    row()
                        .px(6.0)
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
        .key("master-launch-command-menu")
        .w_full()
        .radius(12.0)
        .fill(c.surface_float)
        .border(1.0, c.border_base)
        .clip_rounded(12.0)
        .on_press(|_: &mut AppState| {})
        .child(header)
        .child(h_rule(k))
        .child(list);

    let popover = elevate_floating(menu, k).on_any_press(
        |s: &mut AppState, _btn: PointerButton, p: PointerEvent, tx: &mut Tx| {
            if (p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h)
                && !tx.is_hovered(MASTER_NEW_WORK_INPUT_KEY)
            {
                s.dismiss_master_new_work_menu();
            }
        },
    );

    layer.push(
        col()
            .key("master-launch-command-popover")
            .w(inner_w)
            .min_h(0.0)
            .child(popover.shrink().min_h(0.0))
            .anchored_fit(
                "master-launch-composer-card",
                rune::Side::Top,
                rune::Align::Start,
                6.0,
            )
            .anchored_round(),
    );
}

/// 3-pane Model + Reasoning Effort + Speed + Permissions popover anchored to the New Work popup's
/// composer card.
pub fn mount_master_new_work_model_popover(
    s: &AppState,
    win_size: (f32, f32),
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_master_new_work_popup_visible()
        || !s.is_master_new_work_model_picker_open()
        || s.active_modal != crate::app::ActiveModal::None
    {
        return;
    }
    let card_w = popup_card_width(win_size.0);
    let inner_w = (card_w - 2.0 * popup_pad_x(card_w)).max(260.0);
    let picker = master_new_work_model_picker_popover(s, inner_w < 580.0, k);
    layer.push(
        col()
            .key("master-launch-model-popover")
            .w(inner_w.min(640.0))
            .min_h(0.0)
            .items_end()
            .child(picker.shrink().min_h(0.0))
            .anchored_fit(
                "master-launch-composer-card",
                rune::Side::Top,
                rune::Align::End,
                6.0,
            )
            .anchored_round(),
    );
}

/// Searchable base-branch & `#PR` picker anchored above `master-launch-base-branch-btn`
/// (matching `mount_draft_hero_base_popover` in `src/ui/timeline/draft_hero.rs`).
pub fn mount_master_new_work_base_popover(
    s: &AppState,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_master_new_work_popup_visible()
        || !s.master_feed.new_work.base_menu_open
        || !s.master_new_work_uses_worktree()
        || s.active_modal != crate::app::ActiveModal::None
    {
        return;
    }
    let c = &k.c;
    let current_base = s.master_new_work_resolved_base_ref();
    let (prs, branches) = new_work_base_picker_items(s);
    let query_text = s.master_feed.new_work.base_search.text.trim();
    let query_is_pr_num = {
        let stripped = query_text
            .to_ascii_lowercase()
            .strip_prefix("pr")
            .map(str::trim)
            .map(str::to_owned)
            .unwrap_or_else(|| query_text.to_owned());
        let digits = stripped.trim_start_matches('#').trim();
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
    };
    let prs_first = query_is_pr_num && !prs.is_empty();

    let mut pick_refs: Vec<String> = Vec::with_capacity(prs.len() + branches.len());
    if prs_first {
        for (_, _, _, base_ref, _, _) in &prs {
            pick_refs.push(base_ref.clone());
        }
        for b in &branches {
            pick_refs.push(b.clone());
        }
    } else {
        for b in &branches {
            pick_refs.push(b.clone());
        }
        for (_, _, _, base_ref, _, _) in &prs {
            pick_refs.push(base_ref.clone());
        }
    }

    let total_rows = pick_refs.len();
    let cursor = if total_rows == 0 {
        0
    } else {
        s.master_feed.new_work.base_cursor.min(total_rows - 1)
    };
    let pick_refs_key = pick_refs.clone();

    let mut search_bar = row()
        .w_full()
        .h(28.0)
        .px(7.0)
        .gap(5.0)
        .radius(6.5)
        .center_y()
        .fill(c.bg_base)
        .border(
            1.0,
            if s.master_feed.new_work.base_search.focused {
                c.border_focus
            } else {
                c.border_weak
            },
        )
        .child(icon(&ICON_SEARCH, 12.0).color(c.text_faint))
        .child(
            TextInput::new(&s.master_feed.new_work.base_search)
                .plain()
                .width(None)
                .label("Search base branch or pull request number")
                .placeholder("Search branch or #PR…")
                .on_edit(|s: &mut AppState| &mut s.master_feed.new_work.base_search)
                .on_change(|s: &mut AppState, _| {
                    s.master_feed.new_work.base_cursor = 0;
                })
                .on_key_preview(move |s: &mut AppState, ev, tx| match ev.key {
                    Key::Down if !pick_refs_key.is_empty() => {
                        s.master_feed.new_work.base_cursor =
                            (s.master_feed.new_work.base_cursor + 1) % pick_refs_key.len();
                        true
                    }
                    Key::Up if !pick_refs_key.is_empty() => {
                        s.master_feed.new_work.base_cursor =
                            if s.master_feed.new_work.base_cursor == 0 {
                                pick_refs_key.len() - 1
                            } else {
                                s.master_feed.new_work.base_cursor - 1
                            };
                        true
                    }
                    Key::Enter => {
                        if let Some(chosen) = pick_refs_key
                            .get(s.master_feed.new_work.base_cursor)
                            .or_else(|| pick_refs_key.first())
                            .cloned()
                        {
                            s.set_master_new_work_base_ref(chosen);
                            s.apply_pending_layout_effects(tx);
                            true
                        } else {
                            false
                        }
                    }
                    Key::Escape => {
                        s.master_feed.new_work.base_menu_open = false;
                        s.master_feed.new_work.base_search = TextEdit::new("");
                        s.master_feed.new_work.base_cursor = 0;
                        s.request_focus_master_new_work_input();
                        s.apply_pending_layout_effects(tx);
                        s.master_feed.bump();
                        true
                    }
                    _ => false,
                })
                .build(k)
                .key("master-launch-base-search")
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    if !s.master_feed.new_work.base_search.text.is_empty() {
        search_bar = search_bar.child(
            close_icon_btn(18.0, "Clear branch search", k).on_press(|s: &mut AppState| {
                s.master_feed.new_work.base_search = TextEdit::new("");
                s.master_feed.new_work.base_cursor = 0;
            }),
        );
    }

    let section_hdr = |label: &'static str| {
        text(label)
            .px(7.0)
            .pt(4.0)
            .pb(2.0)
            .font(k.ty.small_medium)
            .color(c.text_faint)
    };

    let mut list = col().w_full().gap(1.5);
    let mut row_idx = 0usize;

    let append_prs = |mut list: El, row_idx: &mut usize| -> El {
        if prs.is_empty() {
            return list;
        }
        list = list.child(section_hdr("Pull requests"));
        for (num, title, head, base_ref, state, is_draft) in &prs {
            let active = *base_ref == current_base;
            let highlighted = *row_idx == cursor;
            *row_idx += 1;
            let look = pr_look(Some(state.as_str()), *is_draft, k);
            let pick = base_ref.clone();
            let title_text = if title.is_empty() {
                head.clone()
            } else {
                title.clone()
            };
            let item = row()
                .key(format!("master-launch-base-pr/{num}"))
                .role("button")
                .label(format!("PR #{num} {title_text} ({head})"))
                .w_full()
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .radius(6.5)
                .center_y()
                .cursor(Cursor::Pointer)
                .fill(if active {
                    selection_fill(k)
                } else if highlighted {
                    c.layer_02
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(c.layer_02)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    s.set_master_new_work_base_ref(pick.clone());
                    s.apply_pending_layout_effects(tx);
                })
                .child(icon(look.icon, 13.0).color(look.color).shrink_by(0.0))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            row()
                                .w_full()
                                .gap(5.0)
                                .center_y()
                                .child(
                                    text(format!("#{num}"))
                                        .font(k.ty.small_medium.mono())
                                        .color(c.text_strong)
                                        .shrink_by(0.0),
                                )
                                .child(
                                    text(title_text)
                                        .grow(1.0)
                                        .shrink()
                                        .min_w(0.0)
                                        .font(k.ty.small)
                                        .color(c.text_base)
                                        .truncate(),
                                ),
                        )
                        .child(
                            text(head.clone())
                                .font(k.ty.small.mono())
                                .color(c.text_faint)
                                .truncate(),
                        ),
                )
                .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)));
            list = list.child(item);
        }
        list
    };

    let append_branches = |mut list: El, row_idx: &mut usize| -> El {
        if branches.is_empty() {
            return list;
        }
        if !prs.is_empty() {
            list = list.child(section_hdr("Branches"));
        }
        for cand in &branches {
            let active = *cand == current_base;
            let highlighted = *row_idx == cursor;
            *row_idx += 1;
            let cand_pick = cand.clone();
            let item = menu_option_row(
                format!("master-launch-base-opt/{cand}"),
                format!("Base branch {cand}"),
                active,
                28.0,
                k,
            )
            .gap(8.0)
            .radius(6.5)
            .fill(if active {
                selection_fill(k)
            } else if highlighted {
                c.layer_02
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(c.layer_02)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.set_master_new_work_base_ref(cand_pick.clone());
                s.apply_pending_layout_effects(tx);
            })
            .child(icon(&ICON_BRANCH, 12.5).color(c.text_muted))
            .child(
                text(cand.clone())
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active {
                        k.ty.small_medium.mono()
                    } else {
                        k.ty.small.mono()
                    })
                    .color(c.text_base)
                    .truncate(),
            )
            .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent)));
            list = list.child(item);
        }
        list
    };

    if prs_first {
        list = append_prs(list, &mut row_idx);
        if !prs.is_empty() && !branches.is_empty() {
            list = list.child(h_rule(k).my(3.0));
        }
        list = append_branches(list, &mut row_idx);
    } else {
        list = append_branches(list, &mut row_idx);
        if !prs.is_empty() && !branches.is_empty() {
            list = list.child(h_rule(k).my(3.0));
        }
        list = append_prs(list, &mut row_idx);
    }

    if total_rows == 0 {
        list = list.child(
            row().w_full().px(8.0).py(10.0).child(
                text("No matching branches or pull requests")
                    .font(k.ty.small)
                    .color(c.text_faint),
            ),
        );
    }

    let est_h = (prs.len() as f32 * 44.0)
        + (branches.len() as f32 * 30.0)
        + if !prs.is_empty() && !branches.is_empty() {
            52.0
        } else if !prs.is_empty() {
            24.0
        } else {
            0.0
        };
    let mut scroll_list = col()
        .w_full()
        .max_h(260.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(SCROLL_FADE)
        .child(list);
    if est_h > 260.0 {
        scroll_list = scroll_list.h(260.0);
    }

    let body = col().w_full().gap(5.0).child(search_bar).child(scroll_list);

    Popover::new("master-launch-base-popover")
        .anchor_key("master-launch-base-branch-btn")
        .placement(Placement::TopStart)
        .gutter(6.0)
        .padding(6.0)
        .width(320.0)
        .label("Base branch or pull request")
        .open(true)
        .on_close(|s: &mut AppState| {
            s.master_feed.new_work.base_menu_open = false;
            s.master_feed.new_work.base_search = TextEdit::new("");
            s.master_feed.new_work.base_cursor = 0;
        })
        .child(body)
        .build_overlay(k, layer);
}

/// Environment selector popover anchored above `master-launch-env` (matching
/// `mount_draft_hero_env_popover` in `src/ui/timeline/draft_hero.rs`).
pub fn mount_master_new_work_env_popover(
    s: &AppState,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    if !s.is_master_new_work_popup_visible()
        || !s.master_feed.new_work.env_menu_open
        || s.active_modal != crate::app::ActiveModal::None
    {
        return;
    }
    let live_envs: Vec<_> = s
        .connected_environment_summaries()
        .into_iter()
        .filter(|e| e.reach == Reach::Live)
        .collect();
    if live_envs.len() <= 1 {
        return;
    }
    let c = &k.c;
    let current_env = s.master_new_work_env_id();
    let mut list = col().w_full().gap(2.0).child(
        text("Run new thread on")
            .px(8.0)
            .pt(4.0)
            .pb(2.0)
            .font(k.ty.small_medium)
            .color(c.text_faint),
    );
    for env in live_envs {
        let eid = env.environment_id.clone();
        let norm_eid = if eid.trim().is_empty() {
            "local"
        } else {
            eid.trim()
        };
        let active = norm_eid == current_env;
        list = list.child(
            menu_option_row(
                format!("master-launch-env-opt/{norm_eid}"),
                env.label.clone(),
                active,
                28.0,
                k,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.set_master_new_work_env(&eid);
                s.apply_pending_layout_effects(tx);
            })
            .child(status_dot(c.success.fg))
            .child(
                text(env.label)
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .font(if active {
                        k.ty.small_medium
                    } else {
                        k.ty.small
                    })
                    .color(if active { c.text_strong } else { c.text_base })
                    .truncate(),
            )
            .children(active.then(|| icon(&ICON_CHECK, 12.0).color(c.bg_accent))),
        );
    }
    Popover::new("master-launch-env-popover")
        .anchor_key("master-launch-env")
        .placement(Placement::TopEnd)
        .gutter(6.0)
        .padding(4.0)
        .width(240.0)
        .label("Switch environment")
        .open(true)
        .child(list)
        .on_close(|s: &mut AppState| s.master_feed.new_work.env_menu_open = false)
        .build_overlay(k, layer);
}

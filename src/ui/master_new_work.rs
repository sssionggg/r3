#![forbid(unsafe_code)]

//! Centered New Thread popup over any tab (`+ New work` / `⌘N`), mirroring the full-page
//! Draft Hero canvas (`src/ui/timeline/draft_hero.rs`) with native project menu, Local/Worktree
//! toggle, searchable Base Branch & `#PR` picker, multi-environment selector, 3-pane Model +
//! Reasoning Effort picker, Plan/Build toggle, attachments, and permissions — launching
//! deterministically at 0 Hub tokens (`↩` background, `⌘↩` open).

use rune::{
    El, FileDialogOptions, Key, KeyEvent, PointerButton, PointerEvent, Tx, col, el, row, text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, Placement, TextArea};

use crate::app::{
    AppState, MASTER_NEW_WORK_ATTACHMENT_TARGET, MASTER_NEW_WORK_COMMAND_LIST_KEY,
    MASTER_NEW_WORK_INPUT_KEY, MASTER_NEW_WORK_MODEL_TARGET, master_new_work_shortcut,
    step_out_of_master_new_work,
};
use crate::protocol::single_line_title;
use crate::ui::composer::{
    CommandMenu, Rim, RoundAction, drop_hint, flush_textarea_kit,
    master_new_work_model_picker_popover, model_button, plan_button, render_attachment_chip,
    round_action_icon_btn, typing_card,
};
use crate::ui::theme::{
    ICON_MIC, ICON_PAPERCLIP, ICON_SEND, close_icon_btn, elevate_floating, elevate_overlay,
    icon_tooltip, meta_font, voice_listening_pill,
};
use crate::ui::thread_setup::{self, COMPACT_W, ProjectChoice, ThreadSetup};

/// Whether `⇧⌘X` is for the message, where it strikes the selected text through. With nothing
/// selected it is the shortcut for a worktree.
fn strikes_text(s: &AppState, ev: &KeyEvent) -> bool {
    let input = &s.master_feed.new_work.input;
    ev.is_command('x')
        && (input.anchor != input.focus || (cfg!(target_os = "macos") && ev.mods.ctrl))
}

static SETUP: ThreadSetup = ThreadSetup {
    project_choice_key: "master-launch-project-choice",
    no_project_key: "master-launch-no-project",
    mode_key: "master-launch-workspace-mode",
    local_key: "master-launch-local-btn",
    worktree_key: "master-launch-worktree",
    env_key: "master-launch-env",
    env_menu: "master-launch-env",
    runtime_key: "master-launch-perm",
    base: "master-launch-base",
    open_project_menu: crate::ui::native_menus::open_master_new_work_project_menu,
    start_without_project: |s| s.set_master_new_work_project(None),
    set_worktree: AppState::set_master_new_work_worktree,
    toggle_base_menu: AppState::toggle_master_new_work_base_menu,
    base_picker: |s| &mut s.master_feed.new_work.base,
    set_base_ref: AppState::set_master_new_work_base_ref,
    focus_prompt: |s| {
        s.request_focus_master_new_work_input();
        s.master_feed.bump();
    },
    toggle_env_menu: AppState::toggle_master_new_work_env_menu,
    close_env_menu: |s| s.master_feed.new_work.env_menu_open = false,
    set_env: AppState::set_master_new_work_env,
    toggle_runtime_mode: AppState::toggle_master_new_work_runtime_mode,
};

fn popup_card_width(win_w: f32) -> f32 {
    (crate::ui::custom::chat_column_w() + 52.0).min((win_w - 32.0).max(300.0))
}

fn popup_pad_x(card_w: f32) -> f32 {
    if card_w < 540.0 { 16.0 } else { 26.0 }
}

fn project_choice(s: &AppState, width: f32, k: &Kit) -> El {
    let scratch = s.master_new_work_is_no_project();
    let project = s.master_new_work_project().filter(|_| !scratch);
    let label = project
        .as_ref()
        .map(|p| single_line_title(&p.title))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Choose a project".to_owned());
    let choice = ProjectChoice {
        key: "master-launch-project",
        label: &label,
        chosen: project.is_some(),
        menu_open: s.master_feed.new_work.project_menu_open,
        scratch,
        scratch_root: s.scratch_workspace_root_in_env(&s.master_new_work_env_id()),
        label_max_w: (width - 240.0).clamp(96.0, 320.0),
        width,
    };
    thread_setup::project_choice(&SETUP, &choice, k)
}

fn workspace_controls(s: &AppState, width: f32, k: &Kit) -> El {
    let scratch = s.master_new_work_is_no_project();
    let worktree = s.master_new_work_uses_worktree();
    let compact = width < COMPACT_W;
    let base = worktree.then(|| {
        let base = s.master_new_work_resolved_base_ref();
        let max_w =
            if compact { (width - 230.0).max(60.0) } else { (width - 405.0).clamp(72.0, 180.0) };
        let open = s.master_feed.new_work.base.open;
        thread_setup::base_branch_button(&SETUP, &base, open, compact, max_w, k)
    });
    let left_controls = row()
        .gap(8.0)
        .center_y()
        .shrink()
        .min_w(0.0)
        .children((!scratch).then(|| thread_setup::workspace_mode(&SETUP, worktree, k)))
        .children(base);

    let host = s.env_label_for(&s.master_new_work_env_id());
    let several = s.live_environment_count() > 1;
    let host_label = thread_setup::environment_label(&host, several, k)
        .max_w(if compact { 140.0 } else { 180.0 });
    let menu_open = s.master_feed.new_work.env_menu_open;
    let env_el =
        thread_setup::environment_button(&SETUP, host, Some(host_label), several, menu_open, k);
    let perm_el = thread_setup::runtime_mode_button(&SETUP, s.master_new_work_runtime_mode(), k);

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
                step_out_of_master_new_work(s, tx);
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
            !strikes_text(s, ev) && master_new_work_shortcut(s, ev, tx)
        })
        .on_key(|s: &mut AppState, ev, tx| {
            if ev.is_command('x') && ev.mods.shift && !ev.mods.alt && !strikes_text(s, ev) {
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
            .child(drop_hint("master-launch-drop-hint", k));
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
    let card_w = popup_card_width(win_size.0);
    let inner_w = (card_w - 2.0 * popup_pad_x(card_w)).max(260.0);
    let menu = CommandMenu {
        key: "master-launch-command-menu",
        list_key: MASTER_NEW_WORK_COMMAND_LIST_KEY,
        row_key: "master-launch-cmd",
        trigger: &trigger,
        items: &items,
        active: s.master_feed.new_work.menu_index,
        is_loading_files: s.is_master_new_work_file_index_loading(),
        is_scanning_skills: s.is_master_new_work_skills_scanning(),
        favors_file_names: true,
        is_small: false,
        accept: |s, idx, tx| {
            s.master_new_work_menu_accept(idx, tx);
        },
    }
    .view(k)
    .fill(k.c.surface_float)
    .on_press(|_: &mut AppState| {});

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

/// Base branch & `#PR` picker anchored above `master-launch-base-branch-btn`.
pub fn mount_master_new_work_base_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let picker = &s.master_feed.new_work.base;
    if !s.is_master_new_work_popup_visible()
        || !picker.open
        || !s.master_new_work_uses_worktree()
        || s.active_modal != crate::app::ActiveModal::None
    {
        return;
    }
    thread_setup::base_branch_menu(
        &SETUP,
        picker,
        &s.master_new_work_resolved_base_ref(),
        &s.master_new_work_base_pr_matches(&picker.search.text),
        &picker.matching_branches(s.master_new_work_base_ref_candidates()),
        k,
        layer,
    );
}

/// Environment selector anchored above `master-launch-env`.
pub fn mount_master_new_work_env_popover(s: &AppState, k: &Kit, layer: &mut Vec<El>) {
    if s.is_master_new_work_popup_visible()
        && s.master_feed.new_work.env_menu_open
        && s.active_modal == crate::app::ActiveModal::None
    {
        thread_setup::environment_menu(&SETUP, s, &s.master_new_work_env_id(), k, layer);
    }
}

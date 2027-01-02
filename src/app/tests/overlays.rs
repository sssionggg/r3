#![forbid(unsafe_code)]

//! Modal focus, keyboard routing and floating overlays.

use super::guards::{
    click, command, connecting, live, press, runtime, sent_to_server, settle, sized, type_text,
};
use super::harness::{pick_popup, popup_has_item, right_click, says, shows};
use super::*;
use crate::client::ClientCommand;

#[test]
fn persistent_errors_can_be_copied_and_dismissed_over_a_dialog() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    let message = "Unit test failure with a detailed explanation. ".repeat(50);
    rt.update(|s, _| {
        s.open_modal(ActiveModal::Settings);
        s.set_error_banner(message.clone());
        s.set_notice_banner("Temporary notice");
        s.notice_banner_expires_at = Some(Instant::now());
        assert!(s.poll_banners());
        assert!(s.notice_banner.is_none());
        assert!(s.error_banner.is_some());
    });
    settle(&mut rt);
    let (_, y, _, h) = rect_of(&rt, "floating-toast-stack").unwrap();
    let close = rect_of(&rt, "settings-close-btn").unwrap();
    assert!(y > close.1 + close.3, "toast at {y}..{} must not cover Settings close button", y + h);
    click(&mut rt, "banner-error-copy");
    assert_eq!(clipboard.content().unwrap().text(), message.trim());
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    click(&mut rt, "banner-error-dismiss");
    assert!(rt.state.error_banner.is_none());
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
}

#[test]
fn dialogs_hand_keyboard_focus_back_to_the_sidebar_search() {
    let mut state = AppState::new_with_fixtures();
    state.suppress_auto_connect = true;
    let mut rt = runtime(state);
    for modal in [
        ActiveModal::Settings,
        ActiveModal::Connect,
        ActiveModal::CommandPalette,
        ActiveModal::NewThread,
        ActiveModal::AddProject,
        ActiveModal::ReviewApproval,
    ] {
        command(&mut rt, 'f', true);
        assert!(rt.state.search.focused);
        rt.update(|s, _| s.open_modal(modal));
        settle(&mut rt);
        assert_eq!(rt.state.active_modal, modal);
        press(&mut rt, Key::Escape);
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        assert!(rt.state.search.focused, "after {modal:?}");
        assert!(!rt.state.composer.focused);
    }
}

#[test]
fn settings_shortcuts_search_individual_controls_and_clear_before_closing() {
    let mut state = AppState::new_with_fixtures();
    state.suppress_auto_connect = true;
    let mut rt = runtime(state);
    command(&mut rt, ',', false);
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    type_text(&mut rt, "Chat text");
    assert_eq!(rt.state.settings_tab, SettingsTab::Customize);
    assert!(rt.find("settings-chat-text").is_some());
    click(&mut rt, "settings-search-clear");
    type_text(&mut rt, "after waking");
    assert_eq!(rt.state.settings_tab, SettingsTab::General);
    rt.update(|s, _| s.settings_tab = SettingsTab::Projects);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.settings_tab, SettingsTab::General);
    rt.update(|_, tx| tx.focus("settings-close-btn", true));
    settle(&mut rt);
    command(&mut rt, 'f', false);
    assert!(rt.state.settings_search.focused);
    press(&mut rt, Key::Escape);
    assert!(rt.state.settings_search.text.is_empty());
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    command(&mut rt, ',', true);
    assert_eq!(rt.state.active_modal, ActiveModal::Connect);
    command(&mut rt, ',', true);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    command(&mut rt, ',', true);
    assert_eq!(rt.state.active_modal, ActiveModal::Connect);
    command(&mut rt, ',', false);
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
}

#[test]
fn find_routes_to_the_active_search_surface() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, '2', false);
    for tab in [0, 1] {
        rt.update(|s, _| s.set_pr_issues_subtab(tab));
        command(&mut rt, 'f', false);
        assert!(rt.state.pr_search_query.focused);
    }
    command(&mut rt, '1', false);
    command(&mut rt, '6', false);
    let target = if rt.state.files_tree_shown() {
        "files-search-input"
    } else {
        "files-tree-toggle"
    };
    assert!(rt.find(target).is_some());
    rt.update(|_, tx| tx.focus(target, false));
    settle(&mut rt);
    command(&mut rt, 'f', false);
    assert!(rt.state.file_search_query.focused && !rt.state.thread_find_open);
    rt.update(|_, tx| tx.focus("composer-input", false));
    settle(&mut rt);
    command(&mut rt, 'f', false);
    assert!(rt.state.thread_find_open);
    press(&mut rt, Key::Escape);
    rt.update(|s, _| s.toggle_right_panel_maximized());
    settle(&mut rt);
    command(&mut rt, 'f', false);
    assert!(rt.state.files_find.open && rt.state.files_find.query.focused && !rt.state.thread_find_open);
}

#[test]
fn direct_connect_can_scan_without_a_previous_result() {
    let (mut state, _sent) = connecting();
    state.connect_tab = ConnectModalTab::Direct;
    state.discovered_local_servers.clear();
    let rt = runtime(state);
    assert!(rt.find("scan-local-servers").is_some());
}

#[test]
fn revoking_other_sessions_needs_a_second_click() {
    let (mut state, sent) = live();
    state.open_modal(ActiveModal::Settings);
    state.settings_tab = SettingsTab::Access;
    let mut rt = runtime(state);
    let revocations = || {
        sent_to_server(&sent)
            .into_iter()
            .filter(|c| matches!(c, ClientCommand::RevokeOtherClients))
            .count()
    };
    rt.update(|_, tx| tx.scroll_into_view("revoke-other-sessions"));
    settle(&mut rt);
    click(&mut rt, "revoke-other-sessions");
    assert_eq!(revocations(), 0);
    click(&mut rt, "settings-cancel-revoke");
    assert_eq!(revocations(), 0);
    click(&mut rt, "revoke-other-sessions");
    click(&mut rt, "settings-confirm-revoke");
    assert_eq!(revocations(), 1);
    assert!(!rt.state.confirming_revoke_others);
}

fn image_in_composer() -> AppState {
    let mut state = AppState::new_with_fixtures();
    let png = rune_codecs::png::encode_rgba8(400, 300, &vec![255; 400 * 300 * 4]).unwrap();
    state.attach_pasted_png(&png);
    state.composer_attachments[0].local_id = "picture".to_owned();
    state
}

#[test]
fn lightbox_centers_smaller_images_and_resets_drag_pan() {
    let mut rt = runtime(image_in_composer());
    command(&mut rt, 'f', true);
    rt.update(|s, _| assert!(s.open_image_lightbox("picture", "Photo")));
    settle(&mut rt);
    click(&mut rt, "image-lightbox-zoom-out");
    let (x, y, w, h) = rect_of(&rt, "image-lightbox-frame").unwrap();
    let (sx, sy, sw, sh) = rect_of(&rt, "image-lightbox-stage").unwrap();
    assert!((x + w / 2.0 - sx - sw / 2.0).abs() < 1.0);
    assert!((y + h / 2.0 - sy - sh / 2.0).abs() < 1.0);
    rt.update(|s, _| s.adjust_image_lightbox_zoom(1.0));
    settle(&mut rt);
    let (cx, cy) = rt.find("image-lightbox-frame").unwrap();
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 12.0);
    rt.pointer_up(cx + 30.0, cy + 12.0);
    settle(&mut rt);
    assert_eq!(rt.state.image_lightbox.as_ref().unwrap().pan, [30.0, 12.0]);
    click(&mut rt, "image-lightbox-zoom-reset");
    assert_eq!(rt.state.image_lightbox.as_ref().unwrap().pan, [0.0; 2]);
    press(&mut rt, Key::Escape);
    assert!(rt.state.search.focused);
}

#[test]
fn right_clicking_images_and_lightbox_copies_png_to_clipboard() {
    let mut rt = runtime(image_in_composer());
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    settle(&mut rt);

    // 1. Right-click composer thumbnail -> "Copy image" puts full-res PNG on the clipboard.
    right_click(&mut rt, "att-thumb/picture");
    assert!(popup_has_item(rt.popup_menu().expect("thumb menu"), "copy-image"));
    assert!(popup_has_item(rt.popup_menu().expect("thumb menu"), "open-lightbox"));
    pick_popup(&mut rt, "copy-image");
    let copied = clipboard
        .content()
        .and_then(|c| c.image().cloned())
        .expect("PNG copied from thumbnail context menu");
    assert_eq!(copied.size(), (400, 300));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Copied image"));

    // 2. Open full size via right-click menu, then right-click inside lightbox to copy again.
    clipboard.set_text("cleared");
    right_click(&mut rt, "att-thumb/picture");
    pick_popup(&mut rt, "open-lightbox");
    assert!(rt.state.image_lightbox.is_some());

    right_click(&mut rt, "image-lightbox-frame");
    assert!(popup_has_item(rt.popup_menu().expect("lightbox menu"), "copy-image"));
    pick_popup(&mut rt, "copy-image");
    assert_eq!(
        clipboard.content().and_then(|c| c.image().map(|i| i.size())),
        Some((400, 300))
    );

    // 3. Cmd+C inside the lightbox also copies the image.
    clipboard.set_text("cleared-again");
    command(&mut rt, 'c', false);
    assert_eq!(
        clipboard.content().and_then(|c| c.image().map(|i| i.size())),
        Some((400, 300))
    );
}

#[test]
fn right_panel_drags_wider_than_1080_on_wide_displays() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Files);
    let mut rt = sized(state, 2200.0, 900.0);
    let before = rect_of(&rt, "right-panel-card").expect("panel").2;
    let (gx, gy) = rt.find("inspector-grip").expect("inspector resize grip");
    rt.pointer_down(gx, gy);
    rt.pointer_move(gx - 800.0, gy);
    rt.pointer_up(gx - 800.0, gy);
    settle(&mut rt);
    let after = rect_of(&rt, "right-panel-card").expect("panel").2;
    assert!(
        after > 1100.0 && after > before + 400.0,
        "right panel should widen beyond the old 1080pt cap on wide displays: before={before}, after={after}"
    );
}

#[test]
fn files_viewer_wraps_long_lines_by_default_and_toggles_wrap() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Files);
    let long_line = "word ".repeat(120);
    state.selected_file = Some("notes.md".to_owned());
    state.selected_file_contents = std::rc::Rc::from(long_line);
    state.selected_file_loading = false;
    state.selected_file_error = None;
    let mut rt = sized(state, 1280.0, 820.0);
    assert!(rt.state.files_word_wrap, "Files viewer wraps lines by default");
    let wrapped_h = rect_of(&rt, "file-code-view-notes.md")
        .expect("wrapped code view")
        .3;
    click(&mut rt, "file-wrap");
    assert!(!rt.state.files_word_wrap);
    let unwrapped_h = rect_of(&rt, "file-code-view-notes.md")
        .expect("unwrapped code view")
        .3;
    assert!(
        wrapped_h > unwrapped_h + 20.0,
        "wrapped long line must take multiple visual rows ({wrapped_h} vs unwrapped {unwrapped_h})"
    );
}

#[test]
fn annotation_shortcuts_undo_and_save_at_large_text_size() {
    let mut state = image_in_composer();
    let mut spec = state.custom.doc.spec.clone();
    spec.layout.text_scale = Some(1.75);
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
    let mut rt = sized(state, 940.0, 620.0);
    command(&mut rt, 'f', true);
    rt.update(|s, _| assert!(s.open_image_annotation("picture")));
    settle(&mut rt);
    for key in [
        "annotate-tools",
        "annotate-close",
        "annotate-save-btn",
        "annotate-canvas",
    ] {
        let (x, y, w, h) = rect_of(&rt, key).unwrap();
        assert!(
            x >= 0.0 && x + w <= 940.0 && y >= 0.0 && y + h <= 620.0,
            "{key} at {x} {y} {w} {h}"
        );
    }
    let (x, y) = rt.find("annotate-canvas").unwrap();
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_up(x + 20.0, y + 10.0);
    settle(&mut rt);
    assert_eq!(rt.state.annotating_image.as_ref().unwrap().strokes.len(), 1);
    command(&mut rt, 'z', false);
    assert!(rt.state.annotating_image.as_ref().unwrap().strokes.is_empty());
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: rune::Mods {
            cmd: true,
            ..Default::default()
        },
    });
    settle(&mut rt);
    assert!(rt.state.annotating_image.is_none());
    assert_ne!(rt.state.composer_attachments[0].local_id, "picture");
    assert!(rt.state.search.focused);
}

#[test]
fn usage_range_matches_electron_and_never_claims_macos_screenshots() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, '4', false);
    // ⇧⌘1 -> 24h, ⇧⌘2 -> 7d on every platform.
    for (key, expected) in [('1', UsageWindow::Past24h), ('2', UsageWindow::Days7)] {
        command(&mut rt, key, true);
        assert_eq!(rt.state.usage_window, expected);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    }
    // On macOS, ⇧⌘3 / ⇧⌘4 stay free for system screenshots; ⌥⌘3 / ⌥⌘4 select 30d / 90d.
    for (key, expected) in [('3', UsageWindow::Days30), ('4', UsageWindow::Days90)] {
        if cfg!(target_os = "macos") {
            let before = rt.state.usage_window;
            command(&mut rt, key, true);
            assert_eq!(rt.state.usage_window, before);
            rt.key(key_ev(Key::Command(key), true, false, true));
            settle(&mut rt);
        } else {
            command(&mut rt, key, true);
        }
        assert_eq!(rt.state.usage_window, expected);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    }
}

#[test]
fn picker_bounds_follow_the_window_at_large_text_sizes() {
    let mut state = AppState::new_with_fixtures();
    let mut spec = state.custom.doc.spec.clone();
    spec.layout.text_scale = Some(1.75);
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
    let mut rt = sized(state, 560.0, 380.0);
    for (modal, key) in [
        (ActiveModal::CommandPalette, "command-palette"),
        (ActiveModal::NewThread, "new-thread"),
    ] {
        rt.update(|s, _| s.open_modal(modal));
        settle(&mut rt);
        let (x, y, w, h) = rect_of(&rt, key).unwrap();
        assert!(
            x >= 0.0 && x + w <= 560.0 && y >= 0.0 && y + h <= 380.0,
            "{key} at {x} {y} {w} {h}"
        );
    }
}

#[test]
fn closing_a_dialog_falls_back_when_its_origin_went_away() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, '6', false);
    rt.update(|s, _| s.files_tree_open = Some(true));
    settle(&mut rt);
    rt.update(|_, tx| tx.focus("files-search-input", false));
    settle(&mut rt);
    assert!(rt.state.file_search_query.focused);
    command(&mut rt, ',', false);
    rt.update(|s, _| s.close_right_panel());
    settle(&mut rt);
    press(&mut rt, Key::Escape);
    assert!(rt.state.composer.focused);
}

#[test]
fn settings_escape_clears_from_another_control_and_project_grouping_disables_the_shelf() {
    let mut state = AppState::new_with_fixtures();
    state.boring_sidebar_enabled = true;
    let mut rt = runtime(state);
    command(&mut rt, ',', false);
    type_text(&mut rt, "keep running");
    let before = rt.state.working_shelf_enabled;
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some("settings-working-shelf") && e.disabled)
    );
    click(&mut rt, "settings-working-shelf");
    assert_eq!(rt.state.working_shelf_enabled, before);
    rt.update(|_, tx| tx.focus("settings-close-btn", true));
    settle(&mut rt);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    assert!(rt.state.settings_search.focused && rt.state.settings_search.text.is_empty());
}

#[test]
fn side_chat_toolbar_wraps_to_the_width_on_screen() {
    let mut state = AppState::new(false);
    let (_, scene) = crate::SCENES
        .iter()
        .find(|(name, _)| *name == "side-chat")
        .unwrap();
    scene(&mut state);
    state.sidebar.set_open(true);
    let side = state.active_right_panel_side_chat_id().unwrap().to_owned();
    state.inspector.set_width(680.0);
    let mut spec = state.custom.doc.spec.clone();
    spec.layout.text_scale = Some(1.75);
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
    let rt = sized(state, 1248.0, 800.0);
    let rect = |key: &str| rect_of(&rt, &format!("side-chat-{key}/{side}")).unwrap();
    let (x, y, w, h) = rect("composer-card");
    assert!(rt.state.right_panel_w.get() < rt.state.inspector.width());
    assert!(rect("actions").1 > rect("tools").1);
    for key in ["send", "model-trigger", "plan", "perm"] {
        let (left, top, width, height) = rect(key);
        assert!(
            left >= x && top >= y && left + width <= x + w && top + height <= y + h,
            "{key}"
        );
    }
}

#[test]
fn closing_a_modal_on_pr_page_does_not_steal_focus_to_search() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, '2', false);
    rt.update(|s, tx| {
        s.pr_search_query.focused = false;
        tx.blur();
    });
    settle(&mut rt);
    let before = rt.state.pr_page_key.clone();
    command(&mut rt, 'k', false);
    assert_eq!(rt.state.active_modal, ActiveModal::CommandPalette);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(!rt.state.pr_search_query.focused);
    rt.key(KeyEvent::from(Key::Text("j".into())));
    settle(&mut rt);
    assert!(rt.state.pr_search_query.text.is_empty());
    assert_ne!(rt.state.pr_page_key, before);
}

#[test]
fn persistent_error_and_undo_notice_stack_and_stay_clear_of_thread_find() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| {
        let tid = s.selected_thread.clone().unwrap();
        s.set_thread_settled(&tid, true);
        s.open_thread_find();
        s.set_error_banner("Persistent failure");
    });
    settle(&mut rt);
    assert!(rt.find("banner-error").is_some());
    assert!(rt.find("banner-notice").is_some());
    assert!(rt.find("banner-notice-undo").is_some());
    let find_rect = rect_of(&rt, "thread-find-bar").unwrap();
    let toast_rect = rect_of(&rt, "floating-toast-stack").unwrap();
    assert!(
        toast_rect.1 >= find_rect.1 + find_rect.3,
        "toast {toast_rect:?} must not overlap thread find bar {find_rect:?}"
    );
}

#[test]
fn double_clicking_revoke_all_others_hits_cancel_not_confirm() {
    let (mut state, sent) = live();
    state.auth_access.client_sessions.push(crate::protocol::AuthClientSession {
        session_id: "other-1".to_owned(),
        ..Default::default()
    });
    state.open_modal(ActiveModal::Settings);
    state.settings_tab = SettingsTab::Access;
    let mut rt = runtime(state);
    let (x, y, w, h) = rect_of(&rt, "revoke-other-sessions").unwrap();
    let cx = x + w - 8.0;
    let cy = y + h * 0.5;
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt);
    assert!(rt.state.confirming_revoke_others);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt);
    assert!(!rt.state.confirming_revoke_others);
    assert!(
        !sent_to_server(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::RevokeOtherClients)),
        "double-clicking Revoke all others must hit Cancel, never confirm"
    );
}

fn on_github(state: &mut AppState) -> String {
    state.pull_requests.clear();
    let project = state.projects.iter_mut().find(|p| p.archived_at.is_none()).unwrap();
    project.repository_identity = Some(Box::new(crate::protocol::RepositoryIdentity {
        canonical_key: "github.com/acme/api".to_owned(),
        provider: Some("github".to_owned()),
    }));
    project.id.clone()
}

#[test]
fn github_setup_banner_respects_eligibility_and_hides_when_automation_exists() {
    use crate::protocol::ScheduledTaskSummary;

    let (mut state, _sent) = live();
    on_github(&mut state);
    state.switch_tab(WorkspaceTab::Master);
    assert!(!state.shows_github_setup_banner(), "hidden in fixtures/snapshots by default");

    state.may_offer_github_setup = true;
    assert!(state.shows_github_setup_banner(), "shown on live servers with a GitHub repo");

    // Hides automatically once an enabled GitHub → Hub automation is present.
    state.scheduled_tasks.push(ScheduledTaskSummary {
        id: "sched-gh-wh".to_owned(),
        title: "GitHub → Hub".to_owned(),
        prompt: "Reply with ```r3-hub".to_owned(),
        enabled: true,
        schedule: serde_json::json!({ "type": "webhook" }),
        ..Default::default()
    });
    assert!(!state.shows_github_setup_banner());

    // Offline/demo windows never offer it.
    let mut demo = AppState::new_with_fixtures();
    on_github(&mut demo);
    demo.may_offer_github_setup = true;
    assert!(!demo.shows_github_setup_banner(), "not without a live server");
}

#[test]
fn start_github_hub_setup_launches_least_privilege_agent_in_scratch() {
    let (mut state, sent) = live();
    let repo_project = on_github(&mut state);
    state.pr_viewers.insert("github.com".to_owned(), "octocat".to_owned());
    state.may_offer_github_setup = true;
    state.switch_tab(WorkspaceTab::Master);
    sent_to_server(&sent);

    assert!(state.start_github_hub_setup());
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert!(!state.shows_github_setup_banner(), "launching hides the Hub setup banner");

    let launch = sent_to_server(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::LaunchThread(req) => Some(req),
            _ => None,
        })
        .expect("launches a dedicated agent thread");
    assert_eq!(launch.project_id, "proj-scratch", "isolated in Scratch, never the code repo");
    assert_eq!(launch.title, "Set up GitHub → Hub");
    assert_eq!(launch.runtime_mode, "auto", "inherits safe least-privilege mode");
    assert!(!launch.use_worktree);
    let prompt = launch.initial_prompt.as_deref().unwrap_or_default();
    assert!(prompt.contains("acme/api") && prompt.contains("@octocat"), "{prompt}");
    assert!(prompt.contains("schedule_task") && prompt.contains("```r3-hub"), "{prompt}");

    // If the provider does not support `auto`, fall back to `auto-accept-edits` (never full-access).
    for p in &mut state.providers {
        p.supported_runtime_modes = vec![
            "approval-required".to_owned(),
            "auto-accept-edits".to_owned(),
            "full-access".to_owned(),
        ];
    }
    state.projects.retain(|p| p.id != "proj-scratch");
    sent_to_server(&sent);
    assert!(state.start_github_hub_setup());
    let fallback = sent_to_server(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::LaunchThread(req) => Some(req),
            _ => None,
        })
        .expect("launches fallback thread");
    assert_eq!(fallback.project_id, repo_project, "falls back to GitHub repo when no Scratch exists");
    assert_eq!(fallback.runtime_mode, "auto-accept-edits");

    // Offline opens Connect instead of launching.
    let mut demo = AppState::new_with_fixtures();
    assert!(!demo.start_github_hub_setup());
    assert_eq!(demo.active_modal, ActiveModal::Connect);
}

#[test]
fn settings_scheduled_task_full_access_toggle_enables_github_setup_full_access() {
    let (mut state, sent) = live();
    on_github(&mut state);
    state.open_modal(ActiveModal::Settings);
    state.settings_tab = SettingsTab::General;
    let mut rt = sized(state, 1200.0, 900.0);
    sent_to_server(&sent);

    // Searchable from Settings search by GitHub / scheduled task keywords.
    rt.update(|s, _| s.settings_search = TextEdit::new("github scheduled"));
    settle(&mut rt);
    assert!(
        rt.find("settings-match/settings-scheduled-tasks-full-access").is_some(),
        "Settings search must index the scheduled-task full access toggle"
    );
    click(&mut rt, "settings-match/settings-scheduled-tasks-full-access");
    assert_eq!(rt.state.settings_tab, SettingsTab::General);

    // Off by default; clicking the toggle enables full access for scheduled tasks and GitHub setup.
    assert!(!rt.state.persisted.scheduled_tasks_allow_full_access);
    click(&mut rt, "settings-scheduled-tasks-full-access");
    assert!(rt.state.persisted.scheduled_tasks_allow_full_access);

    // Launching GitHub → Hub setup now uses `full-access` and reports it in the setup context.
    rt.update(|s, _| {
        assert!(s.start_github_hub_setup());
    });
    let launch = sent_to_server(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::LaunchThread(req) => Some(req),
            _ => None,
        })
        .expect("launches full-access GitHub setup thread");
    assert_eq!(launch.runtime_mode, "full-access");
    let prompt = launch.initial_prompt.as_deref().unwrap_or_default();
    assert!(prompt.contains("full-access"), "{prompt}");

    // If the provider does not support `full-access`, fall back to least-privilege mode safely.
    rt.update(|s, _| {
        for p in &mut s.providers {
            p.supported_runtime_modes = vec![
                "approval-required".to_owned(),
                "auto-accept-edits".to_owned(),
            ];
        }
        assert!(s.start_github_hub_setup());
    });
    let fallback = sent_to_server(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::LaunchThread(req) => Some(req),
            _ => None,
        })
        .expect("launches fallback thread when provider lacks full-access");
    assert_eq!(fallback.runtime_mode, "auto-accept-edits");
}

#[test]
fn background_launch_toast_peeks_below_hub_bell_opens_sheet_and_pulses_working_pill() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Master);
    let env_id = state.environment.environment_id.clone();
    let tid = state.threads[0].id.clone();
    let mut rt = runtime(state);

    rt.update(|s, _| {
        s.set_background_launch_toast(
            "Started “what does Locked mean?”",
            Some("Demo Workstation"),
            env_id.clone(),
            Some(tid.clone()),
            "Started “what does Locked mean?” in background · Demo Workstation",
        );
    });
    settle(&mut rt);

    // Structured 2-line peek card + Open CTA anchored below the toolbar bell and Hub status ribbon.
    assert!(says(&rt, "Started “what does Locked mean?”"));
    assert!(says(&rt, "Running in background · Demo Workstation"));
    assert!(shows(&rt, "banner-notice-open"));
    assert!(shows(&rt, "notifications-bell-count"));

    let toast = rect_of(&rt, "banner-notice").expect("Hub floating notice");
    let composer = rect_of(&rt, "master-home-composer-col").expect("Hub composer column");
    let ribbon = rect_of(&rt, "hub-status-ribbon").expect("Hub status ribbon");
    let bell = rect_of(&rt, "notifications-bell").expect("toolbar notifications bell");
    assert!(
        toast.1 >= ribbon.1 + ribbon.3
            && toast.1 + toast.3 <= composer.1
            && ((toast.0 + toast.2) - (bell.0 + bell.2)).abs() <= 4.0,
        "Hub launch toast {toast:?} must sit right-aligned beneath bell {bell:?}, below Hub ribbon {ribbon:?}, and clear composer {composer:?}"
    );

    // Clicking Open on Hub slides in the thread sheet and clears the peek card.
    click(&mut rt, "banner-notice-open");
    assert!(!shows(&rt, "banner-notice"));
    assert!(
        rt.state.master_feed.sheet_stack.iter().any(|layer| {
            matches!(&layer.kind, MasterSheetKind::Thread { thread_id, .. } if thread_id == &tid)
        }),
        "clicking Open on a Hub background-launch toast must open its slide-over sheet"
    );

    // Expiring a background-launch toast briefly pulses the ambient Hub `working` pill AND leaves
    // the notification retrievable in the toolbar bell history tray with an unread dot.
    rt.update(|s, _| {
        s.close_all_master_sheets();
        s.set_background_launch_toast(
            "Started “second task”",
            Some("Demo Workstation"),
            env_id.clone(),
            Some(tid.clone()),
            "Started “second task” in background · Demo Workstation",
        );
        s.notice_banner_expires_at = Some(Instant::now());
        assert!(s.poll_banners());
        assert!(s.notice_banner.is_none());
        assert!(
            s.is_working_pill_pulsing(),
            "expiring a background-launch toast must trigger the working-pill handoff pulse"
        );
        s.toasts.working_pill_pulse_until = Some(Instant::now());
        assert!(s.poll_banners());
        assert!(!s.is_working_pill_pulsing());
    });
    settle(&mut rt);
    assert!(shows(&rt, "notifications-bell-dot"));
    let second_id = rt.state.notification_history().front().expect("kept in bell history").id;
    click(&mut rt, "notifications-bell");
    assert!(shows(&rt, "notifications-tray"));
    assert!(says(&rt, "Started “second task”"));
    assert!(!shows(&rt, "notifications-bell-dot"));
    click(&mut rt, &format!("notifications-tray-open/{second_id}"));
    assert!(!shows(&rt, "notifications-tray"));
    assert!(
        rt.state.master_feed.sheet_stack.iter().any(|layer| {
            matches!(&layer.kind, MasterSheetKind::Thread { thread_id, .. } if thread_id == &tid)
        }),
        "clicking Open from bell history after expiry must still open the thread sheet"
    );
}

#[test]
fn toast_stack_queues_multiple_notices_pauses_on_hover_and_expands() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = runtime(state);

    rt.update(|s, _| {
        s.set_notice_banner("Marked thread read");
        s.set_notice_banner("Copied thread ID");
        assert_eq!(
            s.toasts.items.len(),
            1,
            "consecutive micro-confirmations must replace each other rather than pile up"
        );
        s.set_notice_banner("Thread moved · Demo Workstation");
        s.set_notice_banner("Started “audit locks” in background · Demo Workstation");
    });
    settle(&mut rt);

    assert_eq!(rt.state.toasts.items.len(), 3);
    assert!(shows(&rt, "banner-notice"));
    assert!(shows(&rt, "banner-notice-peek-1"));
    assert!(shows(&rt, "banner-notice-peek-2"));
    assert!(!shows(&rt, "banner-notice-clear-all"));

    // Hovering pauses timers and fans out all stacked items with Clear all.
    rt.update(|s, _| {
        s.set_toast_stack_hovered(true);
        assert!(
            s.toasts.items.iter().all(|t| t.expires_at.is_none()),
            "hovering must pause all active toast timers"
        );
        assert!(!s.poll_banners(), "paused toasts must not expire while hovered");
    });
    settle(&mut rt);

    assert!(!shows(&rt, "banner-notice-peek-1"));
    assert!(shows(&rt, "banner-notice-clear-all"));
    assert!(says(&rt, "Copied thread ID"));
    assert!(says(&rt, "Thread moved"));
    assert!(says(&rt, "Started “audit locks”"));

    // Leaving hover resumes timers with grace period; Clear all empties the stack.
    rt.update(|s, _| {
        s.set_toast_stack_hovered(false);
        assert!(s.toasts.items.iter().all(|t| t.expires_at.is_some()));
    });
    settle(&mut rt);
    assert!(shows(&rt, "banner-notice-peek-1"));

    rt.update(|s, _| s.set_toast_stack_hovered(true));
    settle(&mut rt);
    click(&mut rt, "banner-notice-clear-all");
    assert!(rt.state.toasts.items.is_empty());
    assert!(!shows(&rt, "banner-notice"));
}

#[test]
fn micro_confirmation_morphs_inline_in_toolbar_and_falls_back_on_narrow_windows() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Usage);
    let mut rt = runtime(state);

    rt.update(|s, _| s.set_notice_banner("Copied thread ID"));
    settle(&mut rt);

    assert_eq!(rt.state.toasts.items.back().map(|t| t.tone), Some(ToastTone::Micro));
    let notice = rect_of(&rt, "banner-notice").expect("inline toolbar micro pill on Usage");
    let bell = rect_of(&rt, "notifications-bell").expect("toolbar bell slot");
    let stage = rect_of(&rt, "workspace-main").expect("Usage workspace stage");
    assert!(
        !shows(&rt, "floating-toast-stack"),
        "solo micro-confirmation on wide windows must morph inline in the toolbar with zero canvas overlay"
    );
    assert!(
        notice.2 < 220.0 && notice.3 <= 30.0 && notice.1 + notice.3 <= stage.1 + 1.0,
        "micro confirmation must sit compactly inside the top toolbar above workspace, got notice={notice:?} bell={bell:?} stage={stage:?}"
    );
    // Routine micro-confirmations do not leave a nagging unread dot after fading.
    rt.update(|s, _| {
        s.notice_banner_expires_at = Some(Instant::now());
        assert!(s.poll_banners());
    });
    settle(&mut rt);
    assert!(!shows(&rt, "notifications-bell-dot"));
    assert_eq!(rt.state.notification_history().len(), 1);

    // Narrow windows below INLINE_MICRO_MIN_W fall back to a compact floating pill beneath the bell.
    let mut narrow_state = AppState::new_with_fixtures();
    narrow_state.switch_tab(WorkspaceTab::Usage);
    let mut narrow = sized(narrow_state, 520.0, 680.0);
    narrow.update(|s, _| s.set_notice_banner("Copied thread ID"));
    settle(&mut narrow);
    assert!(shows(&narrow, "floating-toast-stack"));
    let narrow_notice = rect_of(&narrow, "banner-notice").expect("narrow floating micro pill");
    let narrow_bell = rect_of(&narrow, "notifications-bell").expect("narrow toolbar bell");
    assert!(
        narrow_notice.1 >= narrow_bell.1 + narrow_bell.3 && narrow_notice.2 < 220.0,
        "narrow micro fallback must float compactly beneath bell, got notice={narrow_notice:?} bell={narrow_bell:?}"
    );
}

#[test]
fn pr_background_launch_toast_peeks_below_bell_clear_of_pr_comment_and_thread_bar() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = runtime(state);

    let env_id = rt.state.environment.environment_id.clone();
    let target_tid = rt.state.threads[0].id.clone();
    rt.update(|s, _| {
        s.set_background_launch_toast(
            "Started a thread for PR #12",
            Some("Demo Workstation"),
            env_id.clone(),
            Some(target_tid.clone()),
            "Started a thread for PR #12",
        );
    });
    settle(&mut rt);

    assert!(shows(&rt, "banner-notice-open"));
    let toast = rect_of(&rt, "banner-notice").expect("PR launch toast");
    let bar = rect_of(&rt, "pr-thread-bar").expect("PR thread bar");
    let bell = rect_of(&rt, "notifications-bell").expect("toolbar notifications bell");
    assert!(
        toast.1 >= bell.1 + bell.3
            && toast.1 + toast.3 < bar.1 - 100.0
            && ((toast.0 + toast.2) - (bell.0 + bell.2)).abs() <= 4.0,
        "PR launch toast {toast:?} must peek right-aligned below notifications-bell {bell:?}, well clear of PR comment area & pr-thread-bar {bar:?}"
    );

    // Clicking Open from the PR page switches straight to Chat on that thread.
    click(&mut rt, "banner-notice-open");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(target_tid.as_str()));
    assert!(!shows(&rt, "banner-notice"));
}

#[test]
fn single_line_info_toast_stays_horizontal_without_overlapping_dismiss() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Chat);
    let mut rt = runtime(state);

    // Exact message from merge queue enqueue: 34 chars, ToastTone::Info, no subtitle/action.
    rt.update(|s, _| s.set_notice_banner("Added PR #4118 to merge queue (#2)"));
    settle(&mut rt);

    let toast = rect_of(&rt, "banner-notice").expect("merge queue notice toast");
    let dismiss = rect_of(&rt, "banner-notice-dismiss").expect("merge queue dismiss button");
    let composer = rect_of(&rt, "composer-shell").expect("chat composer");
    assert!(
        toast.2 >= 200.0 && toast.3 < 60.0,
        "single-line Info toast must hug its horizontal text instead of collapsing vertically, got toast={toast:?} dismiss={dismiss:?}"
    );
    assert!(
        dismiss.0 >= toast.0 + toast.2 - 40.0 && dismiss.0 > toast.0 + 160.0,
        "dismiss button must sit cleanly at the right edge of the toast, got toast={toast:?} dismiss={dismiss:?}"
    );
    assert!(
        toast.1 + toast.3 <= composer.1,
        "Chat toast {toast:?} must sit above composer-shell {composer:?}"
    );

    // Hovering pauses the toast and adds the "Paused" subtitle without collapsing or overflowing.
    rt.update(|s, _| s.set_toast_stack_hovered(true));
    settle(&mut rt);
    let hovered_toast = rect_of(&rt, "banner-notice").expect("hovered notice toast");
    assert!(
        hovered_toast.2 >= 200.0 && hovered_toast.3 < 80.0,
        "hovered single-line Info toast must stay wide and crisp, got {hovered_toast:?}"
    );

    // Narrow viewport: toast clamps to available width and wraps cleanly into ~2 lines, not 7.
    let mut narrow_state = AppState::new_with_fixtures();
    narrow_state.switch_tab(WorkspaceTab::Chat);
    let mut narrow = sized(narrow_state, 360.0, 680.0);
    narrow.update(|s, _| s.set_notice_banner("Added PR #4118 to merge queue (#2)"));
    settle(&mut narrow);
    let narrow_toast = rect_of(&narrow, "banner-notice").expect("narrow notice toast");
    let narrow_dismiss = rect_of(&narrow, "banner-notice-dismiss").expect("narrow dismiss");
    assert!(
        narrow_toast.2 >= 200.0 && narrow_toast.2 <= 340.0 && narrow_toast.3 < 90.0,
        "narrow viewport Info toast must wrap cleanly without collapsing, got toast={narrow_toast:?} dismiss={narrow_dismiss:?}"
    );
    assert!(
        narrow_dismiss.0 > narrow_toast.0 + 160.0
            && narrow_dismiss.0 + narrow_dismiss.2 <= narrow_toast.0 + narrow_toast.2,
        "narrow dismiss button must stay inside right edge without clipping, got toast={narrow_toast:?} dismiss={narrow_dismiss:?}"
    );

    // BottomCenter composer-less page (Usage) and expanded multi-toast stack also stay horizontal.
    rt.update(|s, _| {
        s.set_toast_stack_hovered(false);
        s.switch_tab(WorkspaceTab::Usage);
        s.set_notice_banner("Pushed a1b2c3d to fix-merge-queue-toast");
    });
    settle(&mut rt);
    let usage_toast = rect_of(&rt, "banner-notice").expect("Usage Success toast");
    assert!(
        usage_toast.2 >= 200.0 && usage_toast.3 < 60.0,
        "BottomCenter single-line Success toast must stay wide and single-line, got {usage_toast:?}"
    );

    rt.update(|s, _| {
        s.set_notice_banner("Added PR #4118 to merge queue (#2)");
        s.set_toast_stack_hovered(true);
    });
    settle(&mut rt);
    let expanded_front = rect_of(&rt, "banner-notice").expect("expanded front toast");
    assert!(
        expanded_front.2 >= 300.0 && expanded_front.3 < 70.0,
        "expanded hovered stack must render single-line toasts at full stack width, got {expanded_front:?}"
    );
}

#[test]
fn hub_thread_sheet_toast_peeks_below_bell_and_clears_sheet_composers() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Master);
    let env_id = state.environment.environment_id.clone();
    let tid = state.threads[0].id.clone();
    let mut rt = runtime(state);

    rt.update(|s, tx| {
        s.push_master_sheet_thread(env_id.clone(), tid.clone());
        s.focus_active_master_composer_in_window(tx);
        s.composer.text = "Drafting release and\nsecond line\nthird line\nfourth line".to_owned();
        s.set_notice_banner("Added PR #4118 to merge queue (#2)");
    });
    // Step enough frames for the sheet slide-in transition to settle completely.
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
    }

    let toast = rect_of(&rt, "banner-notice").expect("Hub sheet notice toast");
    let composer = rect_of(&rt, "composer-shell").expect("Hub sheet native composer-shell");
    let bell = rect_of(&rt, "notifications-bell").expect("toolbar notifications bell");
    let ribbon = rect_of(&rt, "hub-status-ribbon").expect("Hub status ribbon");
    assert!(
        toast.2 >= 200.0 && toast.3 < 60.0,
        "Hub sheet Info toast must stay wide and horizontal, got {toast:?}"
    );
    assert!(
        toast.1 >= ribbon.1 + ribbon.3
            && toast.1 + toast.3 <= composer.1
            && ((toast.0 + toast.2) - (bell.0 + bell.2)).abs() <= 4.0,
        "Hub thread sheet toast {toast:?} must peek below bell {bell:?} and ribbon {ribbon:?}, clear of composer-shell {composer:?}"
    );

    // Wide docked Hub window: sheet sits beside Hub stream; toast stays consistently anchored
    // below the toolbar bell across Chat, Diff, and remote sheet modes.
    let mut wide_state = AppState::new_with_fixtures();
    wide_state.switch_tab(WorkspaceTab::Master);
    let mut wide = sized(wide_state, 1600.0, 900.0);
    wide.update(|s, tx| {
        s.push_master_sheet_thread(env_id.clone(), tid.clone());
        s.focus_active_master_composer_in_window(tx);
        s.set_notice_banner("Added PR #4118 to merge queue (#2)");
    });
    for _ in 0..90 {
        wide.frame(1.0 / 60.0);
    }
    let docked_toast = rect_of(&wide, "banner-notice").expect("docked sheet toast");
    let docked_comp = rect_of(&wide, "composer-shell").expect("docked sheet composer");
    let docked_bell = rect_of(&wide, "notifications-bell").expect("wide toolbar bell");
    assert!(
        docked_toast.1 + docked_toast.3 <= docked_comp.1
            && ((docked_toast.0 + docked_toast.2) - (docked_bell.0 + docked_bell.2)).abs() <= 4.0,
        "Docked Hub thread sheet toast {docked_toast:?} must stay anchored below bell {docked_bell:?} and clear composer-shell {docked_comp:?}"
    );

    // Switch sheet to Diff mode: toast keeps the exact same calm top-right bell anchor.
    wide.update(|s, _| {
        if let Some(layer) = s.master_feed.sheet_stack.last_mut()
            && let MasterSheetKind::Thread { show_diff, .. } = &mut layer.kind
        {
            *show_diff = true;
        }
        s.master_feed.bump();
    });
    settle(&mut wide);
    let diff_toast = rect_of(&wide, "banner-notice").expect("docked diff sheet toast");
    assert!(
        diff_toast.2 >= 200.0
            && diff_toast.3 < 60.0
            && ((diff_toast.0 + diff_toast.2) - (docked_bell.0 + docked_bell.2)).abs() <= 4.0,
        "Docked Hub diff sheet toast {diff_toast:?} must stay anchored below bell {docked_bell:?}"
    );

    // Remote thread sheet: toast stays clear of master-sheet-reply-composer.
    wide.update(|s, _| {
        s.close_all_master_sheets();
        s.push_master_sheet_thread("remote-env".to_owned(), "remote-thread-1".to_owned());
        s.set_notice_banner("Added PR #4118 to merge queue (#2)");
    });
    for _ in 0..90 {
        wide.frame(1.0 / 60.0);
    }
    let remote_toast = rect_of(&wide, "banner-notice").expect("remote sheet toast");
    let remote_comp =
        rect_of(&wide, "master-sheet-reply-composer").expect("remote sheet reply composer");
    assert!(
        remote_toast.1 + remote_toast.3 <= remote_comp.1
            && ((remote_toast.0 + remote_toast.2) - (docked_bell.0 + docked_bell.2)).abs() <= 4.0,
        "Remote Hub thread sheet toast {remote_toast:?} must peek below bell {docked_bell:?} and clear reply composer {remote_comp:?}"
    );
}

#[test]
fn notifications_bell_tray_pauses_timers_clears_history_and_closes_on_escape() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::PullRequests);
    let mut rt = runtime(state);

    // Clicking the calm bell with no history opens the empty-state tray.
    click(&mut rt, "notifications-bell");
    assert!(rt.state.toasts.tray_open);
    assert!(shows(&rt, "notifications-tray"));
    assert!(shows(&rt, "notifications-tray-empty"));
    assert!(says(&rt, "No recent notifications"));

    // Escape closes the tray cleanly.
    press(&mut rt, Key::Escape);
    assert!(!rt.state.toasts.tray_open);
    assert!(!shows(&rt, "notifications-tray"));

    // Pushing an actionable notice lights the bell count; opening the tray pauses its timer
    // and replaces the floating peek stack with the anchored history tray.
    rt.update(|s, _| {
        s.set_notice_banner("Thread moved · Demo Workstation");
        s.set_error_banner("Server busy");
    });
    settle(&mut rt);
    assert!(shows(&rt, "notifications-bell-count"));
    assert!(shows(&rt, "floating-toast-stack"));

    click(&mut rt, "notifications-bell");
    assert!(rt.state.toasts.tray_open);
    assert!(shows(&rt, "notifications-tray"));
    assert!(
        !shows(&rt, "floating-toast-stack"),
        "open bell tray must replace the floating peek stack instead of duplicating alerts"
    );
    assert!(
        rt.state.toasts.items.iter().all(|t| t.expires_at.is_none()),
        "opening the bell tray must pause active toast expiry timers"
    );
    assert!(says(&rt, "Server busy"));
    assert!(says(&rt, "Thread moved"));

    // Clear all empties history + active notices; error alert remains until dismissed.
    click(&mut rt, "notifications-tray-clear-all");
    assert!(rt.state.toasts.items.is_empty());
    assert!(rt.state.notification_history().is_empty());
    click(&mut rt, "banner-error-dismiss");
    assert!(shows(&rt, "notifications-tray-empty"));

    // Clicking outside the open tray (e.g. on another toolbar button) dismisses the popover first;
    // clicking nav-server then opens the server menu, and toggling the tray back open closes it.
    click(&mut rt, "nav-server");
    assert!(!rt.state.toasts.tray_open);
    click(&mut rt, "nav-server");
    assert!(rt.state.nav_server_menu_open);
    rt.update(|s, _| s.toggle_notifications_tray());
    assert!(rt.state.toasts.tray_open && !rt.state.nav_server_menu_open);
}

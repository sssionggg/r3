#![forbid(unsafe_code)]

//! Modal focus, keyboard routing and floating overlays.

use super::guards::{
    click, command, connecting, live, press, runtime, sent_to_server, settle, sized, type_text,
};
use super::harness::{pick_popup, popup_has_item, right_click, says, shows};
use super::*;
use crate::client::ClientCommand;
use crate::hub_events::HubRoute;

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
        current: false,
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
fn the_github_setup_opens_by_itself_once_after_the_first_connection() {
    let (mut state, _sent) = live();
    on_github(&mut state);
    state.switch_tab(WorkspaceTab::Master);
    assert!(!state.offer_github_onboarding(), "only after connecting in this window");
    state.github_onboarding.may_offer = true;
    state.active_modal = ActiveModal::Settings;
    assert!(!state.offer_github_onboarding(), "never over something else");
    state.active_modal = ActiveModal::None;
    assert!(state.offer_github_onboarding());
    assert_eq!(state.active_modal, ActiveModal::GitHubOnboarding);

    // Closing it in any way counts as skipped.
    state.close_modals();
    assert!(state.shows_github_setup_banner());
    state.github_onboarding.may_offer = true;
    assert!(!state.offer_github_onboarding());

    let mut demo = AppState::new_with_fixtures();
    on_github(&mut demo);
    demo.switch_tab(WorkspaceTab::Master);
    demo.github_onboarding.may_offer = true;
    assert!(!demo.offer_github_onboarding(), "not without a server");
}

#[test]
fn the_github_setup_sorts_a_day_as_the_user_picks() {
    let (mut state, _sent) = live();
    on_github(&mut state);
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = sized(state, 1200.0, 860.0);
    rt.update(|s, _| s.open_modal(ActiveModal::GitHubOnboarding));
    settle(&mut rt);
    for key in ["github-repo/acme/api", "github-routes", "github-wake", "github-preview"] {
        assert!(shows(&rt, key), "{key}");
    }
    assert!(says(&rt, "Sample day"), "nothing is loaded yet");
    let landed = |rt: &Runtime<AppState>, route: HubRoute| {
        rt.state.github_replay().landing_in(route).count()
    };
    assert_eq!(landed(&rt, HubRoute::Decide), 2);
    assert!(shows(&rt, "github-preview-row/review/acme/api#412"));

    // A row moves with its choice, and goes away when it is off.
    click(&mut rt, "github-route/review/receipt");
    assert_eq!((landed(&rt, HubRoute::Decide), landed(&rt, HubRoute::Receipt)), (1, 3));
    click(&mut rt, "github-route/review/off");
    assert_eq!(landed(&rt, HubRoute::Receipt), 2);
    assert!(!shows(&rt, "github-preview-row/review/acme/api#412"));

    // Without a repository there is nothing, and the setup says what is missing.
    click(&mut rt, "github-repo/acme/api");
    assert!(rt.state.github_chosen_repos().is_empty());
    assert!(rt.state.github_replay().rows.is_empty());
    click(&mut rt, "github-continue");
    click(&mut rt, "github-install");
    assert!(shows(&rt, "github-error") && !rt.state.persisted.github_onboarding_done);
    click(&mut rt, "github-back");
    click(&mut rt, "github-repo/acme/api");
    assert_eq!(rt.state.github_chosen_repos(), ["acme/api"]);

    assert!(!rt.state.github_onboarding.wake, "tokens are spent only when asked to");
    click(&mut rt, "github-wake");
    assert!(rt.state.github_onboarding.wake);
    click(&mut rt, "github-not-now");
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.shows_github_setup_banner());
    assert!(rt.duplicate_keys().is_empty());
}

#[test]
fn the_github_setup_makes_a_check_that_starts_no_agent() {
    let (mut state, sent) = live();
    let project = on_github(&mut state);
    state.environment.capabilities.scheduled_task_gate_scripts = Some(true);
    state.environment.capabilities.scheduled_task_thread_modes = Some(true);
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = sized(state, 1200.0, 860.0);
    rt.update(|s, _| s.open_modal(ActiveModal::GitHubOnboarding));
    settle(&mut rt);
    click(&mut rt, "github-continue");
    for way in ["scheduled", "webhook", "remote"] {
        assert!(shows(&rt, &format!("github-delivery/{way}")), "{way}");
    }
    click(&mut rt, "github-delivery/scheduled");
    click(&mut rt, "github-show-script");
    assert!(shows(&rt, "github-script"));
    sent_to_server(&sent);
    click(&mut rt, "github-install");
    assert!(rt.state.github_onboarding.installing);
    let task = sent_to_server(&sent)
        .into_iter()
        .find_map(|c| match c {
            ClientCommand::SaveScheduledTask(task) => Some(task),
            _ => None,
        })
        .expect("the automation goes to the server");
    assert_eq!((task.title.as_str(), task.project_id.as_str()), ("GitHub → Hub", project.as_str()));
    assert_eq!(task.schedule["type"], "interval");
    let script = task.gate_script.flatten().expect("a script decides whether an agent starts");
    assert!(script.contains("hub push") && script.contains("acme/api"), "{script}");
    assert!(!rt.state.persisted.github_onboarding_done, "not before the server says so");

    // A refusal stays in the dialog. Then it works.
    rt.update(|s, _| s.finish_github_onboarding(Err("No such project".to_owned())));
    settle(&mut rt);
    assert!(says(&rt, "No such project"));
    click(&mut rt, "github-install");
    rt.update(|s, _| s.finish_github_onboarding(Ok(())));
    settle(&mut rt);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.persisted.github_onboarding_done && !rt.state.shows_github_setup_banner());
    assert!(says(&rt, "GitHub → r3 hub connected"));

    // With a webhook an agent reads each delivery, so there is no script to run before it.
    rt.update(|s, _| {
        s.open_modal(ActiveModal::GitHubOnboarding);
        s.github_onboarding.delivery = Some(crate::app::github_onboarding::GithubDelivery::Webhook);
    });
    let task = rt.state.github_task().unwrap();
    assert_eq!(task.schedule["type"], "webhook");
    assert!(task.gate_script.flatten().is_none());
    assert!(task.prompt.contains("r3-hub") && task.prompt.contains("{{body."));
}

#[test]
fn background_launch_toast_centers_above_hub_composer_opens_sheet_and_pulses_working_pill() {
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

    // Structured 2-line island copy + Open CTA, centered above Hub composer.
    assert!(says(&rt, "Started “what does Locked mean?”"));
    assert!(says(&rt, "Running in background · Demo Workstation"));
    assert!(shows(&rt, "banner-notice-open"));

    let toast = rect_of(&rt, "banner-notice").expect("Hub floating notice");
    let composer = rect_of(&rt, "master-home-composer-col").expect("Hub composer column");
    let anchor = rect_of(&rt, "hub-toast-anchor").expect("Hub stream top lip anchor");
    let toast_cx = toast.0 + toast.2 * 0.5;
    let comp_cx = composer.0 + composer.2 * 0.5;
    assert!(
        toast.1 >= anchor.1 && toast.1 + toast.3 <= composer.1 && (toast_cx - comp_cx).abs() <= 2.0,
        "Hub launch toast {toast:?} must sit centered below Hub chrome {anchor:?} and clear composer {composer:?}"
    );

    // Clicking Open on Hub slides in the thread sheet and clears the toast.
    click(&mut rt, "banner-notice-open");
    assert!(!shows(&rt, "banner-notice"));
    assert!(
        rt.state.master_feed.sheet_stack.iter().any(|layer| {
            matches!(&layer.kind, MasterSheetKind::Thread { thread_id, .. } if thread_id == &tid)
        }),
        "clicking Open on a Hub background-launch toast must open its slide-over sheet"
    );

    // Expiring a background-launch toast briefly pulses the ambient Hub `working` pill.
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
fn micro_confirmation_toast_renders_compact_and_centers_on_composerless_pages() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Usage);
    let mut rt = runtime(state);

    rt.update(|s, _| s.set_notice_banner("Copied thread ID"));
    settle(&mut rt);

    assert_eq!(rt.state.toasts.items.back().map(|t| t.tone), Some(ToastTone::Micro));
    let notice = rect_of(&rt, "banner-notice").expect("compact micro pill on Usage");
    let stage = rect_of(&rt, "workspace-main").expect("Usage workspace stage");
    let notice_cx = notice.0 + notice.2 * 0.5;
    let stage_cx = stage.0 + stage.2 * 0.5;
    assert!(
        notice.2 < 220.0 && notice.3 < 42.0,
        "micro confirmation must render as a compact pill, got {notice:?}"
    );
    assert!(
        (notice_cx - stage_cx).abs() <= 4.0 && notice.1 > stage.1 + stage.3 * 0.7,
        "composer-less pages must pin the island at bottom-center, got notice={notice:?} stage={stage:?}"
    );
}

#[test]
fn pr_background_launch_toast_offers_open_action_above_pr_thread_bar() {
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
    assert!(
        toast.1 + toast.3 <= bar.1
            && ((toast.0 + toast.2 * 0.5) - (bar.0 + bar.2 * 0.5)).abs() <= 2.0,
        "PR launch toast {toast:?} must sit centered above pr-thread-bar {bar:?}"
    );

    // Clicking Open from the PR page switches straight to Chat on that thread.
    click(&mut rt, "banner-notice-open");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(target_tid.as_str()));
    assert!(!shows(&rt, "banner-notice"));
}

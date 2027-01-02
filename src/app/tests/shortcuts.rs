#![forbid(unsafe_code)]

//! End-to-end keyboard shortcut parity tests against the official T3 Code Electron client.

use rune::{Key, KeyEvent, Mods};

use super::harness::{
    self, click, command, commands, dismiss_popup, forget, key_ev, press, runtime, settle, shows,
    write,
};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{TerminalListNews, TerminalSummary};

fn ctrl_key(key: Key, shift: bool, alt: bool) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            ctrl: true,
            shift,
            alt,
            ..Mods::default()
        },
    }
}

#[test]
fn panel_and_chrome_shortcuts_match_electron() {
    let (mut state, _sent) = harness::live();
    state.environment.capabilities.server_browser = Some(true);
    let mut rt = runtime(state);

    // ⌥⌘B toggles right panel; legacy ⌘\ and ⌥⌘I no longer do.
    let initial_rp = rt.state.is_right_panel_open();
    command(&mut rt, '\\', false);
    assert_eq!(rt.state.is_right_panel_open(), initial_rp);
    rt.key(key_ev(Key::Command('i'), true, false, true));
    settle(&mut rt);
    assert_eq!(rt.state.is_right_panel_open(), initial_rp);

    rt.key(key_ev(Key::Command('b'), true, false, true));
    settle(&mut rt);
    assert_eq!(rt.state.is_right_panel_open(), !initial_rp);

    // Ensure right panel is open to test ⌥⌘E (maximize) and ⌘T (open `+` surface menu).
    if !rt.state.is_right_panel_open() {
        rt.key(key_ev(Key::Command('b'), true, false, true));
        settle(&mut rt);
    }
    let before_max = rt.state.is_right_panel_maximized();
    rt.key(key_ev(Key::Command('e'), true, false, true));
    settle(&mut rt);
    assert_eq!(rt.state.is_right_panel_maximized(), !before_max);
    rt.key(key_ev(Key::Command('e'), true, false, true));
    settle(&mut rt);
    assert_eq!(rt.state.is_right_panel_maximized(), before_max);

    command(&mut rt, 't', false);
    assert!(rt.state.right_panel_add_menu_open);
    assert!(rt.popup_menu().is_some());
    dismiss_popup(&mut rt);
    assert!(!rt.state.right_panel_add_menu_open);

    // ⇧⌘B toggles thread details card without hiding/showing the sidebar; ⌘B toggles sidebar.
    let card_before = rt.state.thread_workspace_card_open;
    let sidebar_before = rt.state.is_thread_list_visible();
    command(&mut rt, 'b', true);
    assert_eq!(rt.state.thread_workspace_card_open, !card_before);
    assert_eq!(rt.state.is_thread_list_visible(), sidebar_before);

    command(&mut rt, 'b', false);
    assert_eq!(rt.state.is_thread_list_visible(), !sidebar_before);
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.is_thread_list_visible(), sidebar_before);

    // ⇧⌘J toggles the in-app browser panel.
    assert!(!rt.state.is_browser_visible());
    command(&mut rt, 'j', true);
    assert!(rt.state.is_browser_visible());
    command(&mut rt, 'j', true);
    assert!(!rt.state.is_browser_visible());

    // ⌥⌘A opens Customize / Themes settings.
    rt.key(key_ev(Key::Command('a'), true, false, true));
    settle(&mut rt);
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    assert_eq!(rt.state.settings_tab, SettingsTab::Customize);
}

#[test]
fn composer_queue_steer_edit_stash_and_draft_shortcuts_match_electron() {
    let mut state = AppState::new_with_fixtures();
    state.active_thread_mut().unwrap().status = "running".into();
    let mut rt = runtime(state);

    // ⌘S stashes non-empty composer draft; ⌥⌘S does nothing; empty ⌘S toggles stash menu.
    click(&mut rt, "composer-input");
    rt.update(|s, _| write(s, "Keep this draft for later"));
    settle(&mut rt);
    rt.key(key_ev(Key::Command('s'), true, false, true));
    settle(&mut rt);
    assert!(rt.state.composer_stashes.is_empty(), "legacy ⌥⌘S must not stash");

    command(&mut rt, 's', false);
    assert_eq!(rt.state.composer_stashes.len(), 1);
    assert!(rt.state.composer.text.is_empty());
    command(&mut rt, 's', false);
    assert!(rt.state.composer_stash_menu_open);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.composer_stash_menu_open);

    // While busy: ⌘↩ queues messages behind the active run.
    click(&mut rt, "composer-input");
    press(&mut rt, Key::Text("First queued".into()));
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    press(&mut rt, Key::Text("Second queued".into()));
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    assert_eq!(rt.state.active_queued_runs().len(), 2);

    // ⌥↑ only edits the last queued message when caret is at start (offset 0).
    press(&mut rt, Key::Text("draft".into()));
    rt.key(key_ev(Key::Up, false, false, true));
    settle(&mut rt);
    assert!(rt.state.editing_queued_run.is_none());

    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("");
        s.composer.focused = true;
    });
    settle(&mut rt);
    rt.key(key_ev(Key::Up, false, false, true));
    settle(&mut rt);
    assert!(rt.state.editing_queued_run.is_some());
    assert_eq!(rt.state.composer.text, "Second queued");

    // ⌘↩ saves the edited queued run in place.
    rt.update(|s, _| {
        s.composer = crate::composer_md::new_edit("Second edited");
        s.composer.focused = true;
    });
    settle(&mut rt);
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    assert!(rt.state.editing_queued_run.is_none());
    assert_eq!(rt.state.active_queued_runs().len(), 2);
    assert_eq!(rt.state.active_queued_runs()[1].text, "Second edited");

    // ⇧⌘↩ steers the first queued message; ⌃↩ steers the next one.
    rt.key(key_ev(Key::Enter, true, true, false));
    settle(&mut rt);
    assert_eq!(rt.state.active_queued_runs().len(), 1);
    assert_eq!(rt.state.active_queued_runs()[0].text, "Second edited");

    rt.key(ctrl_key(Key::Enter, false, false));
    settle(&mut rt);
    assert!(rt.state.active_queued_runs().is_empty());

    // ⌘E toggles inline code, ⌘B/⌘I/⇧⌘X wrap raw Markdown on selections; on an empty draft hero
    // ⇧⌘X still toggles Local/Worktree instead of inserting strikethrough delimiters.
    rt.update(|s, _| {
        write(s, "symbol");
        s.composer.set_selection(0, 6);
        s.composer.focused = true;
    });
    settle(&mut rt);
    command(&mut rt, 'e', false);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "`symbol`");
    command(&mut rt, 'e', false);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "symbol");
    command(&mut rt, 'x', true);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "~~symbol~~");
    command(&mut rt, 'x', true);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "symbol");
    command(&mut rt, 'i', false);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "*symbol*");
    command(&mut rt, 'b', false);
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "***symbol***");

    // ⇧⌘N opens + New work over Chat; ⇧⌘X toggles Local/Worktree; ⇧⌘G opens base branch menu; Esc returns to Chat.
    command(&mut rt, 'n', true);
    assert!(rt.find("master-launch-popup").is_some());
    assert!(!rt.state.is_active_thread_draft_hero());
    let nw_wt_before = rt.state.master_new_work_uses_worktree();
    command(&mut rt, 'x', true);
    assert_eq!(rt.state.master_new_work_uses_worktree(), !nw_wt_before);
    if !rt.state.master_new_work_uses_worktree() {
        command(&mut rt, 'x', true);
    }
    command(&mut rt, 'g', true);
    assert!(rt.state.master_feed.new_work.base.open);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.master_feed.new_work.base.open);
    press(&mut rt, Key::Escape);
    assert!(rt.find("master-launch-popup").is_none());

    // Sidebar Compose creates a new draft in the current project; ⇧⌘X toggles Local/Worktree; ⇧⌘G opens base branch menu.
    rt.update(|s, _| s.sidebar.set_open(true));
    settle(&mut rt);
    rt.click("new-thread-btn");
    settle(&mut rt);
    assert!(rt.state.is_active_thread_draft_hero());
    let tid = rt.state.selected_thread.clone().unwrap();
    let wt_before = rt.state.draft_thread_uses_worktree(&tid);
    command(&mut rt, 'x', true);
    assert_eq!(rt.state.draft_thread_uses_worktree(&tid), !wt_before);

    if !rt.state.draft_thread_uses_worktree(&tid) {
        command(&mut rt, 'x', true);
    }
    command(&mut rt, 'g', true);
    assert!(rt.state.draft_hero_base.open);
    assert!(shows(&rt, "draft-hero-base-search"));
    press(&mut rt, Key::Escape);
    assert!(!rt.state.draft_hero_base.open);

    // ⇧⌘H opens Connect modal; ⇧⌘E opens and closes the model picker.
    command(&mut rt, 'h', true);
    assert_eq!(rt.state.active_modal, ActiveModal::Connect);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);

    command(&mut rt, 'e', true);
    assert!(rt.state.model_picker_open);
    command(&mut rt, 'e', true);
    assert!(!rt.state.model_picker_open);
}

#[test]
fn cmd_s_saves_focused_file_editor_instead_of_stashing_composer() {
    let (mut state, sent) = harness::live();
    let cwd = state
        .active_workspace_cwd()
        .expect("active workspace cwd")
        .to_owned();
    write(&mut state, "Unsent composer text");
    state.open_right_panel_files();
    state.selected_file = Some("src/main.rs".to_owned());
    state.apply_event(ClientEvent::ProjectFileLoaded {
        cwd: cwd.clone(),
        relative_path: "src/main.rs".to_owned(),
        contents: "fn main() {}\n".to_owned(),
        truncated: false,
        read_only: false,
    });
    state.start_editing_file();
    state.file_editor.text.push_str("// edited\n");
    state.file_dirty = true;
    state.file_editor.focused = true;
    state.composer.focused = false;
    forget(&sent);

    let mut rt = runtime(state);
    rt.update(|s, _| {
        s.file_editor.focused = true;
        s.composer.focused = false;
    });
    command(&mut rt, 's', false);

    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::WriteProjectFile(save) if save.relative_path == "src/main.rs")),
        "⌘S must save the open file when file editor has focus"
    );
    assert!(
        rt.state.composer_stashes.is_empty(),
        "⌘S in file editor must not stash composer draft"
    );
}

#[test]
fn model_picker_shortcuts_use_digits_and_provider_arrows_while_rail_tabs_stay_outside() {
    let mut rt = runtime(AppState::new_with_fixtures());

    // Outside model picker, ⌘1–⌘4 switch top-bar pages (Hub, PRs, Automations, Usage); ⌘0 is unbound.
    command(&mut rt, '2', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    command(&mut rt, '0', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    command(&mut rt, '3', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Automations);
    command(&mut rt, '4', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    command(&mut rt, '1', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);

    // Return to a thread to test composer model-picker shortcuts.
    rt.update(|s, tx| {
        s.switch_tab(WorkspaceTab::Chat);
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);

    // Open model picker via ⇧⌘M.
    command(&mut rt, 'm', true);
    assert!(rt.state.model_picker_open);
    let usable_count = rt
        .state
        .providers
        .iter()
        .filter(|p| p.is_usable() && !p.models.is_empty())
        .count();
    assert!(usable_count >= 2, "fixtures should include multiple usable providers");
    let first_provider = rt.state.model_picker_provider.clone();

    // ⇧⌘↓ switches to next provider in the rail; ⇧⌘↑ switches back.
    rt.key(key_ev(Key::Down, true, true, false));
    settle(&mut rt);
    let next_provider = rt.state.model_picker_provider.clone();
    assert_ne!(next_provider, first_provider);
    assert!(rt.state.model_picker_open);

    rt.key(key_ev(Key::Up, true, true, false));
    settle(&mut rt);
    assert_eq!(rt.state.model_picker_provider, first_provider);

    // Select a concrete provider with >=2 models and verify ⌘1 / ⌘2 pick its models
    // without switching away from the Chat workspace tab!
    let prov = rt
        .state
        .providers
        .iter()
        .find(|p| p.is_usable() && p.models.len() >= 2)
        .expect("usable provider with >=2 models")
        .clone();
    let expected_first_slug = prov.models[0].slug.clone();
    let expected_slug = prov.models[1].slug.clone();
    let prov_id = prov.instance_id.clone();
    rt.update(move |s, _| {
        s.model_picker_provider = prov_id.clone();
        s.model_picker_search.clear();
    });
    settle(&mut rt);
    command(&mut rt, '1', false);
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.active_thread().unwrap().model_selection.model, expected_first_slug);

    command(&mut rt, 'm', true);
    assert!(rt.state.model_picker_open);
    rt.update(move |s, _| {
        s.model_picker_provider = prov.instance_id.clone();
        s.model_picker_search.clear();
    });
    settle(&mut rt);
    command(&mut rt, '2', false);
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.active_thread().unwrap().model_selection.model, expected_slug);
}

#[test]
fn thread_cycling_copy_shortcuts_and_dictation_escape_match_electron() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);

    let first_thread = rt.state.selected_thread.clone().unwrap();

    // ⌃Tab / ⌃⇧Tab cycle adjacent threads.
    rt.key(ctrl_key(Key::Tab, false, false));
    settle(&mut rt);
    let second_thread = rt.state.selected_thread.clone().unwrap();
    assert_ne!(second_thread, first_thread);

    rt.key(ctrl_key(Key::Tab, true, false));
    settle(&mut rt);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(first_thread.as_str()));

    // ⇧⌘C copies linked PR URL when the thread has one, or the thread ID when it doesn't.
    let expected_pr_url = rt
        .state
        .active_thread()
        .and_then(|t| t.pull_requests.first())
        .map(|p| p.url.clone())
        .expect("fixture thread has a linked PR");
    rt.update(|s, _| s.close_right_panel());
    settle(&mut rt);
    command(&mut rt, 'c', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(expected_pr_url.as_str())
    );

    // When a file is open in Files right panel, ⇧⌘C copies the file path.
    rt.update(|s, _| {
        s.open_right_panel_files();
        s.selected_file = Some("src/app/palette.rs".to_owned());
    });
    settle(&mut rt);
    command(&mut rt, 'c', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some("src/app/palette.rs")
    );

    // ⇧⌘K copies the active PR's #number without opening the command palette.
    let pr_number = rt
        .state
        .active_thread()
        .and_then(|t| t.pull_requests.first())
        .map(|p| p.number)
        .expect("fixture thread has a linked PR");
    command(&mut rt, 'k', true);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(format!("#{pr_number}").as_str())
    );

    // Without a linked PR or right panel surface, ⇧⌘C falls back to the thread ID.
    rt.update(|s, _| {
        s.close_right_panel();
        s.active_thread_mut().unwrap().pull_requests.clear();
    });
    settle(&mut rt);
    command(&mut rt, 'c', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(first_thread.as_str())
    );

    // ⇧⌘D does not toggle the thread workspace card; Esc stops active dictation before arming stop.
    let card_before = rt.state.thread_workspace_card_open;
    command(&mut rt, 'd', true);
    assert_eq!(rt.state.thread_workspace_card_open, card_before);

    rt.update(|s, _| {
        s.active_thread_mut().unwrap().status = "running".into();
        s.speech_listening = true;
    });
    press(&mut rt, Key::Escape);
    assert!(!rt.state.speech_listening);
    assert!(rt.state.esc_stop.is_none(), "Esc stops dictation before arming stop-turn");
}

#[test]
fn terminal_shortcuts_match_electron() {
    let (mut state, sent) = harness::live();
    let tid = state.selected_thread.clone().unwrap();
    let cwd = state.active_workspace_cwd().unwrap().to_owned();
    state.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::All(vec![
        TerminalSummary {
            thread_id: tid.clone(),
            terminal_id: "term-1".to_owned(),
            label: "Terminal 1".to_owned(),
            cwd: cwd.clone(),
            status: "running".to_owned(),
            has_running_subprocess: false,
        },
    ])]));
    state.toggle_terminal();
    let mut rt = runtime(state);
    assert!(rt.state.is_terminal_focused());
    forget(&sent);

    // ⌘N in focused terminal creates a new terminal instead of a new draft thread.
    let before_thread = rt.state.selected_thread.clone();
    command(&mut rt, 'n', false);
    assert_eq!(rt.state.selected_thread, before_thread);
    assert!(rt.state.draft_threads.is_empty());
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::TerminalAttach(a) if a.terminal_id == "term-2" && a.restart
    )));

    // ⌘K in focused terminal on macOS clears PTY (\x0c) instead of opening command palette.
    if cfg!(target_os = "macos") {
        forget(&sent);
        command(&mut rt, 'k', false);
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        assert!(commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::TerminalWrite { data, .. } if data == "\x0c"
        )));

        // ⌘⌫ sends \x15, ⌘← sends \x01, ⌘→ sends \x05 outside alt screen.
        forget(&sent);
        rt.key(key_ev(Key::Backspace, true, false, false));
        rt.key(key_ev(Key::Left, true, false, false));
        rt.key(key_ev(Key::Right, true, false, false));
        settle(&mut rt);
        let writes: Vec<String> = commands(&sent)
            .into_iter()
            .filter_map(|c| match c {
                ClientCommand::TerminalWrite { data, .. } => Some(data),
                _ => None,
            })
            .collect();
        assert_eq!(writes, ["\x15", "\x01", "\x05"]);

        // Inside alt screen, ⌘← / ⌘→ do not emit readline \x01 / \x05.
        rt.update(|s, _| {
            s.terminal_vt.feed(b"\x1b[?1049h");
        });
        forget(&sent);
        rt.key(key_ev(Key::Left, true, false, false));
        rt.key(key_ev(Key::Right, true, false, false));
        settle(&mut rt);
        assert!(
            !commands(&sent).iter().any(|c| matches!(c, ClientCommand::TerminalWrite { .. })),
            "⌘←/⌘→ must not emit readline codes in alt-screen apps"
        );

        // ⌘B still toggles the sidebar from a focused terminal on macOS, while Ctrl+B goes to PTY.
        let sidebar_before = rt.state.is_thread_list_visible();
        command(&mut rt, 'b', false);
        assert_eq!(rt.state.is_thread_list_visible(), !sidebar_before);
        command(&mut rt, 'b', false);
        assert_eq!(rt.state.is_thread_list_visible(), sidebar_before);

        forget(&sent);
        rt.key(ctrl_key(Key::Text("b".into()), false, false));
        settle(&mut rt);
        assert_eq!(rt.state.is_thread_list_visible(), sidebar_before);
        assert!(commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::TerminalWrite { data, .. } if data == "\x02"
        )));
    }

    // ⌃Tab still cycles threads even when terminal has focus.
    let before_tid = rt.state.selected_thread.clone();
    rt.key(ctrl_key(Key::Tab, false, false));
    settle(&mut rt);
    assert_ne!(rt.state.selected_thread, before_tid);

    // Return to original thread and close unknown term-2 via confirmation, then idle term-1 immediately.
    rt.key(ctrl_key(Key::Tab, true, false));
    settle(&mut rt);
    assert_eq!(rt.state.selected_thread, before_tid);
    rt.update(|s, _| s.take_terminal_keyboard());
    settle(&mut rt);
    command(&mut rt, 'w', false);
    assert!(shows(&rt, "terminal-end-confirm"));
    click(&mut rt, "terminal-end-confirm");
    assert_eq!(rt.state.terminal_tabs().len(), 1);
    command(&mut rt, 'w', false);
    assert_eq!(rt.state.terminal_host(), None);
}

#[test]
fn pr_header_copy_link_button_and_hub_sheet_shortcuts() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);

    let sheet_pr = crate::protocol::ResolvedThreadPr {
        project_id: rt.state.projects[0].id.clone(),
        host: Some("github.com".to_owned()),
        repository: "acme/orders-core-rs".to_owned(),
        number: 3,
        url: "https://github.com/acme/orders-core-rs/pull/3".to_owned(),
        state: Some("open".to_owned()),
        title: Some("fix(pr): add copy link header button".to_owned()),
        head_branch: Some("fix/copy-pr-link".to_owned()),
        base_branch: Some("main".to_owned()),
        ..Default::default()
    };
    let sheet_pr_key = sheet_pr.key();

    // 1. Hub PR slide-over sheet renders the copy button right beside the host link, and clicking
    //    it copies the PR URL and flips the button into its copied state.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Master);
        let env_id = s.environment.environment_id.clone();
        s.push_master_sheet_pr(env_id, None, sheet_pr.clone());
    });
    settle(&mut rt);

    let (link_x, _) = rt
        .find("pr-page-open-host")
        .expect("PR host link should render in Hub sheet");
    let (copy_x, _) = rt
        .find("pr-page-copy-link")
        .expect("PR copy link button should render beside the host link");
    assert!(
        copy_x > link_x,
        "copy button ({copy_x}) should sit immediately to the right of the host link ({link_x})"
    );

    click(&mut rt, "pr-page-copy-link");
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some("https://github.com/acme/orders-core-rs/pull/3")
    );
    assert_eq!(
        rt.state.copied_code_block.as_deref(),
        Some(format!("pr-link:{sheet_pr_key}").as_str())
    );

    // 2. ⇧⌘C and ⇧⌘K in Hub PR sheet target the open sheet PR rather than the background thread.
    clipboard.set_text("cleared");
    command(&mut rt, 'c', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some("https://github.com/acme/orders-core-rs/pull/3")
    );
    command(&mut rt, 'k', true);
    assert_eq!(clipboard.content().as_ref().map(|c| c.text()), Some("#3"));

    // 3. Pull Requests page (wide two-pane mode) also exposes the copy button and ⇧⌘C / ⇧⌘K even
    //    when pr_page_detail_open hasn't been toggled for narrow navigation.
    clipboard.set_text("cleared");
    rt.update(|s, _| {
        s.close_all_master_sheets();
        s.switch_tab(WorkspaceTab::PullRequests);
        s.pr_page_detail_open = false;
    });
    settle(&mut rt);
    let page_url = rt
        .state
        .active_pr_view
        .as_ref()
        .and_then(|v| v.link_url())
        .expect("PR page should select a fixture PR with a URL")
        .to_owned();
    let page_number = rt.state.active_pr_view.as_ref().unwrap().number;

    assert!(shows(&rt, "pr-page-copy-link"));
    click(&mut rt, "pr-page-copy-link");
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(page_url.as_str())
    );

    clipboard.set_text("cleared");
    command(&mut rt, 'c', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(page_url.as_str())
    );
    command(&mut rt, 'k', true);
    assert_eq!(
        clipboard.content().as_ref().map(|c| c.text()),
        Some(format!("#{page_number}").as_str())
    );

    // 4. Right-panel PR view hides the copy button if the PR has no URL.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        let mut no_url_pr = sheet_pr.clone();
        no_url_pr.number = 999;
        no_url_pr.url.clear();
        let tid = s.selected_thread.clone();
        s.open_thread_pr(tid, no_url_pr);
    });
    settle(&mut rt);
    assert!(!shows(&rt, "pr-page-copy-link"));
}

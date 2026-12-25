#![forbid(unsafe_code)]

//! Several terminals per thread, the links in them, and the project's scripts.

use std::sync::mpsc::Receiver;

use serde_json::json;

use super::harness::{
    self, click, command, commands, forget, info, pick_popup, popup_direct_item_ids,
    runtime, says, settle, shows, shows_text,
};
use super::*;
use crate::client::{ClientCommand, TerminalAttach};
use crate::protocol::{
    ProjectEntry, ScriptSettings, ServerConfigSnapshot, TerminalListNews, TerminalSummary,
};
use crate::ui::terminal::{TERM_PAD_X, TERM_PAD_Y};

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";
const REPO: &str = "/work/a";

/// A connected app on thread `A`, which has a worktree, with the terminals the server lists.
fn live(terminals: &[TerminalSummary]) -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    for id in [A, B] {
        let thread = state.threads.iter_mut().find(|t| t.id == id).unwrap();
        thread.worktree_path = Some(REPO.into());
    }
    state.select_thread(B.to_owned());
    state.select_thread(A.to_owned());
    state.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::All(terminals.to_vec())]));
    forget(&sent);
    (state, sent)
}

fn terminal(id: &str, runs: Option<&str>) -> TerminalSummary {
    TerminalSummary {
        thread_id: A.to_owned(),
        terminal_id: id.to_owned(),
        cwd: REPO.to_owned(),
        status: "running".to_owned(),
        has_running_subprocess: runs.is_some(),
        label: runs.map_or_else(|| crate::protocol::terminal_label(id), str::to_owned),
    }
}

fn ended(id: &str) -> TerminalSummary {
    TerminalSummary { status: "exited".to_owned(), ..terminal(id, None) }
}

fn changed(state: &mut AppState, terminal: TerminalSummary) {
    state.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::Changed(terminal)]));
}

fn gone(state: &mut AppState, id: &str) {
    state.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::Gone {
        thread_id: A.to_owned(),
        terminal_id: id.to_owned(),
    }]));
}

/// The server answers an attach with what the terminal printed so far.
fn prints(state: &mut AppState, id: &str, history: &str) {
    state.apply_event(ClientEvent::TerminalSnapshot {
        cwd: REPO.to_owned(),
        thread_id: A.to_owned(),
        terminal_id: id.to_owned(),
        history: history.to_owned(),
        status: "running".to_owned(),
    });
}

/// What the app asked of terminals, in a few words each.
fn asked(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::TerminalAttach(TerminalAttach { terminal_id, restart, .. }) => {
                Some(format!("attach {terminal_id}{}", if restart { ", restart" } else { "" }))
            }
            ClientCommand::TerminalClose { terminal_id, .. } => Some(format!("close {terminal_id}")),
            ClientCommand::TerminalWrite { terminal_id, data, .. } => {
                Some(format!("type {terminal_id} {data:?}"))
            }
            _ => None,
        })
        .collect()
}

fn tabs(state: &AppState) -> Vec<String> {
    let tabs = state.terminal_tabs();
    tabs.into_iter().map(|t| if t.on_screen { format!("[{}]", t.id) } else { t.id }).collect()
}

fn screen(state: &AppState) -> String {
    let rows = &state.terminal_vt.snapshot().rows_data;
    let lines = rows.iter().map(|r| r.text_runs.iter().map(|t| t.text.as_str()).collect::<String>());
    lines.collect::<Vec<_>>().join("\n").trim_end().to_owned()
}

fn scripts(state: &mut AppState, scripts: serde_json::Value) {
    let project = state.active_thread().unwrap().project_id.clone();
    state.apply_event(ClientEvent::ServerConfigLoaded(Box::new(ServerConfigSnapshot {
        settings: json!({
            "projectSettingsOverrides": { project: { "defaultProjectScripts": scripts } },
        }),
        ..ServerConfigSnapshot::default()
    })));
}

fn script(id: &str, command: &str) -> serde_json::Value {
    json!({ "id": id, "name": format!("Do {id}"), "command": command, "icon": "play",
            "runOnWorktreeCreate": false })
}

// Tabs

#[test]
fn each_terminal_has_a_tab_and_only_its_own_output() {
    let (mut state, sent) = live(&[terminal("term-1", None), terminal("term-2", Some("npm run dev"))]);
    state.toggle_terminal();
    let mut rt = runtime(state);
    assert_eq!(asked(&sent), ["attach term-1, restart"]);
    rt.update(|s, _| prints(s, "term-1", "first$ "));
    settle(&mut rt);
    assert!(shows_text(&rt, "Terminal 1") && shows_text(&rt, "npm run dev"));

    click(&mut rt, "terminal-tab/term-2");
    assert_eq!(asked(&sent), ["attach term-2"], "looking at one starts nothing");
    assert_eq!(tabs(&rt.state), ["term-1", "[term-2]"]);
    assert!(rt.state.is_terminal_focused());
    rt.update(|s, _| {
        prints(s, "term-2", "second$ ");
        // The first one still had something to say.
        s.apply_event(ClientEvent::TerminalOutput {
            thread_id: A.to_owned(),
            terminal_id: "term-1".to_owned(),
            data: "late".to_owned(),
        });
        s.terminal_handle_paste("ls");
    });
    settle(&mut rt);
    assert_eq!(screen(&rt.state), "second$");
    assert_eq!(asked(&sent), [r#"type term-2 "ls""#]);

    // Every thread remembers which one was on screen.
    rt.update(|s, _| s.select_thread(B.to_owned()));
    settle(&mut rt);
    assert_eq!(tabs(&rt.state), ["[term-1]"]);
    rt.update(|s, _| s.select_thread(A.to_owned()));
    settle(&mut rt);
    assert_eq!(tabs(&rt.state), ["term-1", "[term-2]"]);
    assert_eq!(asked(&sent), ["attach term-1", "attach term-2"]);
}

#[test]
fn new_terminals_get_a_free_number_and_keys_move_between_them() {
    let (mut state, sent) = live(&[terminal("term-1", None), terminal("term-3", None)]);
    state.toggle_terminal();
    let mut rt = runtime(state);
    asked(&sent);
    click(&mut rt, "terminal-new");
    assert_eq!(asked(&sent), ["attach term-2, restart"]);
    assert_eq!(tabs(&rt.state), ["term-1", "[term-2]", "term-3"]);

    command(&mut rt, 't', false);
    assert_eq!(asked(&sent), ["attach term-4, restart"]);
    command(&mut rt, ']', true);
    assert_eq!(tabs(&rt.state)[0], "[term-1]", "from the last to the first");
    command(&mut rt, '[', true);
    assert_eq!(tabs(&rt.state)[3], "[term-4]");
    assert_eq!(rt.state.selected_thread.as_deref(), Some(A), "threads don't move with them");

    // Away from the terminal, the same keys go through threads.
    rt.update(|s, _| s.hide_terminal());
    settle(&mut rt);
    command(&mut rt, ']', true);
    assert_ne!(rt.state.selected_thread.as_deref(), Some(A));
}

#[test]
fn an_idle_terminal_closes_at_once_and_a_busy_one_asks_with_its_output_on_screen() {
    let (mut state, sent) = live(&[
        terminal("term-1", None),
        terminal("term-2", Some("npm run dev")),
        terminal("term-3", None),
    ]);
    state.toggle_terminal();
    let mut rt = runtime(state);
    asked(&sent);

    click(&mut rt, "terminal-tab-close/term-3");
    assert_eq!(asked(&sent), ["close term-3"], "the one on screen stays");
    assert_eq!(tabs(&rt.state), ["[term-1]", "term-2"]);
    // The server may still say something about it.
    rt.update(|s, _| changed(s, terminal("term-3", None)));
    settle(&mut rt);
    assert_eq!(tabs(&rt.state), ["[term-1]", "term-2"]);
    rt.update(|s, _| gone(s, "term-3"));
    // Then another device opens a third one.
    rt.update(|s, _| changed(s, terminal("term-3", None)));
    settle(&mut rt);
    assert_eq!(tabs(&rt.state), ["[term-1]", "term-2", "term-3"]);

    // The connection drops with the request, so the server never closed it.
    click(&mut rt, "terminal-tab-close/term-3");
    assert_eq!(asked(&sent), ["close term-3"]);
    let still = ["term-1", "term-2", "term-3"].map(|id| terminal(id, (id == "term-2").then_some("npm")));
    rt.update(move |s, _| {
        s.apply_event(ClientEvent::TerminalsListed(vec![TerminalListNews::All(still.to_vec())]));
    });
    settle(&mut rt);
    assert_eq!(tabs(&rt.state), ["[term-1]", "term-2", "term-3"]);

    click(&mut rt, "terminal-tab-close/term-2");
    assert_eq!(asked(&sent), ["attach term-2"], "shown, and asked about");
    assert!(shows(&rt, "terminal-end-confirm"));
    click(&mut rt, "terminal-end-cancel");
    assert_eq!(tabs(&rt.state), ["term-1", "[term-2]", "term-3"]);
    click(&mut rt, "terminal-tab-close/term-2");
    click(&mut rt, "terminal-end-confirm");
    assert_eq!(asked(&sent), ["close term-2", "attach term-3"], "the one beside takes its place");

    click(&mut rt, "terminal-tab-close/term-3");
    assert_eq!(tabs(&rt.state), ["[term-1]"]);
    click(&mut rt, "terminal-tab-close/term-1");
    assert!(!shows(&rt, "terminal-drawer"), "none is left");
}

#[test]
fn an_ended_terminal_keeps_its_output_until_it_is_restarted() {
    let (mut state, sent) = live(&[terminal("term-1", None), ended("term-2")]);
    state.toggle_terminal();
    let mut rt = runtime(state);
    asked(&sent);
    click(&mut rt, "terminal-tab/term-2");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::TerminalSnapshot {
            cwd: REPO.to_owned(),
            thread_id: A.to_owned(),
            terminal_id: "term-2".to_owned(),
            history: "it failed".to_owned(),
            status: "exited (1)".to_owned(),
        });
    });
    settle(&mut rt);
    assert_eq!(asked(&sent), ["attach term-2"]);
    assert_eq!(screen(&rt.state), "it failed");
    click(&mut rt, "terminal-restart");
    assert_eq!(asked(&sent), ["attach term-2, restart"]);

    // With nothing but ended ones, opening the terminal starts a shell.
    let (mut state, sent) = live(&[TerminalSummary {
        terminal_id: "setup-0".to_owned(),
        label: "Setup".to_owned(),
        ..ended("term-1")
    }]);
    state.toggle_terminal();
    assert_eq!(asked(&sent), ["attach term-1, restart"]);
    assert_eq!(tabs(&state), ["[term-1]", "setup-0"]);
}

#[test]
fn without_the_list_terminals_opened_here_still_have_tabs() {
    let (mut state, sent) = harness::live();
    state.select_thread(A.to_owned());
    forget(&sent);
    state.toggle_terminal();
    assert_eq!(asked(&sent), ["attach term-1, restart"]);
    state.new_terminal();
    let ids: Vec<String> = state.terminal_tabs().into_iter().map(|t| t.id).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids[1].starts_with("term-2-"), "another device may have a second one: {ids:?}");
    assert_eq!(state.terminal_tabs()[1].label, "Terminal 2");
    state.show_terminal("term-1");
    asked(&sent);
    // Nobody knows whether it runs something.
    state.ask_close_terminal(&ids[1]);
    assert_eq!(asked(&sent), [format!("attach {}", ids[1])]);
    assert!(state.is_confirming_end_terminal());
}

#[test]
fn a_terminal_needs_the_permission_and_a_folder() {
    let (mut state, sent) = live(&[terminal("term-1", None)]);
    scripts(&mut state, json!([script("dev", "npm run dev")]));
    state.toggle_terminal();
    asked(&sent);
    state.auth_session.authenticated = true;
    state.auth_session.permissions = None;
    state.auth_session.scopes = Some(vec!["orchestration:operate".into(), "terminal:read".into()]);
    state.new_terminal();
    state.run_script("dev");
    state.ask_close_terminal("term-1");
    assert!(asked(&sent).is_empty());
    let rt = runtime(state);
    assert!(!shows(&rt, "terminal-tab-close/term-1") && !shows(&rt, "toolbar-run-script"));
}

// Scripts

#[test]
fn a_script_runs_in_an_idle_terminal_and_never_in_a_busy_one() {
    let (mut state, sent) = live(&[terminal("term-1", Some("vim")), terminal("term-2", None)]);
    scripts(&mut state, json!([script("dev", "npm i\nnpm run dev"), script("test", "npm test")]));
    let mut rt = runtime(state);
    asked(&sent);
    assert!(says(&rt, "Do dev"));

    click(&mut rt, "toolbar-run-script");
    assert!(shows(&rt, "terminal-drawer"));
    assert_eq!(asked(&sent), ["attach term-2"], "typed once it is there");
    rt.update(|s, _| prints(s, "term-2", "$ "));
    settle(&mut rt);
    assert_eq!(asked(&sent), [r#"type term-2 " npm i\rnpm run dev\r""#]);

    // The server hasn't noticed that it runs something by now.
    click(&mut rt, "toolbar-scripts-menu");
    let menu = popup_direct_item_ids(rt.popup_menu().unwrap()).join(" ");
    assert_eq!(menu, "script:dev script:test");
    pick_popup(&mut rt, "script:test");
    assert_eq!(asked(&sent), ["attach term-3, restart"]);
    rt.update(|s, _| prints(s, "term-3", "$ "));
    settle(&mut rt);
    assert_eq!(asked(&sent), [r#"type term-3 " npm test\r""#]);
    assert!(says(&rt, "Do test"), "one click runs the last one again");
}

#[test]
fn a_script_gets_its_own_terminal_where_the_idle_one_won_t_do() {
    // It went to another folder.
    let (mut state, sent) = live(&[terminal("term-1", None)]);
    scripts(&mut state, json!([script("dev", "npm run dev")]));
    state.toggle_terminal();
    prints(&mut state, "term-1", "\x1b]7;file://host/tmp\x07$ ");
    asked(&sent);
    state.run_script("dev");
    assert_eq!(asked(&sent), ["attach term-2, restart"]);

    // The server ends it with the thread.
    let (mut state, sent) = live(&[terminal("term-1", None)]);
    let mut stops = script("dev", "npm run dev");
    stops["stopOnSettle"] = json!(true);
    scripts(&mut state, json!([stops]));
    state.run_script("dev");
    let attach = commands(&sent).into_iter().find_map(|cmd| match cmd {
        ClientCommand::TerminalAttach(terminal) => Some(terminal),
        _ => None,
    });
    let attach = attach.unwrap();
    assert_eq!((attach.terminal_id.as_str(), attach.stop_on_settle), ("term-2", Some(true)));
    assert_eq!((attach.cwd.as_str(), attach.worktree_path.as_deref()), (REPO, Some(REPO)));
    let project = state.project_for(&state.active_thread().unwrap().project_id).unwrap();
    assert_eq!(attach.project_root.as_deref(), Some(project.workspace_root.as_str()));
}

#[test]
fn a_script_is_not_typed_into_the_terminal_of_another_thread() {
    let (mut state, sent) = live(&[]);
    scripts(&mut state, json!([script("dev", "npm run dev")]));
    state.run_script("dev");
    asked(&sent);
    state.select_thread(B.to_owned());
    prints(&mut state, "term-1", "$ ");
    state.apply_event(ClientEvent::TerminalSnapshot {
        cwd: REPO.to_owned(),
        thread_id: B.to_owned(),
        terminal_id: "term-1".to_owned(),
        history: String::new(),
        status: "running".to_owned(),
    });
    assert!(asked(&sent).iter().all(|cmd| !cmd.starts_with("type")));
}

#[test]
fn a_command_from_a_message_leaves_a_busy_terminal_alone() {
    let (mut state, sent) = live(&[terminal("term-1", Some("vim"))]);
    state.toggle_terminal();
    prints(&mut state, "term-1", "");
    asked(&sent);
    state.run_command_in_terminal(A, REPO, "ls");
    prints(&mut state, "term-2", "$ ");
    assert_eq!(asked(&sent), ["attach term-2, restart", r#"type term-2 "ls\r""#]);
}

#[test]
fn a_script_that_sets_up_worktrees_is_not_the_main_one() {
    let (mut state, _sent) = live(&[]);
    let mut setup = script("setup", "npm i");
    setup["runOnWorktreeCreate"] = json!(true);
    scripts(&mut state, json!([setup.clone(), script("dev", "npm run dev")]));
    assert_eq!(state.main_script().unwrap().id, "dev");
    scripts(&mut state, json!([setup]));
    assert_eq!(state.main_script().unwrap().id, "setup", "unless it is the only one");
    scripts(&mut state, json!([]));
    assert!(state.main_script().is_none());
    // Older servers keep the scripts with the project.
    state.script_settings = ScriptSettings::default();
    assert_eq!(state.main_script().unwrap().command, "vp run dev");
}

// Links

/// The middle of a cell of the terminal, in window points.
fn cell(rt: &Runtime<AppState>, col: u16, row: u16) -> (f32, f32) {
    let [left, top, ..] = info(rt, "ghostty-terminal-surface").rect;
    (
        left + TERM_PAD_X + (f32::from(col) + 0.5) * rt.state.terminal_cell_w,
        top + TERM_PAD_Y + (f32::from(row) + 0.5) * rt.state.terminal_cell_h,
    )
}

fn hover(rt: &mut Runtime<AppState>, col: u16, row: u16) -> Option<String> {
    let (x, y) = cell(rt, col, row);
    rt.pointer_move(x, y);
    settle(rt);
    rt.state.terminal_link().map(super::super::terminals::TerminalLink::opens)
}

fn with_output(output: &str) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live(&[terminal("term-1", None)]);
    let file = |path: &str| ProjectEntry {
        path: path.to_owned(),
        kind: crate::protocol::ProjectEntryKind::File,
        ignored: None,
    };
    state.file_entries = ["Cargo.toml", "src/main.rs"].map(file).to_vec();
    state.file_entries_cwd = Some(REPO.to_owned());
    state.toggle_terminal();
    let mut rt = runtime(state);
    let output = output.to_owned();
    rt.update(move |s, _| prints(s, "term-1", &output));
    settle(&mut rt);
    forget(&sent);
    (rt, sent)
}

#[test]
fn a_file_in_the_terminal_opens_at_its_line() {
    let (mut rt, sent) = with_output("error: bad\r\n  --> src/main.rs:12:5\r\nREADME Cargo.toml origin/main");
    assert_eq!(hover(&mut rt, 2, 0), None);
    assert_eq!(hover(&mut rt, 8, 1).as_deref(), Some("src/main.rs:12"));
    assert!(says(&rt, "⌘-click to open") && says(&rt, "src/main.rs:12"));
    assert_eq!(hover(&mut rt, 20, 1).as_deref(), Some("src/main.rs:12"), "on the numbers too");
    assert_eq!(hover(&mut rt, 2, 2), None, "there is no such file");
    assert_eq!(hover(&mut rt, 10, 2).as_deref(), Some("Cargo.toml"));
    assert_eq!(hover(&mut rt, 22, 2), None, "a branch");

    // A plain click only takes the keyboard.
    let (x, y) = cell(&rt, 8, 1);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(!rt.state.is_files_visible());

    rt.physical_input(rune::PhysicalInput::Modifiers(rune::Mods { cmd: true, ..rune::Mods::default() }));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert!(rt.state.is_files_visible());
    assert_eq!(rt.state.selected_file.as_deref(), Some("src/main.rs"));
    let reads = |cmd: &ClientCommand| {
        matches!(cmd, ClientCommand::ReadProjectFile { relative_path, .. } if relative_path == "src/main.rs")
    };
    assert!(commands(&sent).iter().any(reads));
}

#[test]
fn a_word_becomes_a_link_once_the_files_are_known() {
    let (mut rt, sent) = with_output("Cargo.toml");
    rt.update(|s, _| s.file_entries_cwd = None);
    assert_eq!(hover(&mut rt, 2, 0), None);
    assert!(commands(&sent).iter().any(|cmd| matches!(cmd, ClientCommand::ListProjectEntries { .. })));
    rt.update(|s, _| {
        let entries = s.file_entries.clone();
        s.apply_event(ClientEvent::ProjectEntriesLoaded {
            cwd: REPO.to_owned(),
            directory_path: None,
            entries,
        });
    });
    settle(&mut rt);
    assert!(says(&rt, "Cargo.toml") && rt.state.terminal_link().is_some());
}

#[test]
fn a_link_is_followed_over_wrapped_rows_and_goes_with_the_output() {
    let long = format!("https://example.com/{}", "a".repeat(400));
    let (mut rt, _sent) = with_output(&format!("see {long} now"));
    assert_eq!(hover(&mut rt, 3, 1), Some(long.clone()), "its second row");
    let rows: Vec<u16> = rt.state.terminal_link().unwrap().cells.iter().map(|c| c.0).collect();
    assert!(rows.len() >= 3 && rows[0] == 0, "{rows:?}");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::TerminalCleared {
            thread_id: A.to_owned(),
            terminal_id: "term-1".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(rt.state.terminal_link().is_none(), "nothing is under the pointer now");
}

#[test]
fn a_link_with_other_words_on_it_says_where_it_goes() {
    let link = |uri: &str, words: &str| format!("\x1b]8;;{uri}\x07{words}\x1b]8;;\x07 after");
    let (mut rt, _sent) = with_output(&link("https://evil.example/x", "https://good.example"));
    assert_eq!(hover(&mut rt, 3, 0).as_deref(), Some("https://evil.example/x"));
    assert_eq!(rt.state.terminal_link().unwrap().cells, [(0, 0, 19)]);
    assert_eq!(hover(&mut rt, 23, 0), None);

    let (mut rt, _sent) = with_output(&link("file://mac.local/work/a/src/main.rs", "main"));
    assert_eq!(hover(&mut rt, 1, 0).as_deref(), Some("/work/a/src/main.rs"));

    // Nothing else is opened, whatever it is called.
    for uri in ["javascript:alert(1)", "vscode://x/src/main.rs", "/bin/sh"] {
        let (mut rt, _sent) = with_output(&link(uri, "words"));
        assert_eq!(hover(&mut rt, 1, 0), None, "{uri}");
    }
}

#[test]
fn paths_are_seen_from_the_folder_the_shell_is_in() {
    let (mut rt, _sent) = with_output("\x1b]7;file://host/work/a/src\x07main.rs:3 ../Cargo.toml:1 b/src/x.rs");
    assert_eq!(hover(&mut rt, 2, 0).as_deref(), Some("src/main.rs:3"));
    assert_eq!(hover(&mut rt, 14, 0).as_deref(), Some("Cargo.toml:1"));

    let (mut rt, _sent) = with_output("+++ b/src/main.rs");
    assert_eq!(hover(&mut rt, 6, 0).as_deref(), Some("src/main.rs"), "Git's own prefix");
}

#[test]
fn a_terminal_in_the_right_panel_keeps_the_keyboard_when_the_panel_moves() {
    let (mut rt, _sent) = with_output("$ ");
    rt.update(|s, tx| {
        s.open_right_panel_terminal();
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    click(&mut rt, "ghostty-terminal-surface");
    for size in [(1000.0, 700.0), (1500.0, 1000.0)] {
        rt.set_viewport(size, 2.0);
        settle(&mut rt);
        assert_eq!(rt.presented_focus_key(), Some("ghostty-terminal-surface"), "{size:?}");
        assert!(rt.state.is_terminal_focused());
    }
    // Leaving it by hand is another matter.
    click(&mut rt, "composer-input");
    assert!(rt.state.composer.focused && !rt.state.is_terminal_focused());
}

#![forbid(unsafe_code)]

//! Whatever belongs to a workspace, its files, Git state, terminal and diff, follows the open
//! thread and never shows up in another one.

use std::sync::mpsc::Receiver;

use super::harness::{
    self, click, command, commands, forget, info, runtime, says, settle, settle_frames, shows_text,
};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{
    GuestShareResult, ProjectContentMatch, VcsRef, VcsStatus, VcsWorkingTree, VcsWorkingFile,
};
use crate::storage::QuitConfirmationMode;

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";
const REPO_A: &str = "/work/a";
const REPO_B: &str = "/work/b";

/// A connected app on thread `A`, with a worktree for each of the two threads, and the commands
/// it puts on the wire.
fn live() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    for (id, cwd) in [(A, REPO_A), (B, REPO_B)] {
        let thread = state.threads.iter_mut().find(|t| t.id == id).unwrap();
        thread.worktree_path = Some(cwd.into());
    }
    state.select_thread(B.to_owned());
    state.select_thread(A.to_owned());
    forget(&sent);
    (state, sent)
}

fn loads_file(state: &mut AppState, cwd: &str, path: &str, contents: &str) {
    state.apply_event(ClientEvent::ProjectFileLoaded {
        cwd: cwd.to_owned(),
        relative_path: path.to_owned(),
        contents: contents.to_owned(),
        truncated: false,
        read_only: false,
    });
}

fn repo(files: &[&str]) -> VcsStatus {
    VcsStatus {
        is_repo: true,
        ref_name: Some("main".to_owned()),
        has_working_tree_changes: !files.is_empty(),
        working_tree: VcsWorkingTree {
            files: files
                .iter()
                .map(|path| VcsWorkingFile {
                    path: (*path).to_owned(),
                    ..VcsWorkingFile::default()
                })
                .collect(),
            ..VcsWorkingTree::default()
        },
        ..VcsStatus::default()
    }
}

fn status_loads(state: &mut AppState, cwd: &str, status: VcsStatus) {
    state.apply_event(ClientEvent::VcsStatusLoaded {
        cwd: cwd.to_owned(),
        status: Box::new(status),
    });
}

fn patch(paths: &[&str]) -> String {
    paths
        .iter()
        .map(|p| {
            format!(
                "diff --git a/{p} b/{p}\n--- a/{p}\n+++ b/{p}\n@@ -1,1 +1,60 @@\n-old\n{}",
                "+new\n".repeat(60)
            )
        })
        .collect()
}

fn diff_paths(state: &AppState) -> Vec<String> {
    state.diff_state.files().iter().map(|f| f.path().to_owned()).collect()
}

/// The threads whose diff was asked for.
fn diffs_asked(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LoadThreadDiff { thread_id, .. } => Some(thread_id),
            _ => None,
        })
        .collect()
}

/// The threads whose terminal was attached to.
fn attached(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::TerminalAttach(terminal) => Some(terminal.thread_id),
            _ => None,
        })
        .collect()
}

fn typed(sent: &Receiver<ClientCommand>) -> Vec<(String, String)> {
    commands(sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::TerminalWrite { thread_id, data, .. } => Some((thread_id, data)),
            _ => None,
        })
        .collect()
}

fn terminal_runs(state: &mut AppState, thread_id: &str, history: &str) {
    state.apply_event(ClientEvent::TerminalSnapshot {
        cwd: if thread_id == A { REPO_A } else { REPO_B }.to_owned(),
        thread_id: thread_id.to_owned(),
        terminal_id: "term-1".to_owned(),
        history: history.to_owned(),
        status: "running".to_owned(),
    });
}

fn terminal_status(state: &mut AppState, thread_id: &str, status: &str) {
    state.apply_event(ClientEvent::TerminalStatus {
        thread_id: thread_id.to_owned(),
        terminal_id: "term-1".to_owned(),
        status: status.to_owned(),
    });
}

fn screen(state: &AppState) -> String {
    let rows = &state.terminal_vt.snapshot().rows_data;
    let lines = rows.iter().map(|r| r.text_runs.iter().map(|t| t.text.as_str()).collect());
    lines.collect::<Vec<String>>().join("\n")
}

fn ws_drops_and_returns(state: &mut AppState) {
    state.apply_event(ClientEvent::WsStatus(false));
    state.apply_event(ClientEvent::WsStatus(true));
}

// Appearance

#[test]
fn a_light_mac_gets_the_light_look_everywhere() {
    let state = AppState::new_with_fixtures();
    assert_eq!(state.theme_override, None);
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(false, 1.0));
    rt.poll = Some(crate::poll);
    settle(&mut rt);
    assert!(!rt.state.is_dark_theme());
    let light = rt.state.terminal_vt.snapshot().default_bg;
    assert!(light.luminance() > 0.5, "the terminal is light too: {light:?}");

    rt.set_system_dark(true);
    settle(&mut rt);
    assert!(rt.state.is_dark_theme(), "it follows the system while the app runs");
    assert!(rt.state.terminal_vt.snapshot().default_bg.luminance() < 0.5);

    rt.state.theme_override = Some(false);
    settle(&mut rt);
    assert!(!rt.state.is_dark_theme(), "a theme picked in the app comes first");
    assert!(rt.state.terminal_vt.snapshot().default_bg.luminance() > 0.5);
}

// Files

#[test]
fn a_file_and_its_edit_stay_in_their_own_workspace() {
    let (mut state, sent) = live();
    state.open_right_panel_files();
    state.open_workspace_file("src/lib.rs".to_owned());
    loads_file(&mut state, REPO_A, "src/lib.rs", "a\n");
    assert_eq!(state.selected_file_contents.as_ref(), "a\n");
    state.start_editing_file();
    state.file_editor = TextEdit::new("edited in a\n");
    state.file_dirty = true;
    forget(&sent);

    state.select_thread(B.to_owned());
    assert_eq!(state.selected_file, None);
    assert!(!state.file_editing);
    assert_eq!(state.unsaved_file_count(), 1, "the edit waits");
    loads_file(&mut state, REPO_A, "src/lib.rs", "late\n");
    assert!(state.selected_file_contents.is_empty(), "a late read of the other workspace");

    // The same path here is another file, which has to be read.
    state.open_workspace_file("src/lib.rs".to_owned());
    assert!(sent.try_iter().any(|cmd| matches!(
        cmd,
        ClientCommand::ReadProjectFile { cwd, relative_path }
            if cwd == REPO_B && relative_path == "src/lib.rs"
    )));
    loads_file(&mut state, REPO_B, "src/lib.rs", "b\n");
    assert_eq!(state.selected_file_contents.as_ref(), "b\n");
    assert!(!state.file_editing);

    state.select_thread(A.to_owned());
    assert_eq!(state.selected_file.as_deref(), Some("src/lib.rs"), "the file opens again");
    loads_file(&mut state, REPO_A, "src/lib.rs", "a\n");
    assert!(state.file_editing);
    assert_eq!(state.file_editor.text, "edited in a\n");
}

#[test]
fn search_matches_of_another_workspace_do_not_show() {
    let (mut state, _sent) = live();
    state.open_right_panel_files();
    state.file_search_query = TextEdit::new("needle");
    state.run_file_search();
    let found = |cwd: &str| ClientEvent::ProjectSearchLoaded {
        cwd: cwd.to_owned(),
        query: "needle".to_owned(),
        matches: vec![ProjectContentMatch::default()],
    };
    state.apply_event(found(REPO_A));
    assert_eq!(state.file_search_matches.len(), 1);
    state.select_thread(B.to_owned());
    assert!(state.file_search_matches.is_empty());
    state.apply_event(found(REPO_A));
    assert!(state.file_search_matches.is_empty(), "the answer came after the thread was left");
    state.apply_event(found(REPO_B));
    assert_eq!(state.file_search_matches.len(), 1);
}

#[test]
fn an_edit_cannot_be_discarded_while_it_saves_and_quitting_asks() {
    let (mut state, _sent) = live();
    state.persisted.quit_confirmation_mode = QuitConfirmationMode::Direct;
    state.open_right_panel_files();
    state.open_workspace_file("a.rs".to_owned());
    loads_file(&mut state, REPO_A, "a.rs", "a\n");
    assert_eq!(state.quit_mode(), QuitConfirmationMode::Direct);
    state.start_editing_file();
    state.file_editor = TextEdit::new("edited\n");
    state.file_dirty = true;
    assert_eq!(state.quit_mode(), QuitConfirmationMode::DoubleClick);
    state.save_editing_file();
    assert!(state.file_edit.saving);
    state.discard_file_edits();
    assert!(state.file_editing);
    assert_eq!(state.file_editor.text, "edited\n");
}

// Git

#[test]
fn git_state_is_unknown_until_the_server_says() {
    let (mut state, sent) = live();
    status_loads(&mut state, REPO_A, repo(&["a.rs"]));
    state.vcs_refs = vec![VcsRef { name: "main".to_owned(), ..VcsRef::default() }];
    state.select_thread(B.to_owned());
    assert!(state.vcs_status.is_none() && state.vcs_refs.is_empty());
    let asked = commands(&sent);
    assert!(asked.iter().any(
        |cmd| matches!(cmd, ClientCommand::RefreshVcsStatus { cwd } if cwd == REPO_B)
    ));
    assert!(asked.iter().any(
        |cmd| matches!(cmd, ClientCommand::WatchRepo { cwd: Some(cwd) } if cwd == REPO_B)
    ));
    status_loads(&mut state, REPO_A, repo(&[]));
    assert!(state.vcs_status.is_none(), "that was the other repository");

    state.open_right_panel_details();
    let mut rt = runtime(state);
    assert!(rt.find("git-loading").is_some());
    assert!(!shows_text(&rt, "Clean"));
    rt.update(|s, _| status_loads(s, REPO_B, VcsStatus::default()));
    settle(&mut rt);
    assert!(rt.find("git-no-repo").is_some());
    assert!(!rt.state.can_change_repo());
    rt.update(|s, _| status_loads(s, REPO_B, repo(&[])));
    settle(&mut rt);
    assert!(shows_text(&rt, "Clean"));
    assert!(rt.state.can_change_repo());
}

#[test]
fn every_way_to_another_workspace_resets_git() {
    let (mut state, _sent) = live();
    status_loads(&mut state, REPO_A, repo(&[]));
    state.start_new_draft_thread();
    assert!(state.vcs_status.is_none(), "⌘N");

    state.select_thread(A.to_owned());
    status_loads(&mut state, REPO_A, repo(&[]));
    state.apply_event(ClientEvent::ThreadRemoved(A.to_owned()));
    assert_ne!(state.selected_thread.as_deref(), Some(A));
    assert!(state.vcs_status.is_none(), "the open thread was deleted elsewhere");
}

#[test]
fn a_commit_runs_once_and_keeps_its_message_until_it_worked() {
    let (mut state, sent) = live();
    let commits = |sent: &Receiver<ClientCommand>| {
        sent.try_iter()
            .filter(|cmd| matches!(cmd, ClientCommand::RunGitStackedAction { .. }))
            .count()
    };
    state.commit_message = TextEdit::new("Fix it");
    state.run_git_action(GitAction::Commit);
    assert_eq!(commits(&sent), 0, "the state of the repository is not known yet");

    status_loads(&mut state, REPO_A, repo(&["a.rs"]));
    state.run_git_action(GitAction::Commit);
    state.run_git_action(GitAction::Commit);
    assert_eq!(commits(&sent), 1, "a second press does nothing");
    assert_eq!(state.commit_message.text, "Fix it");

    let finished = |result: Result<&str, &str>| ClientEvent::VcsActionFinished {
        cwd: REPO_A.to_owned(),
        result: result.map(str::to_owned).map_err(str::to_owned),
    };
    state.apply_event(finished(Err("hook failed")));
    assert_eq!(state.commit_message.text, "Fix it", "a failed commit keeps its message");
    assert!(state.error_banner.is_some());
    state.run_git_action(GitAction::Commit);
    assert_eq!(commits(&sent), 1, "and can be tried again");

    // It ends while another repository is open, whose message is its own.
    state.select_thread(B.to_owned());
    assert_eq!(state.commit_message.text, "");
    state.commit_message = TextEdit::new("For b");
    state.apply_event(finished(Ok("Committed")));
    assert_eq!(state.commit_message.text, "For b");
    state.select_thread(A.to_owned());
    assert_eq!(state.commit_message.text, "");
    state.select_thread(B.to_owned());
    assert_eq!(state.commit_message.text, "For b");
}

#[test]
fn enter_in_a_git_field_needs_the_same_permission_as_its_button() {
    let (mut state, sent) = live();
    status_loads(&mut state, REPO_A, repo(&["a.rs"]));
    state.auth_session.authenticated = true;
    state.auth_session.permissions = None;
    state.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
    assert!(!state.can("source-control:write"));
    state.commit_message = TextEdit::new("Fix it");
    state.new_branch_name = TextEdit::new("topic");
    state.run_git_action(GitAction::Commit);
    state.create_vcs_branch();
    assert!(commands(&sent).is_empty());
}

#[test]
fn a_guest_link_shows_only_in_the_thread_it_opens() {
    let (mut state, _sent) = live();
    state.apply_event(ClientEvent::GuestShareCreated {
        thread_id: B.to_owned(),
        result: Ok(GuestShareResult { url: "https://guest/b".to_owned() }),
    });
    assert_eq!(state.guest_share_url(B), Some("https://guest/b"));
    state.open_right_panel_details();
    let mut rt = runtime(state);
    assert!(!says(&rt, "https://guest/b"));
    rt.update(|s, _| {
        s.select_thread(B.to_owned());
        s.open_right_panel_details();
    });
    settle(&mut rt);
    assert!(says(&rt, "https://guest/b"));
}

#[test]
fn a_changed_file_opens_its_own_diff() {
    let (mut state, _sent) = live();
    status_loads(&mut state, REPO_A, repo(&["one.rs", "two.rs", "three.rs"]));
    state.open_right_panel_details();
    let mut rt = runtime(state);
    click(&mut rt, "changed-file-2");
    assert!(rt.state.is_diff_visible());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadDiffLoaded {
            thread_id: A.to_owned(),
            diff: patch(&["one.rs", "two.rs", "three.rs"]),
        });
    });
    settle_frames(&mut rt, 90);
    let at = Some(rt.state.diff_state.visible_file());
    assert_eq!(at, rt.state.diff_state.file_index("three.rs"), "the diff is at that file");
}

// New threads

#[test]
fn a_draft_drops_the_base_branch_of_the_project_it_leaves() {
    let (mut state, sent) = live();
    let other = state.projects.iter().map(|p| p.id.clone()).nth(1).unwrap();
    let first = state.projects[0].id.clone();
    state.new_thread_worktree = true;
    state.start_new_draft_thread_for_project(Some(first), false);
    let draft = state.selected_thread.clone().unwrap();
    assert!(!state.draft_thread_base_ref.contains_key(&draft), "nobody has picked one");
    let cwd = state.active_workspace_cwd().unwrap();
    state.apply_event(ClientEvent::VcsRefsLoaded {
        cwd,
        refs: vec![VcsRef {
            name: "release/1".to_owned(),
            is_default: true,
            ..VcsRef::default()
        }],
    });
    let base = |s: &AppState| {
        let project = s.active_thread().unwrap().project_id.clone();
        s.resolve_worktree_base_ref(&project, s.selected_thread.as_deref(), None)
    };
    assert_eq!(base(&state), "release/1");
    state.draft_thread_base_ref.insert(draft.clone(), "picked".to_owned());
    assert_eq!(base(&state), "picked");
    forget(&sent);

    state.set_draft_thread_project(Some(other));
    assert!(state.vcs_refs.is_empty());
    assert!(!state.draft_thread_base_ref.contains_key(&draft));
    assert_eq!(base(&state), "main");
    let now = state.active_workspace_cwd().unwrap();
    assert!(
        sent.try_iter().any(|cmd| matches!(cmd, ClientCommand::ListVcsRefs { cwd } if cwd == now)),
        "the branches of the new project are asked for"
    );
}

// Side chats

#[test]
fn a_closed_side_chat_keeps_its_draft_and_reopens_only_where_it_was() {
    let (mut state, _sent) = live();
    let mut side = state.thread_by_id(A).unwrap().clone();
    side.id = "side-1".to_owned();
    state.threads.push(side);
    state.open_right_panel_side_chat(A, "side-1".to_owned(), "Side".to_owned(), true);
    *state.side_chat_composer_mut("side-1") = TextEdit::new("half a question");
    state.right_panel_close_surface("side-chat:side-1");
    assert_eq!(state.side_chat_composer_mut("side-1").text, "half a question");

    state.select_thread(B.to_owned());
    assert!(!state.reopen_last_closed_right_panel_surface(), "it was closed in another thread");
    state.select_thread(A.to_owned());
    assert!(state.reopen_last_closed_right_panel_surface());
    assert_eq!(state.active_right_panel_side_chat_id(), Some("side-1"));

    state.right_panel_close_surface("side-chat:side-1");
    state.apply_event(ClientEvent::ThreadRemoved("side-1".to_owned()));
    assert!(!state.reopen_last_closed_right_panel_surface(), "a deleted chat cannot come back");
    assert_eq!(state.side_chat_composer_mut("side-1").text, "");
}

#[test]
fn deleting_or_removing_last_right_panel_side_chat_or_subagent_closes_panel() {
    let (mut state, _sent) = live();
    let mut side = state.thread_by_id(A).unwrap().clone();
    side.id = "side-only".to_owned();
    state.threads.push(side);
    state.select_thread(A.to_owned());
    state.open_right_panel_side_chat(A, "side-only".to_owned(), "Side".to_owned(), true);
    assert!(state.is_right_panel_open());

    // Deleting the last side chat must close the right panel instead of leaving it empty.
    state.delete_side_chat("side-only");
    assert!(
        !state.is_right_panel_open() && !state.inspector.is_open(),
        "deleting the last side chat must close the right panel"
    );

    // Remote removal of the last open subagent tab must also close the right panel.
    state.open_right_panel_subagent(
        A,
        "sub-only".to_owned(),
        "Research".to_owned(),
        Some("claude".to_owned()),
    );
    assert!(state.is_right_panel_open());
    state.apply_event(ClientEvent::ThreadRemoved("sub-only".to_owned()));
    assert!(
        !state.is_right_panel_open() && !state.inspector.is_open(),
        "removing the last subagent tab must close the right panel"
    );
}

// Terminal

#[test]
fn the_terminal_follows_the_open_thread() {
    let (mut state, sent) = live();
    state.toggle_terminal();
    assert_eq!(attached(&sent), [A]);
    terminal_runs(&mut state, A, "in a$ ");
    assert!(screen(&state).contains("in a$"));

    state.select_thread(B.to_owned());
    assert_eq!(attached(&sent), [B]);
    assert!(!screen(&state).contains("in a$"));
    state.apply_event(ClientEvent::TerminalOutput {
        thread_id: A.to_owned(),
        terminal_id: "term-1".to_owned(),
        data: "still going in a".to_owned(),
    });
    terminal_status(&mut state, A, "exited (1)");
    assert!(!screen(&state).contains("still going"));
    assert!(!state.terminal_has_ended());
    terminal_runs(&mut state, B, "in b$ ");
    state.terminal_handle_paste("ls");
    assert_eq!(typed(&sent), [(B.to_owned(), "ls".to_owned())]);

    // A draft has a terminal of its own.
    state.start_new_draft_thread();
    let draft = state.selected_thread.clone().unwrap();
    assert_eq!(attached(&sent), [draft.as_str()]);
    assert!(!screen(&state).contains("in b$"));
    terminal_runs(&mut state, &draft, "new$ ");
    state.terminal_handle_paste("pwd");
    assert_eq!(typed(&sent), [(draft, "pwd".to_owned())]);
}

#[test]
fn the_terminal_attaches_again_after_the_connection_drops() {
    let (mut state, sent) = live();
    ws_drops_and_returns(&mut state);
    assert!(attached(&sent).is_empty(), "no terminal is on screen");
    state.toggle_terminal();
    terminal_runs(&mut state, A, "$ ");
    forget(&sent);
    ws_drops_and_returns(&mut state);
    assert_eq!(attached(&sent), [A]);
}

#[test]
fn a_shell_that_exited_says_so_and_restarts_from_either_place() {
    for in_panel in [false, true] {
        let (mut state, sent) = live();
        if in_panel {
            state.open_right_panel_terminal();
        } else {
            state.toggle_terminal();
        }
        terminal_runs(&mut state, A, "$ ");
        let mut rt = runtime(state);
        assert!(rt.find("terminal-restart").is_none());
        rt.update(|s, _| terminal_status(s, A, "exited (1)"));
        settle(&mut rt);
        assert!(shows_text(&rt, "Exited (1)"));
        forget(&sent);
        rt.update(|s, _| {
            s.terminal_handle_paste("ls");
            s.load_visible_workspace();
        });
        assert!(typed(&sent).is_empty(), "nobody is there to read it");
        assert!(attached(&sent).is_empty(), "it does not start again by itself");
        click(&mut rt, "terminal-restart");
        assert_eq!(attached(&sent), [A]);
        rt.update(|s, _| terminal_runs(s, A, "$ "));
        settle(&mut rt);
        assert!(rt.find("terminal-restart").is_none());
    }
}

#[test]
fn the_terminal_is_in_one_place_and_command_w_closes_it_there() {
    let (mut state, _sent) = live();
    state.toggle_terminal();
    terminal_runs(&mut state, A, "$ ");
    let mut rt = runtime(state);
    let surfaces = |rt: &Runtime<AppState>| {
        rt.elements()
            .iter()
            .filter(|e| !e.exiting && e.key.as_deref() == Some("ghostty-terminal-surface"))
            .count()
    };
    assert_eq!(rt.state.terminal_host(), Some(TerminalHost::Drawer));
    assert_eq!(surfaces(&rt), 1);
    rt.update(|s, _| s.open_right_panel_terminal());
    settle(&mut rt);
    assert_eq!(rt.state.terminal_host(), Some(TerminalHost::RightPanel));
    assert_eq!(surfaces(&rt), 1);

    rt.update(|s, _| s.run_command_in_terminal(A, REPO_A, "ls"));
    settle(&mut rt);
    assert_eq!(rt.state.terminal_host(), Some(TerminalHost::RightPanel), "it runs where it is");
    assert!(rt.state.is_terminal_focused());
    // Without a server summary confirming idle, ⌘W asks before ending the shell.
    command(&mut rt, 'w', false);
    assert!(rt.state.is_confirming_end_terminal());
    click(&mut rt, "terminal-end-confirm");
    assert_eq!(rt.state.terminal_host(), None);
    assert!(rt.state.selected_thread.is_some());

    // Once the server reports the drawer shell idle, ⌘W closes it immediately.
    rt.update(|s, _| {
        s.toggle_terminal();
        s.apply_event(ClientEvent::TerminalsListed(vec![
            crate::protocol::TerminalListNews::All(vec![crate::protocol::TerminalSummary {
                thread_id: A.to_owned(),
                terminal_id: "term-1".to_owned(),
                label: "Terminal 1".to_owned(),
                cwd: REPO_A.to_owned(),
                status: "running".to_owned(),
                has_running_subprocess: false,
            }]),
        ]));
    });
    settle(&mut rt);
    assert!(rt.state.is_terminal_focused());
    command(&mut rt, 'w', false);
    assert_eq!(rt.state.terminal_host(), None);
}

#[test]
fn dragging_over_the_terminal_selects_text_to_copy() {
    let (mut state, sent) = live();
    state.toggle_terminal();
    let mut rt = runtime(state);
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.update(|s, _| terminal_runs(s, A, "hello world\r\nsecond line"));
    settle(&mut rt);
    forget(&sent);
    let [left, top, ..] = info(&rt, "ghostty-terminal-surface").rect;
    let (cell_w, cell_h) = (rt.state.terminal_cell_w, rt.state.terminal_cell_h);
    let cell = |col: f32, row: f32| {
        (
            left + crate::ui::terminal::TERM_PAD_X + (col + 0.5) * cell_w,
            top + crate::ui::terminal::TERM_PAD_Y + (row + 0.5) * cell_h,
        )
    };
    let (x, y) = cell(6.0, 0.0);
    rt.pointer_down(x, y);
    let (x, y) = cell(5.0, 1.0);
    rt.pointer_move(x, y);
    settle(&mut rt);
    rt.pointer_up(x, y);
    settle(&mut rt);
    let selected: Vec<_> =
        rt.state.terminal_vt.snapshot().rows_data.iter().map(|r| r.selected).collect();
    assert!(selected[0].is_some() && selected[1] == Some((0, 5)), "{:?}", &selected[..2]);

    command(&mut rt, 'c', false);
    assert_eq!(clipboard.content().unwrap().text(), "world\nsecond");
    assert!(typed(&sent).is_empty(), "copying types nothing");
}

#[test]
fn pasting_reaches_the_focused_terminal_in_drawer_and_maximized_panel() {
    let (mut state, sent) = live();
    state.toggle_terminal();
    let mut rt = runtime(state);
    rt.update(|s, _| terminal_runs(s, A, "\x1b[?2004h$ "));
    settle(&mut rt);
    forget(&sent);
    assert!(rt.state.is_terminal_focused());

    // Plain clipboard paste goes straight to the terminal (bracketed) and never into composer.
    rt.paste("echo hello");
    settle(&mut rt);
    assert_eq!(typed(&sent), [(A.to_owned(), "\x1b[200~echo hello\x1b[201~".to_owned())]);
    assert!(rt.state.composer.text.is_empty());

    // Pasting file paths quotes paths with spaces for the shell and doesn't attach to composer.
    rt.paste_content(rune::ClipboardContent::new("").with_files([
        std::path::PathBuf::from("/tmp/plain.txt"),
        std::path::PathBuf::from("/tmp/my file's.rs"),
    ]));
    settle(&mut rt);
    assert_eq!(
        typed(&sent),
        [(
            A.to_owned(),
            "\x1b[200~/tmp/plain.txt '/tmp/my file'\\''s.rs'\x1b[201~".to_owned()
        )]
    );
    assert!(rt.state.composer_attachments.is_empty());

    // Pasting also works when the terminal is in a maximized right panel (composer off-screen).
    rt.update(|s, _| {
        s.open_right_panel_terminal();
        s.toggle_right_panel_maximized();
    });
    settle(&mut rt);
    rt.update(|s, _| terminal_runs(s, A, "\x1b[?2004h$ "));
    settle(&mut rt);
    forget(&sent);
    assert!(rt.state.is_terminal_focused());
    assert!(!rt.state.is_chat_composer_on_screen());

    rt.paste("git status");
    settle(&mut rt);
    assert_eq!(typed(&sent), [(A.to_owned(), "\x1b[200~git status\x1b[201~".to_owned())]);
}

#[test]
fn consecutive_terminal_output_events_coalesce_per_terminal() {
    let coalesced = super::coalesce_client_events(vec![
        ClientEvent::TerminalOutput {
            thread_id: A.to_owned(),
            terminal_id: "term-1".to_owned(),
            data: "hello ".to_owned(),
        },
        ClientEvent::TerminalOutput {
            thread_id: A.to_owned(),
            terminal_id: "term-1".to_owned(),
            data: "world\r\n".to_owned(),
        },
        ClientEvent::TerminalOutput {
            thread_id: B.to_owned(),
            terminal_id: "term-1".to_owned(),
            data: "other".to_owned(),
        },
    ]);
    assert_eq!(coalesced.len(), 2);
    assert!(matches!(
        &coalesced[0],
        ClientEvent::TerminalOutput { thread_id, data, .. }
            if thread_id == A && data == "hello world\r\n"
    ));
}

// Diff

#[test]
fn the_diff_on_screen_follows_the_run() {
    let (mut state, sent) = live();
    state.open_right_panel_diff();
    assert_eq!(diffs_asked(&sent), [A]);
    assert!(matches!(state.diff_load, DiffLoad::Loading { .. }));
    state.apply_event(ClientEvent::ThreadDiffLoaded {
        thread_id: A.to_owned(),
        diff: patch(&["a.rs"]),
    });
    assert_eq!(diff_paths(&state), ["a.rs"]);
    assert_eq!(state.diff_load, DiffLoad::Settled);

    let patched = |status: &str| ClientEvent::ThreadPatched {
        thread_id: A.to_owned(),
        patch: serde_json::json!({ "status": status }),
    };
    state.optimistic_running_threads.clear();
    state.apply_event(patched("running"));
    forget(&sent);
    state.apply_event(patched("idle"));
    assert_eq!(diffs_asked(&sent), [A], "the run may have changed files at its end");

    state.apply_event(ClientEvent::ThreadDiffLoaded {
        thread_id: A.to_owned(),
        diff: String::new(),
    });
    assert!(diff_paths(&state).is_empty(), "everything was committed or undone");

    // Hidden, it is not worth asking for.
    state.close_right_panel();
    state.apply_event(patched("running"));
    forget(&sent);
    state.apply_event(patched("idle"));
    assert!(diffs_asked(&sent).is_empty());
}

#[test]
fn a_diff_says_when_it_loads_and_when_it_failed() {
    let (mut state, sent) = live();
    state.thread_diffs.clear();
    state.timelines.insert(A.to_owned(), Vec::new());
    state.open_right_panel_diff();
    let mut rt = runtime(state);
    assert!(shows_text(&rt, "Loading changes…"));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadDiffFailed {
            thread_id: A.to_owned(),
            error: "git is not installed".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(shows_text(&rt, "git is not installed"));
    forget(&sent);
    click(&mut rt, "diff-retry");
    assert_eq!(diffs_asked(&sent), [A]);
    assert!(shows_text(&rt, "Loading changes…"));
}

#[test]
fn terminal_commands_check_their_owner_folder_and_permission_again_on_attach() {
    let (mut state, sent) = live();
    state.run_command_in_terminal(B, REPO_B, "other");
    state.run_command_in_terminal(A, REPO_B, "wrong path");
    assert!(state.terminal_host().is_none());

    state.run_command_in_terminal(A, REPO_A, "pending");
    assert!(state.pending_terminal_command.is_some());
    state.select_thread(B.into());
    terminal_runs(&mut state, A, "");
    terminal_runs(&mut state, B, "");
    assert!(typed(&sent).is_empty());
    state.run_command_in_terminal(A, REPO_A, "stale button");
    assert!(typed(&sent).is_empty());
    state.select_thread(A.into());
    state.run_command_in_terminal(A, REPO_A, "pending");
    state.apply_event(ClientEvent::TerminalSnapshot {
        cwd: REPO_B.into(),
        thread_id: A.into(),
        terminal_id: "term-1".into(),
        history: String::new(),
        status: "running".into(),
    });
    assert!(typed(&sent).is_empty());
    assert!(state.terminal_command_cwd(A).is_none());
    assert!(state.pending_terminal_command.is_none());

    state.restart_terminal();
    state.run_command_in_terminal(A, REPO_A, "pending");
    state.auth_session.authenticated = true;
    state.auth_session.permissions = None;
    state.auth_session.scopes = Some(vec!["orchestration:operate".into()]);
    terminal_runs(&mut state, A, "");
    assert!(typed(&sent).is_empty());
    state.auth_session.scopes = Some(vec!["terminal:operate".into()]);
    state.run_command_in_terminal(A, REPO_A, "  ls  ");
    assert_eq!(typed(&sent), [(A.to_owned(), "ls\r".into())]);
    state.restart_terminal();
    state.run_command_in_terminal(A, REPO_A, "pwd");
    terminal_runs(&mut state, A, "");
    terminal_runs(&mut state, A, "");
    assert_eq!(typed(&sent), [(A.to_owned(), "pwd\r".into())]);
}

#[test]
fn a_popout_keeps_copy_but_only_offers_run_for_its_selected_terminal_workspace() {
    let (mut state, _sent) = live();
    state.timelines.insert(
        B.into(),
        vec![TimelineItem::AssistantMessage {
            id: "shell".into(),
            message_id: "msg-shell".into(),
            text: "```sh\npwd\n```".into(),
            streaming: false,
            timestamp: String::new(),
            meta: None,
        }],
    );
    let mut rt = Runtime::new(
        state,
        crate::ui::popout::popout_thread_view,
        (760.0, 720.0),
        Env::new(true, 1.0),
    );
    rt.set_window_key(Some(&crate::ui::popout::popout_window_key(B)));
    settle(&mut rt);
    assert!(rt.find("cb-copy/shell:f0").is_some());
    assert!(rt.find("cb-run/shell:f0").is_none());
    rt.update(|s, _| {
        s.select_thread(B.into());
        s.auth_session.authenticated = true;
        s.auth_session.permissions = None;
        s.auth_session.scopes = Some(vec!["orchestration:operate".into()]);
    });
    settle(&mut rt);
    assert!(rt.find("cb-run/shell:f0").is_none());
    rt.update(|s, _| s.auth_session.scopes = Some(vec!["terminal:operate".into()]));
    settle(&mut rt);
    assert!(rt.find("cb-run/shell:f0").is_some());
}

#[test]
fn worktree_launch_does_not_leak_root_checkout_branch_and_tracks_rename_and_default_cache() {
    let (mut state, sent) = live();
    let project_id = state.projects[0].id.clone();
    let project_root = state.projects[0].workspace_root.clone();
    let other_project_id = state.projects[1].id.clone();
    let other_root = state.projects[1].workspace_root.clone();
    state.new_thread_worktree = true;

    // 1. Start a new worktree draft on project 0 whose local root checkout sits on a feature branch.
    state.start_new_draft_thread_for_project(Some(project_id.clone()), false);
    let draft_id = state.selected_thread.clone().expect("draft selected");
    assert_eq!(state.active_workspace_cwd().as_deref(), Some(project_root.as_str()));

    state.apply_event(ClientEvent::VcsRefsLoaded {
        cwd: project_root.clone(),
        refs: vec![
            VcsRef {
                name: "main".to_owned(),
                is_default: true,
                ..VcsRef::default()
            },
            VcsRef {
                name: "fix/dynamic-cache-snapshot".to_owned(),
                current: true,
                ..VcsRef::default()
            },
        ],
    });
    state.apply_event(ClientEvent::VcsStatusLoaded {
        cwd: project_root.clone(),
        status: Box::new(VcsStatus {
            is_repo: true,
            ref_name: Some("fix/dynamic-cache-snapshot".to_owned()),
            branch_changes: Some(crate::protocol::VcsBranchChanges {
                base_ref: Some("origin/main".to_owned()),
                insertions: 655,
                deletions: 232,
            }),
            ..VcsStatus::default()
        }),
    });
    assert_eq!(
        state.resolve_worktree_base_ref(&project_id, Some(&draft_id), None),
        "main"
    );

    // 2. Submitting the draft must immediately detach from the root checkout so the Workspace Card
    //    never shows `fix/dynamic-cache-snapshot` or `+655 -232` while creating worktree.
    forget(&sent);
    state.composer = crate::composer_md::new_edit("check");
    assert!(state.submit_composer());
    assert!(state.is_active_thread_preparing_worktree());
    assert_eq!(state.active_workspace_cwd(), None);
    assert!(state.vcs_status.is_none());
    assert_eq!(state.preparing_worktree_branch_label(), "Creating from main…");
    assert_eq!(state.resolved_vcs_changes(), ("from main".to_owned(), 0, 0));

    // Even after `ThreadLaunched` clears `in_flight_launches` (~50ms before git finishes), the
    // preparing state must stay active until `worktree_path` arrives.
    state.apply_event(ClientEvent::ThreadLaunched(draft_id.clone()));
    assert!(state.is_active_thread_preparing_worktree());
    assert_eq!(state.active_workspace_cwd(), None);

    // 3. Render the workspace card while preparing and verify no root branch/diff leak.
    let mut rt = runtime(state);
    rt.state.thread_workspace_card_open = true;
    settle(&mut rt);
    assert!(shows_text(&rt, "Creating from main…"));
    assert!(shows_text(&rt, "Pending"));
    assert!(!shows_text(&rt, "fix/dynamic-cache-snapshot"));
    assert!(!shows_text(&rt, "+655"));

    // 4. Once `ThreadPatched` delivers the worktree path + temporary branch, active_workspace_cwd
    //    switches to the worktree and requests VCS status for it.
    forget(&sent);
    let wt_path = "/Users/test/.t3/worktrees/proj/t3-new".to_owned();
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: draft_id.clone(),
            patch: serde_json::json!({
                "branch": "t3/tmp-abc",
                "worktreePath": wt_path,
                "status": "running",
            }),
        });
    });
    settle(&mut rt);
    assert!(!rt.state.is_active_thread_preparing_worktree());
    assert_eq!(rt.state.active_workspace_cwd().as_deref(), Some(wt_path.as_str()));
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::RefreshVcsStatus { cwd } if cwd == &wt_path)),
        "attaching the new worktree must refresh VCS status for the worktree cwd"
    );

    // Populate VCS status with the temporary branch name, then deliver the server's branch rename
    // (`t3/tmp-abc` -> `t3/check`) with unchanged `worktreePath`: `vcs_status.ref_name` must update
    // immediately and trigger a fresh VCS refresh.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::VcsStatusLoaded {
            cwd: wt_path.clone(),
            status: Box::new(VcsStatus {
                is_repo: true,
                ref_name: Some("t3/tmp-abc".to_owned()),
                ..VcsStatus::default()
            }),
        });
    });
    forget(&sent);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: draft_id.clone(),
            patch: serde_json::json!({ "branch": "t3/check" }),
        });
    });
    settle(&mut rt);
    assert_eq!(
        rt.state
            .vcs_status
            .as_ref()
            .and_then(|st| st.ref_name.as_deref()),
        Some("t3/check"),
        "in-place worktree branch rename must update displayed branch immediately"
    );
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::RefreshVcsStatus { cwd } if cwd == &wt_path)),
        "in-place worktree branch rename must refresh VCS status"
    );

    // 5. Default branch cached from `VcsRefsLoaded` prevents falling back to `"HEAD"` even after
    //    switching away and launching before `vcs_refs` reloads.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::VcsRefsLoaded {
            cwd: other_root.clone(),
            refs: vec![
                VcsRef {
                    name: "develop".to_owned(),
                    is_default: true,
                    ..VcsRef::default()
                },
                VcsRef {
                    name: "feature/dirty".to_owned(),
                    current: true,
                    ..VcsRef::default()
                },
            ],
        });
        s.vcs_refs.clear();
        s.pull_requests.clear();
    });
    assert_eq!(
        rt.state.resolve_worktree_base_ref(&other_project_id, None, None),
        "develop",
        "cached project default branch must beat HEAD fallback before vcs_refs reloads"
    );
}

#[test]
fn new_draft_remembers_last_project_across_threads_and_honors_scope() {
    let (mut state, _sent) = live();
    let env_key = state.environment.environment_id.clone();
    let first = state.projects[0].id.clone();
    let second = state.projects[1].id.clone();
    state.scratch_workspace_root = Some("~/scratch".to_owned());

    // Picking `second` on a draft persists it as the last project for this environment.
    state.start_new_draft_thread();
    state.set_draft_thread_project(Some(second.clone()));
    assert_eq!(
        state
            .persisted
            .last_project_by_env
            .get(&env_key)
            .map(String::as_str),
        Some(second.as_str())
    );

    // Switching the draft to scratch does NOT erase the remembered project.
    state.set_draft_thread_project(None);
    let draft_id = state.selected_thread.clone().unwrap();
    assert!(state.is_draft_thread_no_project(&draft_id));
    assert_eq!(
        state
            .persisted
            .last_project_by_env
            .get(&env_key)
            .map(String::as_str),
        Some(second.as_str())
    );

    // Viewing an existing thread in `first` and pressing ⌘N still starts in `second`.
    state.select_thread(A.to_owned());
    assert_eq!(state.active_thread().unwrap().project_id, first);
    state.start_new_draft_thread();
    assert_eq!(state.active_thread().unwrap().project_id, second);

    // Hub `+ New work` shares the same remembered project.
    state.enter_master_new_work_mode();
    assert_eq!(
        state.master_new_work_project().map(|p| p.id),
        Some(second.clone())
    );

    // Explicit sidebar project scope overrides remembered project while active.
    state.select_thread(A.to_owned());
    state.set_scoped_project(Some(first.clone()));
    state.start_new_draft_thread();
    assert_eq!(state.active_thread().unwrap().project_id, first);
    state.select_thread(A.to_owned());
    state.set_scoped_project(None);
    state.start_new_draft_thread();
    assert_eq!(state.active_thread().unwrap().project_id, second);

    // Archiving the remembered project cleanly falls back to the active thread / first project.
    state.select_thread(A.to_owned());
    state
        .projects
        .iter_mut()
        .find(|p| p.id == second)
        .unwrap()
        .archived_at = Some("2026-12-31T00:00:00Z".to_owned());
    state.start_new_draft_thread();
    assert_eq!(state.active_thread().unwrap().project_id, first);
}

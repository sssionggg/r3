#![forbid(unsafe_code)]

//! Nothing is pushed to the default branch, and no file is committed, without the user having
//! seen it.

use std::sync::mpsc::Receiver;

use super::harness::{self, click, commands, forget, info, press, runtime, says, settle, shows};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{VcsStatus, VcsWorkingFile, VcsWorkingTree};

const REPO: &str = "/work/a";
const DIALOG: &str = "confirm-commit-dialog";

/// A connected app whose open thread works in [`REPO`], on `branch` with `files` changed.
fn on(branch: Option<&str>, files: &[&str]) -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    let id = state.selected_thread.clone().unwrap();
    state.thread_by_id_mut(&id).unwrap().worktree_path = Some(REPO.into());
    state.sync_active_workspace();
    status_is(&mut state, branch, files);
    forget(&sent);
    (state, sent)
}

fn status_is(state: &mut AppState, branch: Option<&str>, files: &[&str]) {
    let files: Vec<_> = files
        .iter()
        .map(|path| VcsWorkingFile { path: (*path).to_owned(), ..VcsWorkingFile::default() })
        .collect();
    let status = VcsStatus {
        is_repo: true,
        ref_name: branch.map(str::to_owned),
        is_default_ref: Some(branch == Some("main")),
        has_working_tree_changes: !files.is_empty(),
        working_tree: VcsWorkingTree { files, ..VcsWorkingTree::default() },
        ahead_count: 2,
        ..VcsStatus::default()
    };
    state.apply_event(ClientEvent::VcsStatusLoaded {
        cwd: REPO.to_owned(),
        status: Box::new(status),
    });
}

#[derive(Debug, PartialEq)]
struct Sent {
    action: String,
    message: Option<String>,
    branch: Option<String>,
    new_branch: bool,
    files: Option<Vec<String>>,
}

fn sent_actions(sent: &Receiver<ClientCommand>) -> Vec<Sent> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::RunGitStackedAction {
                action,
                commit_message: message,
                expected_branch: branch,
                new_branch,
                files,
                ..
            } => Some(Sent { action, message, branch, new_branch, files }),
            _ => None,
        })
        .collect()
}

fn plain(action: &str, branch: &str) -> Sent {
    Sent {
        action: action.to_owned(),
        message: None,
        branch: Some(branch.to_owned()),
        new_branch: false,
        files: None,
    }
}

#[test]
fn a_push_to_the_default_branch_asks_first() {
    let (mut state, sent) = on(Some("main"), &["a.rs"]);
    state.run_git_action(GitAction::Commit);
    assert_eq!(sent_actions(&sent), [plain("commit", "main")], "a commit alone stays here");

    state.vcs_in_flight.clear();
    let mut rt = runtime(state);
    rt.state.run_git_action(GitAction::CommitPush);
    settle(&mut rt);
    assert!(sent_actions(&sent).is_empty());
    assert!(says(&rt, "main is the default branch"));
    assert!(rt.state.has_blocking_modal());

    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, DIALOG));
    assert!(sent_actions(&sent).is_empty());

    rt.state.run_git_action(GitAction::CommitPush);
    settle(&mut rt);
    click(&mut rt, "confirm-commit-btn");
    assert_eq!(sent_actions(&sent), [plain("commit_push", "main")]);
    assert!(!shows(&rt, DIALOG));

    let (mut state, sent) = on(Some("topic"), &["a.rs"]);
    state.run_git_action(GitAction::CommitPush);
    assert_eq!(sent_actions(&sent), [plain("commit_push", "topic")], "no other branch asks");
}

#[test]
fn an_older_server_leaves_it_to_the_list_of_branches() {
    let (mut state, _sent) = on(Some("trunk"), &["a.rs"]);
    state.vcs_status.as_mut().unwrap().is_default_ref = None;
    assert!(!state.on_default_branch());
    state.vcs_refs = vec![crate::protocol::VcsRef {
        name: "trunk".to_owned(),
        current: true,
        is_default: true,
        is_remote: None,
    }];
    assert!(state.on_default_branch());
}

#[test]
fn the_shortcut_picks_the_new_branch_over_a_push_to_the_default_one() {
    let (mut state, sent) = on(Some("main"), &["a.rs"]);
    state.commit_message = TextEdit::new("Fix it");
    state.ask_commit(GitAction::CommitPush);
    let mut rt = runtime(state);
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    let expected = Sent {
        message: Some("Fix it".to_owned()),
        new_branch: true,
        ..plain("commit_push", "main")
    };
    assert_eq!(sent_actions(&sent), [expected]);

    // It's on its way, and what was typed is kept until it worked.
    assert_eq!(rt.state.commit_message.text, "Fix it");
    rt.state.apply_event(ClientEvent::VcsActionFinished {
        cwd: REPO.to_owned(),
        result: Ok("Pushed".to_owned()),
    });
    assert_eq!(rt.state.commit_message.text, "");
}

#[test]
fn return_alone_never_commits_from_the_dialog() {
    let (mut state, sent) = on(Some("topic"), &["a.rs"]);
    state.commit_message = TextEdit::new("Fix it");
    state.ask_commit(GitAction::Commit);
    let mut rt = runtime(state);
    press(&mut rt, Key::Enter);
    assert!(sent_actions(&sent).is_empty());
    assert!(shows(&rt, DIALOG));
    assert!(rt.state.commit_dialog_message().text.contains('\n'), "it starts a new line");
}

#[test]
fn only_the_picked_files_are_committed() {
    let (mut state, sent) = on(Some("topic"), &["a.rs", "src/b.rs", "c.rs"]);
    state.ask_commit(GitAction::Commit);
    let mut rt = runtime(state);
    click(&mut rt, "confirm-commit-file/src/b.rs");
    assert!(says(&rt, "2 of 3"));
    click(&mut rt, "confirm-commit-btn");
    let picked = vec!["a.rs".to_owned(), "c.rs".to_owned()];
    assert_eq!(sent_actions(&sent), [Sent { files: Some(picked), ..plain("commit", "topic") }]);

    rt.state.vcs_in_flight.clear();
    rt.state.ask_commit(GitAction::Commit);
    settle(&mut rt);
    click(&mut rt, "confirm-commit-toggle-all");
    assert!(says(&rt, "Choose at least one file."));
    assert!(info(&rt, "confirm-commit-btn").disabled);
    rt.state.confirm_commit(false);
    assert!(sent_actions(&sent).is_empty());

    // A file that shows up meanwhile is in the list, like any other.
    click(&mut rt, "confirm-commit-toggle-all");
    rt.update(|s, _| status_is(s, Some("topic"), &["a.rs", "new.rs"]));
    settle(&mut rt);
    assert!(shows(&rt, "confirm-commit-file/new.rs"));
    click(&mut rt, "confirm-commit-btn");
    assert_eq!(sent_actions(&sent), [plain("commit", "topic")], "all of them need no list");
}

#[test]
fn a_branch_switched_meanwhile_has_to_be_accepted() {
    let (mut state, sent) = on(Some("topic"), &["a.rs"]);
    state.ask_commit(GitAction::CommitPush);
    let mut rt = runtime(state);
    rt.update(|s, _| status_is(s, Some("main"), &["a.rs"]));
    settle(&mut rt);
    assert!(says(&rt, "The branch changed"));
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    assert!(sent_actions(&sent).is_empty());

    click(&mut rt, "confirm-commit-use-branch");
    assert!(says(&rt, "main is the default branch"), "which still needs its own answer");
    click(&mut rt, "confirm-commit-btn");
    assert_eq!(sent_actions(&sent), [plain("commit_push", "main")]);
}

#[test]
fn what_has_no_branch_needs_one_before_it_is_pushed() {
    let (mut state, sent) = on(None, &["a.rs"]);
    state.run_git_action(GitAction::CommitPush);
    let plan = state.commit_plan().expect("the dialog is open");
    assert!(plan.here_blocked.is_some());
    assert!(plan.prefers_new_branch);
    state.confirm_commit(false);
    assert!(sent_actions(&sent).is_empty());
    state.confirm_commit(true);
    let expected = Sent { branch: None, new_branch: true, ..plain("commit_push", "") };
    assert_eq!(sent_actions(&sent), [expected]);
}

#[test]
fn commits_made_earlier_can_still_be_pushed() {
    let (mut state, sent) = on(Some("main"), &[]);
    state.ask_commit(GitAction::Commit);
    let plan = state.commit_plan().unwrap();
    assert_eq!(plan.here_blocked.as_deref(), Some("There is nothing to commit."));

    state.ask_commit(GitAction::CommitPush);
    let plan = state.commit_plan().unwrap();
    assert_eq!(plan.here_label, "Push to main");
    assert!(plan.note.unwrap().contains("the 2 commits"));
    assert!(plan.new_branch_blocked.is_some(), "a new branch would have nothing on it");
    assert!(!plan.prefers_new_branch);
    state.confirm_commit(false);
    assert_eq!(sent_actions(&sent), [plain("commit_push", "main")]);
}

#[test]
fn leaving_the_thread_closes_the_dialog_and_keeps_the_message() {
    let (mut state, sent) = on(Some("topic"), &["a.rs"]);
    let first = state.selected_thread.clone().unwrap();
    state.ask_commit(GitAction::Commit);
    *state.commit_dialog_message() = TextEdit::new("Half a message");
    state.select_thread("thr-relay-reconnect".to_owned());
    state.sync_active_workspace();
    assert!(state.pending_commit.is_none());
    assert_eq!(state.commit_message.text, "");
    state.select_thread(first);
    state.sync_active_workspace();
    assert_eq!(state.commit_message.text, "Half a message");
    assert!(sent_actions(&sent).is_empty());
}

#[test]
fn the_dialog_needs_the_same_permission_as_the_buttons() {
    let (mut state, _sent) = on(Some("topic"), &["a.rs"]);
    state.auth_session.authenticated = true;
    state.auth_session.permissions = None;
    state.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
    state.ask_commit(GitAction::Commit);
    assert!(state.pending_commit.is_none());
}

#[test]
fn the_thread_menu_shows_what_it_would_commit() {
    let (state, sent) = on(Some("topic"), &["a.rs"]);
    let mut rt = runtime(state);
    click(&mut rt, "card-git-toggle");
    harness::pick_popup(&mut rt, "commit");
    assert!(shows(&rt, "confirm-commit-file/a.rs"));
    assert!(sent_actions(&sent).is_empty());
}

#![forbid(unsafe_code)]

//! Looking at part of a thread's changes, telling the agent about lines of them, and opening
//! files by name.

use std::sync::mpsc::Receiver;

use rune_kit::diff::{LineRange, LineRef, Side};

use super::harness::{
    self, click, command, commands, forget, key_ev, press, runtime, says, settle, shows, write,
};
use super::integrity::apply;
use super::*;
use crate::client::ClientCommand;
use crate::composer_md::to_markdown;
use crate::protocol::{
    BranchCommit, BranchCommits, DiffScope, LineNote, ProjectEntry, split_line_notes,
};

const THREAD: &str = "thr-rune-port";
const OTHER: &str = "thr-relay-reconnect";
const PATCH: &str = "\
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,4 @@
 one
-two
+2
+more
 three
";

/// The thread with its diff open beside it, showing `PATCH`.
fn diff() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.selected_thread = Some(THREAD.to_owned());
    state.open_right_panel_diff();
    let mut rt = runtime(state);
    whole_diff_is(&mut rt, PATCH);
    forget(&sent);
    (rt, sent)
}

fn whole_diff_is(rt: &mut Runtime<AppState>, patch: &str) {
    let event = ClientEvent::ThreadDiffLoaded { thread_id: THREAD.to_owned(), diff: patch.to_owned() };
    apply(rt, event);
}

fn part_is(rt: &mut Runtime<AppState>, scope: DiffScope, result: Result<String, String>) {
    let event = ClientEvent::ScopedDiffFinished { thread_id: THREAD.to_owned(), scope, result };
    apply(rt, event);
}

fn asked(sent: &Receiver<ClientCommand>) -> Vec<DiffScope> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::LoadThreadDiff { scope, .. } => Some(scope),
            _ => None,
        })
        .collect()
}

fn commit(sha: &str, subject: &str) -> BranchCommit {
    BranchCommit {
        sha: sha.to_owned(),
        subject: subject.to_owned(),
        committed_at: "2026-12-18T10:00:00Z".to_owned(),
    }
}

fn commits_are(rt: &mut Runtime<AppState>, result: Result<BranchCommits, String>) {
    let cwd = rt.state.active_workspace_cwd().expect("a folder");
    apply(rt, ClientEvent::BranchCommitsFinished { cwd, result });
}

fn comment(rt: &mut Runtime<AppState>, from: u32, to: u32) {
    rt.update(move |s, tx| {
        let line = |n| LineRef::new(Side::New, n);
        s.start_diff_note(LineRange { file: 0, start: line(from), end: line(to) });
        s.apply_pending_layout_effects(tx);
    });
    settle(rt);
}

fn type_in(rt: &mut Runtime<AppState>, words: &str) {
    for letter in words.chars() {
        rt.key(KeyEvent::from(Key::Text(letter.to_string())));
    }
    settle(rt);
}

fn waiting(rt: &Runtime<AppState>) -> Vec<(String, String)> {
    let notes = &rt.state.composer_line_notes;
    notes.iter().map(|n| (n.range_label.clone(), n.text.clone())).collect()
}

fn messages(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::SendMessage { draft, .. } => Some(draft.text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_commit_is_picked_from_the_branch_and_read_once() {
    let (mut rt, sent) = diff();
    click(&mut rt, "diff-commit");
    assert!(says(&rt, "Loading commits…"));
    let asked_for_commits = |sent: &Receiver<ClientCommand>| {
        commands(sent).iter().filter(|c| matches!(c, ClientCommand::LoadBranchCommits { .. })).count()
    };
    assert_eq!(asked_for_commits(&sent), 1);

    commits_are(&mut rt, Err("No repository".to_owned()));
    assert!(says(&rt, "No repository"));
    click(&mut rt, "diff-commits-retry");
    assert_eq!(asked_for_commits(&sent), 1);
    commits_are(&mut rt, Ok(BranchCommits::default()));
    assert!(says(&rt, "no commits of its own"));

    let commits = vec![commit("aaaaaaa111", "Second"), commit("bbbbbbb222", "")];
    commits_are(&mut rt, Ok(BranchCommits { commits, truncated: true }));
    assert!(says(&rt, "Second") && says(&rt, "No message") && says(&rt, "newest 2 commits"));
    click(&mut rt, "diff-commit/aaaaaaa111");
    assert!(!shows(&rt, "diff-commits-menu"));
    let first = DiffScope::Commit("aaaaaaa111".to_owned());
    assert_eq!(asked(&sent), std::slice::from_ref(&first));
    // Another scope's changes never stand in for the ones that were asked for.
    assert!(rt.state.diff_state.files().is_empty());
    assert!(says(&rt, "Loading changes…") && says(&rt, "Commit aaaaaaa"));
    part_is(&mut rt, first.clone(), Ok(PATCH.replace("src/a.rs", "src/b.rs")));
    assert_eq!(rt.state.diff_state.files()[0].path(), "src/b.rs");

    click(&mut rt, "diff-all");
    assert_eq!(rt.state.diff_state.files()[0].path(), "src/a.rs");
    forget(&sent);
    rt.update(move |s, _| s.select_diff_scope(first));
    settle(&mut rt);
    assert_eq!(rt.state.diff_state.files()[0].path(), "src/b.rs");
    assert_eq!(asked(&sent), [], "a commit never changes");
}

#[test]
fn uncommitted_changes_say_when_there_are_none_and_why_they_are_missing() {
    let (mut rt, sent) = diff();
    click(&mut rt, "diff-uncommitted");
    assert_eq!(asked(&sent), [DiffScope::Uncommitted]);
    part_is(&mut rt, DiffScope::Uncommitted, Err("Too slow".to_owned()));
    assert!(says(&rt, "Couldn’t load the changes") && says(&rt, "Too slow"));
    click(&mut rt, "diff-retry");
    assert_eq!(asked(&sent), [DiffScope::Uncommitted]);
    part_is(&mut rt, DiffScope::Uncommitted, Ok(String::new()));
    assert!(says(&rt, "Nothing uncommitted"));

    apply(&mut rt, ClientEvent::WsStatus(false));
    click(&mut rt, "diff-commit");
    assert!(says(&rt, "Connect to the server to list the commits."));
    rt.update(|s, _| s.select_diff_scope(DiffScope::Commit("ccc".to_owned())));
    settle(&mut rt);
    assert!(says(&rt, "Not loaded yet"));

    // A folder without a repository has no commits to tell changes apart by.
    rt.update(|s, _| {
        s.vcs_status = Some(VcsStatus::default());
        s.rebuild_diff_state();
    });
    settle(&mut rt);
    assert_eq!(rt.state.diff_scope, DiffScope::All);
    assert!(!shows(&rt, "diff-uncommitted") && !shows(&rt, "diff-commit"));
}

#[test]
fn a_diff_the_server_cut_off_says_so() {
    let (mut rt, _sent) = diff();
    assert!(!shows(&rt, "diff-cut-short"));
    whole_diff_is(&mut rt, &format!("{}\n\n[truncated]", PATCH.trim_end().trim_end_matches(" three")));
    assert!(shows(&rt, "diff-cut-short"));
    let lines = rt.state.diff_state.files()[0].hunks[0].lines.len();
    assert_eq!(lines, 4, "the words that say so are no part of the file");
}

#[test]
fn comments_on_lines_go_to_the_agent_with_the_message() {
    let (mut rt, sent) = diff();
    comment(&mut rt, 2, 3);
    type_in(&mut rt, "why both?");
    assert!(waiting(&rt).is_empty() && !says(&rt, "Goes with your next message"));
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(&mut rt);
    assert_eq!(waiting(&rt), [("+2 to +3".to_owned(), "why both?".to_owned())]);
    assert!(says(&rt, "Goes with your next message") && says(&rt, "a.rs +2 to +3"));

    // Commenting on the same lines again opens the same comment.
    comment(&mut rt, 2, 3);
    assert_eq!(rt.state.diff_note_body().text.to_string(), "why both?");
    type_in(&mut rt, " really");
    press(&mut rt, Key::Escape);
    assert_eq!(waiting(&rt), [("+2 to +3".to_owned(), "why both? really".to_owned())]);

    // One without words is no comment.
    comment(&mut rt, 4, 4);
    click(&mut rt, "diff-note-discard");
    comment(&mut rt, 4, 4);
    press(&mut rt, Key::Escape);
    assert_eq!(waiting(&rt).len(), 1);

    rt.update(|s, _| {
        write(s, "Please check");
        assert!(s.submit_composer());
    });
    settle(&mut rt);
    let texts = messages(&sent);
    let (notes, typed) = split_line_notes(&texts[0]);
    assert_eq!((texts.len(), typed.as_str()), (1, "Please check"));
    assert_eq!(notes[0].file_path, "src/a.rs");
    assert_eq!(notes[0].section_id, "branch");
    assert_eq!(notes[0].diff, "@@ -2,0 +2,2 @@\n+2\n+more");
    assert!(waiting(&rt).is_empty() && rt.state.diff_state.annotations().is_empty());
    assert!(says(&rt, "why both? really") && says(&rt, "src/a.rs +2 to +3"));
    assert!(!says(&rt, "review_comment"));

    // Find looks through what is on screen, not through how it is sent.
    let found = |rt: &Runtime<AppState>, words: &str| {
        rt.state.active_timeline().iter().any(|item| rt.state.find_in_item(item, words).is_some())
    };
    assert!(found(&rt, "really") && found(&rt, "src/a.rs +2"));
    assert!(!found(&rt, "review_comment") && !found(&rt, "sectionid"));
}

#[test]
fn comments_alone_are_a_message_and_one_being_written_goes_along() {
    let (mut rt, sent) = diff();
    rt.update(|s, _| {
        write(s, "");
        assert!(!s.submit_composer());
    });
    comment(&mut rt, 2, 2);
    type_in(&mut rt, "first");
    click(&mut rt, "diff-note-add");
    comment(&mut rt, 4, 4);
    type_in(&mut rt, "second");
    rt.update(|s, _| assert!(s.submit_composer()));
    settle(&mut rt);
    let texts = messages(&sent);
    let (notes, typed) = split_line_notes(&texts[0]);
    assert_eq!(typed, "");
    assert_eq!(notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert!(rt.state.diff_note.is_none());
}

#[test]
fn a_comment_stays_with_its_thread_and_its_lines() {
    let (mut rt, _sent) = diff();
    comment(&mut rt, 2, 2);
    type_in(&mut rt, "hm");
    rt.update(|s, _| s.select_thread(OTHER.to_owned()));
    settle(&mut rt);
    assert!(waiting(&rt).is_empty() && rt.state.diff_note.is_none());
    rt.update(|s, _| {
        s.select_thread(THREAD.to_owned());
        s.open_right_panel_diff();
    });
    settle(&mut rt);
    assert_eq!(waiting(&rt), [("+2".to_owned(), "hm".to_owned())]);

    // It moves with its lines, and doesn't end up on others when they are gone.
    whole_diff_is(&mut rt, &PATCH.replace("@@ -1,3 +1,4 @@\n one", "@@ -1,3 +1,5 @@\n+zero\n one"));
    assert_eq!(rt.state.diff_state.annotations()[0].at, LineRef::new(Side::New, 3));
    whole_diff_is(&mut rt, &PATCH.replace("+2\n", "+II\n"));
    assert!(rt.state.diff_state.annotations().is_empty());
    let id = rt.state.composer_line_notes[0].id.clone();
    click(&mut rt, &format!("composer-line-note-show/{id}"));
    assert!(rt.state.notice_banner.as_deref().unwrap().contains("a.rs +2 has changed"));
    click(&mut rt, &format!("composer-line-note-rm/{id}"));
    assert!(waiting(&rt).is_empty());
}

#[test]
fn a_comment_leads_to_the_changes_it_was_written_on() {
    let (mut rt, sent) = diff();
    click(&mut rt, "diff-uncommitted");
    part_is(&mut rt, DiffScope::Uncommitted, Ok(PATCH.to_owned()));
    comment(&mut rt, 2, 2);
    type_in(&mut rt, "odd");
    // What is being written closes with the changes it is about, and is kept.
    click(&mut rt, "diff-all");
    assert!(rt.state.diff_note.is_none() && rt.state.diff_state.annotations().is_empty());
    rt.update(|s, _| s.close_right_panel());
    settle(&mut rt);
    forget(&sent);
    let id = rt.state.composer_line_notes[0].id.clone();
    click(&mut rt, &format!("composer-line-note-show/{id}"));
    assert_eq!(rt.state.diff_scope, DiffScope::Uncommitted);
    assert!(rt.state.is_right_panel_open() && says(&rt, "Goes with your next message"));
}

#[test]
fn a_message_that_comes_back_brings_its_comments() {
    let (mut rt, sent) = diff();
    comment(&mut rt, 2, 2);
    type_in(&mut rt, "hm");
    click(&mut rt, "diff-note-add");
    rt.update(|s, _| {
        write(s, "Look");
        assert!(s.submit_composer());
    });
    let (message_id, draft) = commands(&sent)
        .into_iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage { message_id, draft, .. } => Some((message_id, draft)),
            _ => None,
        })
        .expect("a message");
    let failed = ClientEvent::MessageDispatchFailed {
        thread_id: THREAD.to_owned(),
        message_id,
        draft,
        error: "No".to_owned(),
    };
    apply(&mut rt, failed);
    assert_eq!(to_markdown(&rt.state.composer), "Look");
    assert_eq!(waiting(&rt), [("+2".to_owned(), "hm".to_owned())]);
    assert_eq!(rt.state.diff_state.annotations().len(), 1);
}

fn files_are(rt: &mut Runtime<AppState>, paths: &[&str]) {
    let cwd = rt.state.active_workspace_cwd().expect("a folder");
    let entries = entries(paths);
    apply(rt, ClientEvent::ProjectEntriesLoaded { cwd, directory_path: None, entries });
}

fn entries(paths: &[&str]) -> Vec<ProjectEntry> {
    let entry = |path: &&str| ProjectEntry {
        path: path.trim_end_matches('/').to_owned(),
        kind: if path.ends_with('/') {
            crate::protocol::ProjectEntryKind::Directory
        } else {
            crate::protocol::ProjectEntryKind::File
        },
        ignored: None,
    };
    paths.iter().map(entry).collect()
}

fn listed(rt: &Runtime<AppState>) -> Vec<String> {
    rt.state.palette_items().into_iter().map(|item| item.id.replace("palette-file/", "")).collect()
}

fn searches(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::SearchProjectEntries { query, .. } => Some(query),
            _ => None,
        })
        .collect()
}

#[test]
fn a_file_opens_by_its_name_at_a_line() {
    let (mut state, sent) = harness::live();
    state.selected_thread = Some(THREAD.to_owned());
    let mut rt = runtime(state);
    forget(&sent);
    command(&mut rt, 'p', false);
    assert!(says(&rt, "Loading files…"));
    let index = commands(&sent)
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::ListProjectEntries { directory_path: None, .. }))
        .count();
    assert_eq!(index, 1);
    files_are(&mut rt, &["src/", "src/app/palette.rs", "src/lib.rs", "docs/palette/notes.md"]);
    assert_eq!(listed(&rt), ["src/app/palette.rs", "src/lib.rs", "docs/palette/notes.md"]);

    type_in(&mut rt, "pal");
    assert_eq!(listed(&rt), ["src/app/palette.rs", "docs/palette/notes.md"]);
    // One search at a time, then one for what was typed since.
    assert_eq!(searches(&sent), ["p"]);
    let cwd = rt.state.active_workspace_cwd().expect("a folder");
    let answer = |query: &str, paths: &[&str]| ClientEvent::ProjectEntriesFound {
        cwd: cwd.clone(),
        query: query.to_owned(),
        result: Ok(entries(paths)),
    };
    apply(&mut rt, answer("p", &["src/other.rs"]));
    assert_eq!(searches(&sent), ["pal"]);
    assert_eq!(listed(&rt).len(), 2, "files that answer another name are left out");
    apply(&mut rt, answer("pal", &["src/pal_new.rs", "src/lib.rs", "src/app/palette.rs"]));
    assert_eq!(
        listed(&rt),
        ["src/pal_new.rs", "src/app/palette.rs", "docs/palette/notes.md", "src/lib.rs"]
    );

    type_in(&mut rt, "ette.rs:12");
    assert_eq!(listed(&rt), ["src/app/palette.rs"]);
    forget(&sent);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.selected_file.as_deref(), Some("src/app/palette.rs"));
    let read = |c: &ClientCommand| {
        matches!(c, ClientCommand::ReadProjectFile { relative_path, .. } if relative_path == "src/app/palette.rs")
    };
    assert!(commands(&sent).iter().any(read));
    assert_eq!(rt.state.pending_file_scroll_line, Some(("src/app/palette.rs".to_owned(), 11)));
}

#[test]
fn the_file_picker_and_the_palette_are_one_key_apart() {
    let (mut state, _sent) = harness::live();
    state.selected_thread = Some(THREAD.to_owned());
    let mut rt = runtime(state);
    command(&mut rt, 'k', false);
    assert_eq!(rt.state.palette_scope, PaletteScope::All);
    command(&mut rt, 'p', false);
    assert_eq!(rt.state.palette_scope, PaletteScope::Files);
    command(&mut rt, 'k', false);
    assert_eq!(rt.state.palette_scope, PaletteScope::All);
    command(&mut rt, 'p', false);
    command(&mut rt, 'p', false);
    assert_eq!(rt.state.active_modal, ActiveModal::None);

    // Without a list, and without an answer, it says so.
    command(&mut rt, 'p', false);
    let cwd = rt.state.active_workspace_cwd().expect("a folder");
    apply(&mut rt, ClientEvent::ProjectIndexFailed { cwd: cwd.clone() });
    assert!(says(&rt, "Type a name to look for it"));
    type_in(&mut rt, "x");
    assert!(says(&rt, "Looking for files…"));
    apply(&mut rt, ClientEvent::ProjectIndexFailed { cwd: cwd.clone() });
    let result = Err("Search failed".to_owned());
    apply(&mut rt, ClientEvent::ProjectEntriesFound { cwd, query: "x".to_owned(), result });
    assert!(says(&rt, "Search failed"));
}

#[test]
fn comments_survive_a_queued_edit_that_changes_nothing() {
    let (mut rt, _sent) = diff();
    let note = LineNote {
        section_id: "unstaged".to_owned(),
        file_path: "src/a.rs".to_owned(),
        range_label: "+2".to_owned(),
        text: "hm".to_owned(),
        diff: "@@ -2,0 +2,1 @@\n+2".to_owned(),
        fence_language: "diff".to_owned(),
        ..LineNote::default()
    };
    let text = crate::protocol::with_line_notes(&[note], "Later");
    let run = crate::protocol::QueuedRunItem {
        run_id: "run-q".to_owned(),
        text: text.clone(),
        ..Default::default()
    };
    rt.update(|s, _| {
        s.queued_runs.insert(THREAD.to_owned(), vec![run]);
        s.begin_edit_queued_run("run-q");
    });
    settle(&mut rt);
    assert_eq!(to_markdown(&rt.state.composer), "Later");
    assert_eq!(waiting(&rt), [("+2".to_owned(), "hm".to_owned())]);
    assert!(says(&rt, "a.rs +2") && !says(&rt, "review_comment"));
    rt.update(|s, _| s.cancel_edit_queued_run());
    settle(&mut rt);
    assert!(waiting(&rt).is_empty(), "nothing was changed, so nothing is left over");
}

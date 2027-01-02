#![forbid(unsafe_code)]

//! Nothing is out of reach: what is cut short says by how much and opens in full, what was put
//! away comes back, and what failed can be tried again.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use super::*;
use crate::client::{ClientCommand, ServerBridge};
use crate::protocol::{ThreadChange, ThreadSearchMatch, VcsRef, VcsStatus, WorktreeSetupSnapshot};

const MAIN: &str = "thr-rune-port";
const OTHER: &str = "thr-relay-reconnect";
const AT: &str = "2026-12-24T09:00:00Z";

/// A connected app on `MAIN`, which nothing runs in, and the commands it puts on the wire.
fn live() -> (AppState, Receiver<ClientCommand>) {
    let mut state = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    state.draft_threads.clear();
    for thread in state.threads.iter_mut().filter(|t| t.id == MAIN || t.id == OTHER) {
        thread.status = "idle".to_owned();
    }
    state.select_thread(OTHER.to_owned());
    state.select_thread(MAIN.to_owned());
    state.thread_history.clear();
    commands(&sent);
    (state, sent)
}

fn commands(sent: &Receiver<ClientCommand>) -> Vec<ClientCommand> {
    sent.try_iter().collect()
}

fn runtime(state: AppState) -> Runtime<AppState> {
    sized(state, (1360.0, 860.0))
}

fn sized(state: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    // The tests change the state behind the window's back.
    super::harness::settle_frames(rt, 40);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    settle(rt);
}

fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent::from(key));
    settle(rt);
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for ch in text.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(rt);
}

fn drag(rt: &mut Runtime<AppState>, key: &str, by: (f32, f32)) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let part = step as f32 / 4.0;
        rt.pointer_move(x + by.0 * part, y + by.1 * part);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x + by.0, y + by.1);
    settle(rt);
}

/// Everything written on screen.
fn words(rt: &Runtime<AppState>) -> String {
    let shown = rt.elements();
    let texts = shown.iter().filter(|e| !e.exiting).filter_map(|e| e.text.as_deref());
    texts.collect::<Vec<_>>().join("\n")
}

fn says(rt: &Runtime<AppState>, what: &str) -> bool {
    words(rt).contains(what)
}

fn keys(rt: &Runtime<AppState>, prefix: &str) -> Vec<String> {
    let shown = rt.elements();
    shown.into_iter().filter_map(|e| e.key).filter(|key| key.starts_with(prefix)).collect()
}

fn user(id: &str, text: &str) -> TimelineItem {
    TimelineItem::UserMessage {
        id: id.to_owned(),
        message_id: format!("m-{id}"),
        text: text.to_owned(),
        attachments: Vec::new(),
        timestamp: AT.to_owned(),
        automation: None,
    }
}

fn agent(id: &str, text: &str) -> TimelineItem {
    TimelineItem::AssistantMessage {
        id: id.to_owned(),
        message_id: format!("m-{id}"),
        text: text.to_owned(),
        streaming: false,
        timestamp: AT.to_owned(),
        meta: None,
    }
}

fn command(id: &str, lines: usize, exit_code: i32) -> TimelineItem {
    let printed: Vec<String> = (1..=lines).map(|n| format!("row-{n:03}")).collect();
    TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
        id: id.to_owned(),
        title: None,
        command: "cargo test".to_owned(),
        description: None,
        output: Some(printed.join("\n")),
        output_from: None,
        exit_code: Some(exit_code),
        running: false,
        started_at: Some(AT.to_owned()),
        updated_at: Some(AT.to_owned()),
    }))
}

fn change(id: &str, path: &str, lines: usize) -> TimelineItem {
    let added: String = (1..=lines).map(|n| format!("+added {n}\n")).collect();
    TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
        id: id.to_owned(),
        file_name: path.to_owned(),
        additions: lines,
        deletions: 0,
        diff_str: Some(format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{added}"
        )),
        old_str: None,
        new_str: None,
        diff_from: None,
        started_at: None,
        updated_at: None,
    }))
}

fn patch(files: usize, lines: usize) -> String {
    (0..files)
        .map(|n| {
            let path = format!("src/module_{n:02}.rs");
            let added: String = (0..lines).map(|l| format!("+line {l}\n")).collect();
            format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{added}")
        })
        .collect()
}

/// A window on `items`, with the work in them unfolded.
fn showing(items: Vec<TimelineItem>) -> Runtime<AppState> {
    let (mut state, _sent) = live();
    for item in &items {
        state.expanded_commands.insert(item.id().to_owned());
        state.expanded_work_groups.insert(format!("wg-{}", item.id()));
    }
    state.timelines.insert(MAIN.to_owned(), items);
    sized(state, (1360.0, 1500.0))
}

#[test]
fn a_long_output_shows_both_ends_and_opens_in_full() {
    let mut rt = showing(vec![user("u", "Test it"), command("ok", 100, 0), agent("a", "Done")]);
    assert!(says(&rt, "row-001") && says(&rt, "row-008") && says(&rt, "row-093"));
    assert!(says(&rt, "row-100") && !says(&rt, "row-009") && !says(&rt, "row-092"));
    assert!(says(&rt, "84 lines hidden") && says(&rt, "Show all 100 lines"));

    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    click(&mut rt, "cmd-output-copy/ok");
    let copied = clipboard.content().expect("the output").text().to_owned();
    assert_eq!(copied.lines().count(), 100, "also what isn't shown");
    assert!(copied.starts_with("row-001") && copied.ends_with("row-100"));

    click(&mut rt, "cmd-output-toggle/ok");
    assert!(says(&rt, "row-050") && says(&rt, "Show less") && !says(&rt, "hidden"));
    click(&mut rt, "cmd-output-toggle/ok");
    assert!(!says(&rt, "row-050"));
    click(&mut rt, "cmd-output-hidden/ok/8");
    assert!(says(&rt, "row-050"), "the line that counts them opens them too");
}

#[test]
fn a_failed_command_shows_more_of_its_end() {
    let rt = showing(vec![user("u", "Test it"), command("bad", 100, 101), agent("a", "Hm")]);
    assert!(says(&rt, "row-004") && !says(&rt, "row-005"));
    assert!(says(&rt, "row-081") && !says(&rt, "row-080") && says(&rt, "76 lines hidden"));

    let rt = showing(vec![user("u", "Test it"), command("short", 12, 101), agent("a", "Hm")]);
    assert!(says(&rt, "row-006") && !says(&rt, "hidden") && !says(&rt, "Show all"));
}

#[test]
fn find_reveals_a_match_in_the_middle_of_an_output() {
    let (mut state, _sent) = live();
    let items = vec![user("u", "Test it"), command("ok", 400, 0), agent("a", "Done")];
    state.timelines.insert(MAIN.to_owned(), items);
    let mut rt = runtime(state);
    assert!(!says(&rt, "row-200"), "the work is folded away");
    rt.update(|s, _| {
        s.open_thread_find();
        s.thread_find_query = TextEdit::new("row-200");
        s.thread_find_on_query_change();
    });
    settle(&mut rt);
    assert!(says(&rt, "row-200") && says(&rt, "row-198") && !says(&rt, "row-190"), "{}", words(&rt));
    assert!(says(&rt, "189 lines hidden") && says(&rt, "190 lines hidden"), "{}", words(&rt));
    let (_, y) = rt.find("cmd-output-lines/ok/197").expect("the lines around the match");
    assert!((60.0..700.0).contains(&y), "{y}");

    rt.update(|s, _| s.close_thread_find());
    settle(&mut rt);
    assert!(!says(&rt, "row-200"), "and it folds up again");
}

#[test]
fn a_change_says_how_much_more_there_is_and_opens_at_its_file() {
    let (mut state, _sent) = live();
    let items = vec![
        user("u", "Edit"),
        change("long", "src/module_07.rs", 60),
        change("short", "src/module_01.rs", 3),
        agent("a", "Done"),
    ];
    state.timelines.insert(MAIN.to_owned(), items);
    state.expanded_work_groups.insert("wg-long".to_owned());
    state.thread_diffs.insert(MAIN.to_owned(), patch(12, 40));
    let mut rt = sized(state, (1360.0, 1500.0));
    rt.update(|s, _| s.rebuild_diff_state());
    settle(&mut rt);
    // The hunk's own line and 23 of the 60 fit.
    assert!(says(&rt, "+37 lines · Open diff"), "{}", words(&rt));
    assert!(rt.find("diff-more/short").is_none());
    assert!(!says(&rt, "+++ b/src"), "the file is named above");

    for button in ["open-diff-long", "diff-more/long"] {
        rt.update(|s, _| s.close_right_panel());
        settle(&mut rt);
        click(&mut rt, button);
        assert!(rt.find("diff-workspace").is_some());
        assert_eq!(rt.state.pending_diff_file.as_deref(), Some("src/module_07.rs"), "{button}");
        // The changes are loaded again, and then it goes to the file.
        rt.update(|s, _| {
            s.apply_event(ClientEvent::ThreadDiffLoaded {
                thread_id: MAIN.to_owned(),
                diff: patch(12, 40),
            });
        });
        settle(&mut rt);
        assert!(rt.state.pending_diff_file.is_none(), "{button} got to its file");
        assert_eq!(file_at_top(&rt), 7, "{button}");
    }
}

/// The file the top of the diff is in.
fn file_at_top(rt: &Runtime<AppState>) -> usize {
    rt.state.diff_state.visible_file()
}

#[test]
fn every_changed_file_can_be_reached_from_the_diff() {
    let (mut state, _sent) = live();
    state.thread_diffs.insert(MAIN.to_owned(), patch(60, 30));
    state.rebuild_diff_state();
    state.open_right_panel_diff();
    let mut rt = runtime(state);
    let chips = keys(&rt, "diff-file-chip-").len();
    assert!((2..60).contains(&chips), "{chips}");
    assert!(says(&rt, &format!("+{} files", 60 - chips)));

    click(&mut rt, "diff-file-chip-1");
    assert!(rt.find("diff-workspace").is_some(), "a chip stays in the diff");
    assert_eq!(file_at_top(&rt), 1);

    click(&mut rt, "diff-files-more");
    assert!(rt.find("diff-files-menu").is_some());
    assert!(rt.find(&format!("diff-file/src/module_{chips:02}.rs")).is_some(), "the first left out");
    press(&mut rt, Key::Escape);
    assert!(rt.find("diff-files-menu").is_none());
    assert!(rt.state.esc_stop.is_none());

    click(&mut rt, "diff-files-more");
    let picked = format!("diff-file/src/module_{:02}.rs", chips + 2);
    click(&mut rt, &picked);
    assert!(rt.find("diff-files-menu").is_none());
    assert_eq!(file_at_top(&rt), chips + 2);
}

#[test]
fn text_between_quotes_keeps_its_code_apart() {
    let cite = |n: usize| {
        let quote = crate::protocol::create_assistant_citation("env", MAIN, "m-a", "Said", "Said");
        crate::protocol::serialize_assistant_citation(&quote.unwrap_or_else(|| panic!("{n}")))
    };
    let text = format!(
        "```sh\necho one\n```\n{}\n```sh\necho two\n```\n{}\n```sh\necho three\n```",
        cite(1),
        cite(2)
    );
    let mut rt = showing(vec![agent("a", "Said"), user("u", &text)]);
    let blocks = keys(&rt, "cb-wrap/");
    let mut apart = blocks.clone();
    apart.dedup();
    assert_eq!((blocks.len(), apart.len()), (3, 3), "{blocks:?}");
    click(&mut rt, &blocks[1]);
    assert_eq!(rt.state.code_block_wrap_overrides.len(), 1);
}

#[test]
fn quoting_keeps_every_line() {
    let reply: String = (1..=40).map(|n| format!("Point number {n} of the reply.\n")).collect();
    let (mut state, _sent) = live();
    state.timelines.insert(MAIN.to_owned(), vec![user("u", "Why?"), agent("a", &reply)]);
    let mut rt = sized(state, (1360.0, 1500.0));
    // Its buttons show under the pointer.
    let (x, y) = rt.find("asst-quote/a").expect("a button");
    rt.pointer_move(x, y);
    settle(&mut rt);
    click(&mut rt, "asst-quote/a");
    let quoted = &rt.state.citation_editor.as_ref().expect("a citation").citation.text;
    assert!(quoted.contains("number 1 ") && quoted.contains("number 40 "), "{quoted}");
    press(&mut rt, Key::Escape);

    rt.update(|s, tx| s.quote_text_into_thread(MAIN, &reply, tx));
    let written = crate::composer_md::to_markdown(&rt.state.composer);
    assert!(written.contains("number 40 "), "{written}");
}

#[test]
fn a_subagent_that_asks_or_fails_is_not_shown_as_done() {
    let (mut state, _sent) = live();
    let row = |id: &str, child: &str, status: &str| {
        TimelineItem::Subagent(Box::new(crate::protocol::SubagentItem {
            id: id.to_owned(),
            subagent_id: None,
            title: format!("Task {id}"),
            status: status.to_owned(),
            driver: Some("codex".to_owned()),
            provider_instance_id: None,
            origin: None,
            child_thread_id: Some(child.to_owned()),
            progress: None,
            summary: None,
            started_at: Some(AT.to_owned()),
            completed_at: Some(AT.to_owned()),
            updated_at: None,
        }))
    };
    let child = |state: &AppState, id: &str| {
        let mut child = state.thread_by_id(OTHER).unwrap().clone();
        child.id = id.to_owned();
        child.pending_runtime_request = None;
        child
    };
    let fine = child(&state, "child-fine");
    let mut broken = child(&state, "child-broken");
    broken.status = "failed".to_owned();
    let asking = child(&state, "child-asking");
    state.threads.extend([fine, broken, asking]);
    let items = vec![
        user("u", "Split it up"),
        row("s-fine", "child-fine", "completed"),
        row("s-broken", "child-broken", "completed"),
        row("s-asking", "child-asking", "completed"),
        agent("a", "Done"),
    ];
    state.timelines.insert(MAIN.to_owned(), items);
    let mut rt = runtime(state);
    assert!(rt.find("subagent-done/s-fine").is_some());
    assert!(rt.find("subagent-failed/s-broken").is_some());
    assert!(rt.find("subagent-done/s-asking").is_some());

    // It asks once its task is done, which changes nothing in the conversation itself.
    let asks: crate::protocol::PendingRuntimeRequestSummary =
        serde_json::from_value(serde_json::json!({ "requestKind": "command" })).unwrap();
    rt.update(|s, _| {
        s.thread_by_id_mut("child-asking").unwrap().pending_runtime_request = Some(Box::new(asks));
    });
    settle(&mut rt);
    assert!(rt.find("subagent-asks/s-asking").is_some());
    assert!(rt.find("subagent-done/s-asking").is_none() && says(&rt, "Needs approval"));
}

#[test]
fn nothing_shows_through_behind_the_pinned_prompt() {
    let reply: String = (0..80).map(|n| format!("Paragraph {n} of a long reply.\n\n")).collect();
    let (mut state, _sent) = live();
    state.timelines.insert(MAIN.to_owned(), vec![user("u", "Explain"), agent("a", &reply)]);
    let rt = runtime(state);
    let shown = rt.elements();
    let of = |key: &str| shown.iter().find(|e| e.key.as_deref() == Some(key)).expect("on screen");
    let (strip, pill, stage) =
        (of("timeline-sticky-prompt-strip"), of("timeline-sticky-prompt"), of("timeline-stage"));
    assert_eq!(strip.fill.a, 1.0);
    assert!((strip.rect[1] - stage.rect[1]).abs() < 0.5, "from the top edge");
    assert!(strip.rect[1] + strip.rect[3] >= pill.rect[1] + pill.rect[3]);
    let fade = of("timeline-sticky-prompt-fade");
    assert!((fade.rect[1] - strip.rect[1] - strip.rect[3]).abs() < 0.5);
}

#[test]
fn a_question_is_asked_once_where_it_is_answered() {
    let (mut state, _sent) = live();
    let ask = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request",
            "id": "q-item",
            "requestId": "req-q",
            "status": "pending",
            "questions": [{
                "id": "q1",
                "question": "Which database should it use?",
                "options": [{ "label": "SQLite" }, { "label": "Postgres" }],
            }],
        }),
        &[],
    )
    .expect("a question");
    state.timelines.insert(MAIN.to_owned(), vec![user("u", "Build it"), ask]);
    state.runtime_requests.collapsed_questions.clear();
    let mut rt = runtime(state);
    assert!(rt.find("answer-below/req-q").is_some());
    let asked = words(&rt).matches("Which database should it use?").count();
    assert_eq!(asked, 1, "only over the message box");

    // Its own window has no message box of the main window's, so the row asks there.
    let state = std::mem::replace(&mut rt.state, AppState::new(false));
    let mut own =
        Runtime::new(state, crate::ui::popout::popout_thread_view, (760.0, 680.0), Env::new(true, 1.0));
    own.set_window_key(Some(&crate::ui::popout::popout_window_key(MAIN)));
    settle(&mut own);
    assert!(own.find("answer-below/req-q").is_none());
    assert!(says(&own, "Which database should it use?") && says(&own, "Postgres"));
}

fn branches(n: usize) -> Vec<VcsRef> {
    (0..n)
        .map(|i| VcsRef {
            name: if i == 0 { "main".to_owned() } else { format!("feat/branch-{i:02}") },
            current: i == 0,
            ..VcsRef::default()
        })
        .collect()
}

fn with_branches(n: usize) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.vcs_refs = branches(n);
    state.vcs_status = Some(VcsStatus {
        is_repo: true,
        ref_name: Some("main".to_owned()),
        ..VcsStatus::default()
    });
    state.thread_workspace_card_open = true;
    let mut rt = sized(state, (1500.0, 1000.0));
    if rt.find("card-branch-toggle").is_none() {
        click(&mut rt, "thread-card-toggle");
    }
    commands(&sent);
    (rt, sent)
}

fn switched_to(sent: &Receiver<ClientCommand>) -> Vec<String> {
    let name = |cmd| match cmd {
        ClientCommand::SwitchVcsRef { ref_name, .. } => Some(ref_name),
        _ => None,
    };
    commands(sent).into_iter().filter_map(name).collect()
}

#[test]
fn any_branch_can_be_found_in_the_thread_card() {
    let (mut rt, sent) = with_branches(45);
    click(&mut rt, "card-branch-toggle");
    assert_eq!(keys(&rt, "card-branch/").len(), 45);
    type_text(&mut rt, "branch 41");
    assert!(rt.state.composer.text.is_empty(), "it is typed in the filter");
    assert_eq!(keys(&rt, "card-branch/"), ["card-branch/feat/branch-41"]);
    press(&mut rt, Key::Enter);
    assert_eq!(switched_to(&sent), ["feat/branch-41"]);
    assert!(rt.state.thread_card_menu.is_none() && rt.state.branch_filter.text.is_empty());

    rt.update(|s, _| s.vcs_in_flight.clear());
    click(&mut rt, "card-branch-toggle");
    type_text(&mut rt, "nope");
    assert!(says(&rt, "No branches match") && rt.find("card-branch-typed").is_none());
    press(&mut rt, Key::Enter);
    assert!(switched_to(&sent).is_empty(), "nothing it could mean");
    press(&mut rt, Key::Escape);
    assert_eq!(keys(&rt, "card-branch/").len(), 45, "Esc clears the filter first");
    press(&mut rt, Key::Escape);
    assert!(rt.state.thread_card_menu.is_none());
}

#[test]
fn a_branch_the_server_left_out_is_named_in_full() {
    let (mut rt, sent) = with_branches(50);
    rt.update(|s, _| s.open_right_panel_details());
    settle(&mut rt);
    assert!(rt.find("vcs-ref-filter").is_some());
    assert_eq!(keys(&rt, "vcs-ref/").len(), 50);
    click(&mut rt, "vcs-ref-filter");
    type_text(&mut rt, "release/9");
    assert!(keys(&rt, "vcs-ref/").is_empty());
    click(&mut rt, "vcs-ref-typed");
    assert_eq!(switched_to(&sent), ["release/9"]);
}

#[test]
fn the_pull_request_and_the_git_menu_are_two_rows() {
    let (mut rt, _sent) = with_branches(3);
    assert!(rt.find("card-branch-pr").is_none(), "without one there is nothing to open");
    rt.update(|s, _| {
        s.vcs_status.as_mut().unwrap().pr = serde_json::from_value(serde_json::json!({
            "number": 42,
            "title": "Reach every branch",
            "url": "https://github.com/acme/app/pull/42",
            "state": "open",
        }))
        .unwrap();
    });
    settle(&mut rt);
    assert!(says(&rt, "PR #42") && says(&rt, "Open") && says(&rt, "Commit & push"));
    click(&mut rt, "card-git-toggle");
    let git_menu = rt.popup_menu().expect("git native popup");
    assert!(
        super::harness::popup_has_item(git_menu, "commit")
            && !rt.state.is_right_panel_open()
    );
    rt.resolve_popup(None).unwrap();
    settle(&mut rt);
    click(&mut rt, "card-branch-pr");
    assert!(matches!(
        rt.state.active_right_panel_surface().map(|s| &s.kind),
        Some(RightPanelSurfaceKind::PullRequest(pr)) if pr.number == 42
    ));
}

fn searches(sent: &Receiver<ClientCommand>) -> usize {
    commands(sent).iter().filter(|cmd| matches!(cmd, ClientCommand::SearchThreads { .. })).count()
}

#[test]
fn a_search_that_failed_says_so_and_is_sent_again() {
    let (mut state, sent) = live();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    rt.update(|s, tx| {
        s.search.focused = true;
        tx.focus("thread-search", false);
    });
    type_text(&mut rt, "zebra");
    commands(&sent);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchFailed {
            query: "zebra".to_owned(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
        })
    });
    settle(&mut rt);
    assert!(says(&rt, "Couldn’t search messages.") && !says(&rt, "No matching threads"));
    assert_eq!(searches(&sent), 0, "not over and over");

    click(&mut rt, "search-retry");
    assert_eq!(searches(&sent), 1);
    assert!(rt.state.thread_search_pending && rt.find("search-error").is_none());

    // Lost with its connection, it goes out again on the next one.
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(false)));
    settle(&mut rt);
    assert!(rt.find("search-error").is_some() && !rt.state.thread_search_pending);
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(true)));
    settle(&mut rt);
    assert_eq!(searches(&sent), 1);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "zebra".to_owned(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: Vec::new(),
            threads: Vec::new(),
        });
    });
    settle(&mut rt);
    assert!(rt.find("search-error").is_none() && says(&rt, "No matching threads"));
}

#[test]
fn a_found_message_is_scrolled_to_and_stands_out_for_a_moment() {
    let (mut state, _sent) = live();
    let items: Vec<TimelineItem> = (0..60)
        .flat_map(|n| {
            let reply = format!("Answer {n}.\n\n{}", "It goes on for a while. ".repeat(20));
            [user(&format!("u{n}"), &format!("Question {n}")), agent(&format!("a{n}"), &reply)]
        })
        .collect();
    state.timelines.insert(OTHER.to_owned(), items);
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    rt.update(|s, tx| {
        s.search.focused = true;
        tx.focus("thread-search", false);
    });
    type_text(&mut rt, "zebra");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "zebra".to_owned(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: vec![ThreadSearchMatch {
                thread_id: OTHER.to_owned(),
                message_id: Some("m-a7".to_owned()),
                ..ThreadSearchMatch::default()
            }],
            threads: Vec::new(),
        });
    });
    settle(&mut rt);
    click(&mut rt, &format!("search-result/{OTHER}"));
    assert_eq!(rt.state.selected_thread.as_deref(), Some(OTHER));
    let mark = flash_key("a7");
    let (_, y) = rt.find(&mark).expect("the message is marked");
    assert!((40.0..700.0).contains(&y), "{y}");
    assert!(says(&rt, "Answer 7."));

    rt.update(|s, _| {
        let later = Instant::now() + Duration::from_secs(5);
        assert!(s.poll_flashed_item(later));
    });
    settle(&mut rt);
    assert!(rt.find(&mark).is_none() && says(&rt, "Answer 7."));
}

#[test]
fn settling_and_archiving_can_be_undone() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    let settled = |rt: &Runtime<AppState>| rt.state.thread_by_id(OTHER).unwrap().is_settled();
    let notice = |rt: &Runtime<AppState>| rt.state.notice_banner.clone().unwrap_or_default();
    let undo = |rt: &mut Runtime<AppState>| {
        rt.state.composer.focused = false;
        rt.update(|_, tx| tx.blur());
        let mut ev = KeyEvent::from(Key::Command('z'));
        ev.mods.cmd = true;
        rt.key(ev);
        settle(rt);
    };

    rt.update(|s, _| s.set_thread_settled(OTHER, true));
    settle(&mut rt);
    assert!(settled(&rt) && notice(&rt).contains("⌘Z"), "{}", notice(&rt));
    commands(&sent);
    undo(&mut rt);
    assert!(!settled(&rt));
    assert!(commands(&sent).iter().any(|cmd| matches!(
        cmd,
        ClientCommand::ChangeThread { thread_id, change: ThreadChange::Unsettle, .. } if thread_id == OTHER
    )));

    rt.update(|s, _| s.toggle_archive_thread_by_id(OTHER));
    settle(&mut rt);
    // The server takes it off the list, and puts it back.
    let told = |cmds: &[ClientCommand], what: ThreadChange| {
        cmds.iter().any(|cmd| matches!(
            cmd,
            ClientCommand::ChangeThread { thread_id, change, .. } if thread_id == OTHER && *change == what
        ))
    };
    assert!(told(&commands(&sent), ThreadChange::Archive));
    assert!(notice(&rt).contains("Thread archived") && notice(&rt).contains("⌘Z"));
    rt.update(|s, _| s.threads.retain(|t| t.id != OTHER));
    undo(&mut rt);
    assert!(told(&commands(&sent), ThreadChange::Restore));
}

#[test]
fn thread_context_menu_exposes_native_group_submenu() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    rt.update(|s, tx| {
        crate::ui::native_menus::open_thread_context_menu(s, OTHER.to_owned(), (300.0, 200.0), tx)
    });
    settle(&mut rt);
    let menu = rt.popup_menu().expect("native thread context menu");
    assert!(
        super::harness::popup_submenu(menu, "Add to group").is_some()
            || super::harness::popup_submenu(menu, "Move to group").is_some(),
        "native menu should expose cascading Group submenu"
    );
    rt.resolve_popup(None).unwrap();
}

#[test]
fn a_worktree_that_failed_is_not_the_end_of_the_message() {
    for button in ["worktree-setup-retry", "worktree-setup-to-draft"] {
        let (mut state, sent) = live();
        state.timelines.insert(MAIN.to_owned(), vec![user("u", "Port the renderer")]);
        state.worktree_setups.insert(
            MAIN.to_owned(),
            WorktreeSetupSnapshot {
                thread_id: MAIN.to_owned(),
                phase: "failed".to_owned(),
                base_ref: Some("origin/main".to_owned()),
                error: Some("fatal: the disk is full".to_owned()),
                ..WorktreeSetupSnapshot::default()
            },
        );
        let mut rt = runtime(state);
        assert!(says(&rt, "fatal: the disk is full"));
        click(&mut rt, button);
        let cmds = commands(&sent);
        if button == "worktree-setup-retry" {
            let retried = cmds
                .iter()
                .any(|cmd| matches!(cmd, ClientCommand::RetryPreparedRun { thread_id, .. } if thread_id == MAIN));
            assert!(retried, "Retry uses prepared-run.retry when the thread has a run id");
            assert_eq!(rt.state.selected_thread.as_deref(), Some(MAIN));
        } else {
            assert_ne!(rt.state.selected_thread.as_deref(), Some(MAIN), "{button}");
            let written = crate::composer_md::to_markdown(&rt.state.composer);
            assert_eq!(written.trim(), "Port the renderer");
            let draft = rt.state.selected_thread.clone().unwrap();
            assert!(rt.state.draft_thread_uses_worktree(&draft), "it makes a worktree again");
        }
    }
}

fn with_terminal() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.toggle_terminal();
    state.terminal_status = "running".to_owned();
    let rt = runtime(state);
    commands(&sent);
    (rt, sent)
}

fn closes(sent: &Receiver<ClientCommand>) -> usize {
    commands(sent).iter().filter(|cmd| matches!(cmd, ClientCommand::TerminalClose { .. })).count()
}

#[test]
fn hiding_the_terminal_keeps_its_session_and_ending_it_asks() {
    let (mut rt, sent) = with_terminal();
    click(&mut rt, "terminal-hide");
    assert!(rt.find("terminal-drawer").is_none());
    assert_eq!(closes(&sent), 0, "what runs in it runs on");

    let (mut rt, sent) = with_terminal();
    click(&mut rt, "terminal-tab-close/term-1");
    assert_eq!(closes(&sent), 0, "asked first");
    click(&mut rt, "terminal-end-cancel");
    assert!(rt.find("terminal-end-confirm").is_none() && rt.find("terminal-drawer").is_some());
    assert_eq!(closes(&sent), 0);
    click(&mut rt, "terminal-tab-close/term-1");
    click(&mut rt, "terminal-end-confirm");
    assert_eq!(closes(&sent), 1);
}

#[test]
fn the_terminal_is_as_tall_as_it_is_dragged_within_the_window() {
    let (mut rt, _sent) = with_terminal();
    let height = |rt: &Runtime<AppState>| rect_of(rt, "terminal-drawer").expect("a drawer").3;
    let before = height(&rt);
    drag(&mut rt, "terminal-resize-div", (0.0, -90.0));
    assert!((height(&rt) - before - 90.0).abs() < 2.0, "{before} to {}", height(&rt));
    drag(&mut rt, "terminal-resize-div", (0.0, -2000.0));
    assert!(height(&rt) <= 860.0 - 200.0, "the page keeps some room: {}", height(&rt));
    drag(&mut rt, "terminal-resize-div", (0.0, 2000.0));
    assert_eq!(height(&rt), TERMINAL_DRAWER_H[0]);

    assert!(rt.find("terminal-focus-ring").is_none());
    click(&mut rt, "ghostty-terminal-surface");
    assert!(rt.state.is_terminal_focused() && rt.find("terminal-focus-ring").is_some());
}

#[test]
fn a_file_is_saved_when_there_is_something_to_save() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Files);
    let mut rt = runtime(state);
    click(&mut rt, "file-edit");
    assert!(rt.state.file_editing);
    assert!(rt.find("file-done").is_some() && rt.find("file-discard").is_none());
    click(&mut rt, "file-save");
    assert!(rt.state.file_editing, "there is nothing to save");

    rt.update(|s, _| s.file_editor.text.push('x'));
    settle(&mut rt);
    assert!(rt.find("file-done").is_none() && rt.find("file-discard").is_some());
    assert!(rt.find("file-unsaved").is_some());
    // Taking it back leaves nothing to save again.
    rt.update(|s, _| {
        s.file_editor.text.pop();
    });
    settle(&mut rt);
    assert!(rt.find("file-unsaved").is_none());
    click(&mut rt, "file-done");
    assert!(!rt.state.file_editing);
}

#[test]
fn a_file_search_is_cleared_and_the_tree_is_dragged_wider() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Files);
    let mut rt = sized(state, (1700.0, 900.0));
    rt.update(|s, _| s.toggle_right_panel_maximized());
    settle(&mut rt);
    let clear = |rt: &Runtime<AppState>| rt.find("files-search-clear").is_some();
    assert!(!clear(&rt));
    click(&mut rt, "files-search-input");
    type_text(&mut rt, "main");
    assert!(clear(&rt), "before it was searched for, too");
    press(&mut rt, Key::Escape);
    assert!(rt.state.file_search_query.text.is_empty() && !clear(&rt));
    type_text(&mut rt, "main");
    click(&mut rt, "files-search-clear");
    assert!(rt.state.file_search_query.text.is_empty());

    let width = |rt: &Runtime<AppState>| rect_of(rt, "files-tree-pane").expect("a tree").2;
    let before = width(&rt);
    drag(&mut rt, "files-tree-resize-div", (80.0, 0.0));
    assert!((width(&rt) - before - 80.0).abs() < 2.0, "{before} to {}", width(&rt));
    drag(&mut rt, "files-tree-resize-div", (-3000.0, 0.0));
    assert!((100.0..=before).contains(&width(&rt)), "{}", width(&rt));
    drag(&mut rt, "files-tree-resize-div", (3000.0, 0.0));
    let panel = rt.state.right_panel_w.get();
    assert!(width(&rt) <= panel - 200.0, "the file keeps some room: {} of {panel}", width(&rt));
}

#[test]
fn a_picture_is_found_by_the_thread_it_is_from() {
    let (mut state, sent) = live();
    let shot = "/tmp/shots/panel.png";
    let cache_key = AppState::media_preview_key(OTHER, shot);
    let arrives = |state: &mut AppState| {
        state.apply_event(ClientEvent::ThreadItemUpserted {
            thread_id: OTHER.to_owned(),
            item: Box::new(agent("a", &format!("Look:\n\n![The panel]({shot})\n"))),
            run_id: None,
        });
        commands(&sent).iter().any(
            |cmd| matches!(cmd, ClientCommand::FetchAssetImage { cache_key: key, .. } if *key == cache_key),
        )
    };
    state.timelines.insert(OTHER.to_owned(), vec![user("u", "Show me")]);
    assert!(!arrives(&mut state), "nobody looks at it");
    state.open_right_panel_side_chat(MAIN, OTHER.to_owned(), "Aside".to_owned(), false);
    assert!(arrives(&mut state), "a side chat's are loaded as they come");
    let png = rune_codecs::png::encode_rgba8(120, 80, &[90; 120 * 80 * 4]).expect("a picture");
    state.apply_event(ClientEvent::AssetImageLoaded { cache_key: cache_key.clone(), bytes: png });
    let _ = state.attachment_previews[&cache_key].wait();
    assert_eq!(state.selected_thread.as_deref(), Some(MAIN), "another one is open in the window");

    let mut own =
        Runtime::new(state, crate::ui::popout::popout_thread_view, (760.0, 680.0), Env::new(true, 1.0));
    own.set_window_key(Some(&crate::ui::popout::popout_window_key(OTHER)));
    settle(&mut own);
    let shown = own.elements();
    let picture = shown.iter().find(|e| e.label.as_deref() == Some("The panel")).expect("a picture");
    assert!(picture.rect[3] >= 70.0, "not a stand-in for it: {:?}", picture.rect);
}

#[test]
fn blank_diff_lines_render_without_panicking() {
    let item = TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
        id: "fc-blank".to_owned(),
        file_name: "src/lib.rs".to_owned(),
        additions: 1,
        deletions: 1,
        diff_str: Some("@@ -1,3 +1,3 @@\n\n-old café\n+new café\n".to_owned()),
        old_str: None,
        new_str: None,
        diff_from: None,
        started_at: None,
        updated_at: None,
    }));
    let rt = showing(vec![user("u-blank", "Edit"), item]);
    assert!(says(&rt, "src/lib.rs"));
}

#[test]
fn switching_environments_clears_sidebar_search_without_leaking_query() {
    let (mut state, sent) = live();
    state.search = TextEdit::new("secret-query");
    state.sync_sidebar_search();
    while sent.try_recv().is_ok() {}
    let mut other_env = state.environment.clone();
    other_env.environment_id = "env-other".to_owned();
    other_env.label = "Other Host".to_owned();
    state.apply_event(ClientEvent::Connected {
        base_url: "http://127.0.0.1:4884".to_owned(),
        bearer_token: "tok".to_owned(),
        descriptor: Box::new(other_env),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    });
    assert!(state.search.text.is_empty());
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::SearchThreads { .. })),
        "must not leak previous server's search query to the new server"
    );
}

#[test]
fn manual_reopen_invalidates_stale_undo_so_earlier_thread_is_not_reopened() {
    let (mut state, _) = live();
    state.set_thread_settled(MAIN, true);
    state.set_thread_settled(OTHER, true);
    let undo_id = state.notice_banner_undo_id.unwrap();
    // Manually reopen OTHER; clicking Undo bound to OTHER must NOT reopen MAIN.
    state.set_thread_settled(OTHER, false);
    assert!(!state.undo_sidebar_entry_by_id(undo_id));
    assert!(state.thread_by_id(MAIN).unwrap().is_settled());
}

#[test]
fn terminal_closed_stream_still_asks_before_ending_and_restart_or_escape_clears_confirm() {
    let (mut state, sent) = live();
    state.terminal_open = true;
    state.terminal_attached_thread = Some(MAIN.to_owned());
    state.terminal_status = "closed".to_owned();
    state.ask_end_terminal();
    assert!(state.is_confirming_end_terminal());
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::TerminalClose { .. }))
    );

    // Restarting invalidates the armed confirmation.
    state.restart_terminal();
    assert!(!state.is_confirming_end_terminal());
}

#[test]
fn branch_filter_enter_honors_custom_unlisted_name_over_substring_match() {
    let (mut state, sent) = live();
    state.vcs_status = Some(crate::protocol::VcsStatus {
        is_repo: true,
        ..Default::default()
    });
    state.vcs_refs = (0..50)
        .map(|i| crate::protocol::VcsRef {
            name: if i == 0 {
                "release/90".to_owned()
            } else {
                format!("branch-{i}")
            },
            current: i == 1,
            is_default: false,
        })
        .collect();
    state.open_right_panel_details();
    let mut rt = runtime(state);
    click(&mut rt, "vcs-ref-filter");
    type_text(&mut rt, "release/9");
    press(&mut rt, Key::Enter);
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::SwitchVcsRef { ref_name, .. } if ref_name == "release/9"
    )));
}

#[test]
fn cmd_z_undoes_settling_across_composer_drafts_sidebar_menus_and_offline() {
    let (mut state, sent) = live();
    state.threads.retain(|t| t.id == MAIN || t.id == OTHER);
    // Keep a saved draft in OTHER so settling MAIN advances into a thread with a non-empty draft.
    state.select_thread(OTHER.to_owned());
    state.composer = rune::TextEdit::new("keep my saved draft");
    state.select_thread(MAIN.to_owned());
    let mut rt = runtime(state);
    let cmd_key = |rt: &mut Runtime<AppState>, ch: char, shift: bool| {
        rt.key(super::harness::key_ev(Key::Command(ch), true, shift, false));
        settle(rt);
    };
    let is_settled = |rt: &Runtime<AppState>, id: &str| {
        rt.state.thread_by_id(id).unwrap().is_settled()
    };

    // 1. Focus composer on MAIN and settle via ⇧⌘S -> advances to OTHER (which has a restored draft).
    //    Pressing ⌘Z immediately must undo settling MAIN without touching OTHER's restored draft.
    click(&mut rt, "composer-input");
    commands(&sent);
    cmd_key(&mut rt, 's', true);
    assert!(is_settled(&rt, MAIN));
    assert_eq!(rt.state.selected_thread.as_deref(), Some(OTHER));
    assert!(rt.state.composer.focused);
    assert_eq!(rt.state.composer.text, "keep my saved draft");
    cmd_key(&mut rt, 'z', false);
    assert!(!is_settled(&rt, MAIN), "⌘Z must undo settle even when next thread restored a draft");
    assert_eq!(
        rt.state.composer.text, "keep my saved draft",
        "⌘Z must leave restored draft untouched"
    );
    assert!(commands(&sent).iter().any(|cmd| matches!(
        cmd,
        ClientCommand::ChangeThread { thread_id, change: ThreadChange::Unsettle, .. } if thread_id == MAIN
    )));
    // ⇧⌘Z redoes settling MAIN.
    cmd_key(&mut rt, 'z', true);
    assert!(is_settled(&rt, MAIN), "⇧⌘Z must redo settling MAIN");
    cmd_key(&mut rt, 'z', false);
    assert!(!is_settled(&rt, MAIN));

    // 2. Actively type in OTHER's composer, then settle MAIN from the thread context menu:
    //    settling blurs the composer so ⌘Z undoes settling MAIN and leaves the typed draft intact.
    click(&mut rt, "composer-input");
    type_text(&mut rt, " plus edit");
    assert_eq!(rt.state.composer.text, "keep my saved draft plus edit");
    rt.update(|s, tx| {
        crate::ui::native_menus::open_thread_context_menu(s, MAIN.to_owned(), (120.0, 180.0), tx);
    });
    settle(&mut rt);
    rt.resolve_popup(Some("settle")).unwrap();
    settle(&mut rt);
    assert!(is_settled(&rt, MAIN));
    assert!(!rt.state.composer.focused);
    cmd_key(&mut rt, 'z', false);
    assert!(!is_settled(&rt, MAIN), "⌘Z must undo context-menu settle");
    assert_eq!(rt.state.composer.text, "keep my saved draft plus edit");

    // 3. Once the user edits text in the composer AFTER settling, ⌘Z belongs to the composer.
    rt.update(|s, tx| {
        crate::ui::native_menus::open_thread_context_menu(s, MAIN.to_owned(), (120.0, 180.0), tx);
    });
    settle(&mut rt);
    rt.resolve_popup(Some("settle")).unwrap();
    settle(&mut rt);
    assert!(is_settled(&rt, MAIN));
    click(&mut rt, "composer-input");
    type_text(&mut rt, "!");
    assert!(rt.state.composer.text.ends_with('!'));
    cmd_key(&mut rt, 'z', false);
    assert!(!rt.state.composer.text.ends_with('!'), "first ⌘Z undoes typed text");
    cmd_key(&mut rt, 'z', false);
    assert!(
        is_settled(&rt, MAIN),
        "spamming ⌘Z inside an edited composer must not undo settled thread"
    );

    // 4. Settling the only remaining active thread via ⇧⌘S while composer has typed edits
    //    blurs the composer so ⌘Z immediately undoes the settle.
    rt.update(|s, _| {
        for t in &mut s.threads {
            if t.id != OTHER {
                t.settled_override = Some("settled".into());
                t.settled_at = Some(AT.into());
            }
        }
    });
    settle(&mut rt);
    click(&mut rt, "composer-input");
    type_text(&mut rt, "?");
    let before_text = rt.state.composer.text.clone();
    cmd_key(&mut rt, 's', true);
    assert!(is_settled(&rt, OTHER));
    assert_eq!(rt.state.selected_thread.as_deref(), Some(OTHER));
    assert!(!rt.state.composer.focused);
    cmd_key(&mut rt, 'z', false);
    assert!(!is_settled(&rt, OTHER), "⌘Z must undo settling the last active thread");
    assert_eq!(rt.state.composer.text, before_text);

    // 5. Offline queued settle still supports ⌘Z undo.
    rt.update(|s, _| {
        s.connection = ConnectionState::Offline {
            label: "This computer".to_owned(),
            detail: "offline".to_owned(),
        };
    });
    settle(&mut rt);
    cmd_key(&mut rt, 's', true);
    assert!(is_settled(&rt, OTHER));
    assert!(rt.state.can_undo_sidebar_group());
    cmd_key(&mut rt, 'z', false);
    assert!(!is_settled(&rt, OTHER), "⌘Z must undo an offline queued settle");
}

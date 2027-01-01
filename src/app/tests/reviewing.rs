#![forbid(unsafe_code)]

//! Reviews arrive as they were written: on the lines they are about, once, and never half.

use std::sync::mpsc::Receiver;

use rune_kit::diff::{LineRange, LineRef, Side};
use serde_json::json;

use super::harness::{
    self, click, commands, connected_state, forget, info, key_ev, popup_has_item, press, runtime,
    says, settle, sized,
};
use super::integrity::{OTHER_PR, apply};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{
    PullRequestActor, ReviewComment, ReviewPosition, ReviewSide, ReviewVerdict,
};

const DIALOG: &str = "confirm-pr-review-dialog";
const SEND: &str = "confirm-pr-review-send";
const PATCH: &str = "\
diff --git a/src/old.rs b/src/new.rs
similarity index 80%
rename from src/old.rs
rename to src/new.rs
--- a/src/old.rs
+++ b/src/new.rs
@@ -1,4 +1,4 @@
 one
-two
+2
 three
 four
@@ -20,2 +20,3 @@
 twenty
+more
 last
";

fn everything() -> serde_json::Value {
    json!({
        "actions": ["merge", "close", "reopen"],
        "verdicts": ["comment", "approve", "request-changes"],
        "comment": true,
        "resolve": true,
    })
}

fn detail_of(head: &str, state: &str, viewer: serde_json::Value) -> Box<PullRequestDetail> {
    let mut detail = super::integrity::detail(OTHER_PR, viewer);
    detail.head_sha = Some(head.to_owned());
    detail.state = state.to_owned();
    if let Some(caps) = detail.capabilities.as_mut() {
        caps.actions = ["merge", "close", "reopen"].map(str::to_owned).to_vec();
        caps.review = serde_json::from_value(json!({
            "inlineComment": true,
            "rangeComment": true,
            "verdicts": ["comment", "approve", "request-changes"],
            "reply": true,
            "resolve": true,
        }))
        .expect("capabilities");
    }
    detail
}

/// The page with a teammate's pull request open on its files, as `viewer` may use it.
fn page(viewer: serde_json::Value) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.switch_tab(WorkspaceTab::PullRequests);
    for entry in state.pull_requests.iter_mut().filter(|p| p.number == 415) {
        entry.review_decision = Some("review-required".to_owned());
        entry.viewer_review_requested = true;
        entry.author = Some(Box::new(PullRequestActor { login: "someone-else".to_owned(), name: None }));
    }
    let entry = state.pull_requests.iter().find(|p| p.number == 415).cloned().expect("listed");
    state.open_pull_request_entry(&entry);
    let mut rt = runtime(state);
    detail_is(&mut rt, "abc", "open", viewer);
    rt.update(|s, _| s.set_pr_view_tab(PrViewTab::Files));
    diff_is(&mut rt, PATCH);
    rt.update(|s, _| s.active_pr_view.as_mut().expect("a view").set_diff_collapsed_all(false));
    settle(&mut rt);
    forget(&sent);
    (rt, sent)
}

fn detail_is(rt: &mut Runtime<AppState>, head: &str, state: &str, viewer: serde_json::Value) {
    let detail = detail_of(head, state, viewer);
    apply(rt, ClientEvent::PullRequestDetailLoaded { key: OTHER_PR.to_owned(), detail });
}

fn diff_is(rt: &mut Runtime<AppState>, patch: &str) {
    let diff = PullRequestDiffResult { patch: patch.to_owned(), ..Default::default() };
    apply(rt, ClientEvent::PullRequestDiffLoaded { key: OTHER_PR.to_owned(), diff });
}

fn new(line: u32) -> LineRef {
    LineRef::new(Side::New, line)
}

fn old(line: u32) -> LineRef {
    LineRef::new(Side::Old, line)
}

fn start(rt: &mut Runtime<AppState>, start: LineRef, end: LineRef) {
    rt.update(move |s, tx| {
        s.start_line_comment(LineRange { file: 0, start, end });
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

/// Writes a comment on a line and adds it to the review.
fn comment(rt: &mut Runtime<AppState>, at: LineRef, words: &str) {
    start(rt, at, at);
    type_in(rt, words);
    click(rt, "pr-line-comment-add");
}

fn send_key(rt: &mut Runtime<AppState>) {
    rt.key(key_ev(Key::Enter, true, false, false));
    settle(rt);
}

#[derive(Debug, PartialEq)]
struct Sent {
    verdict: ReviewVerdict,
    body: String,
    comments: Vec<ReviewComment>,
    head: Option<String>,
}

fn reviews(sent: &Receiver<ClientCommand>) -> Vec<Sent> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::SubmitPullRequestReview {
                verdict, body, comments, expected_head_sha: head, ..
            } => Some(Sent { verdict, body, comments, head }),
            _ => None,
        })
        .collect()
}

fn actions(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::RunPullRequestAction { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

fn unsent(rt: &Runtime<AppState>) -> Vec<String> {
    rt.state.pr_reviews.comments(OTHER_PR).iter().map(|c| c.body.text.to_string()).collect()
}

fn done(rt: &mut Runtime<AppState>) {
    let event = ClientEvent::PullRequestActionDone {
        key: OTHER_PR.to_owned(),
        message: "Done".to_owned(),
        summary: None,
        merge: None,
    };
    apply(rt, event);
}

fn failed(rt: &mut Runtime<AppState>, error: &str) {
    let event = ClientEvent::PullRequestActionFailed {
        key: OTHER_PR.to_owned(),
        error: error.to_owned(),
    };
    apply(rt, event);
}

#[test]
fn comments_go_out_with_the_review_on_the_lines_they_were_written_on() {
    let (mut rt, sent) = page(everything());
    comment(&mut rt, old(2), "gone");
    comment(&mut rt, new(3), "same");
    // Picked from the bottom up.
    start(&mut rt, new(21), new(20));
    type_in(&mut rt, "both");
    send_key(&mut rt);
    assert!(!rt.state.pr_reviews.is_writing(), "⌘↩ adds the comment");
    assert_eq!(reviews(&sent), [], "nothing is sent by writing it");

    click(&mut rt, "pr-page-review");
    click(&mut rt, "confirm-pr-review-as/request-changes");
    rt.update(|s, _| s.review_summary().text = "Not yet".into());
    settle(&mut rt);
    click(&mut rt, SEND);
    let on = |position, start_position, body: &str| ReviewComment {
        path: "src/new.rs".to_owned(),
        old_path: Some("src/old.rs".to_owned()),
        position,
        start_position,
        body: body.to_owned(),
    };
    let context = |old_line, new_line| ReviewPosition::Context {
        old_line,
        new_line,
        side: ReviewSide::Right,
    };
    assert_eq!(
        reviews(&sent),
        [Sent {
            verdict: ReviewVerdict::RequestChanges,
            body: "Not yet".to_owned(),
            comments: vec![
                on(ReviewPosition::Deleted { old_line: 2 }, None, "gone"),
                on(context(3, 3), None, "same"),
                on(ReviewPosition::Added { new_line: 21 }, Some(context(20, 20)), "both"),
            ],
            head: Some("abc".to_owned()),
        }]
    );
}

#[test]
fn the_plus_by_a_line_opens_a_field_that_is_typed_in() {
    let (mut rt, _sent) = page(everything());
    let plus = |rt: &Runtime<AppState>| {
        rt.elements().into_iter().filter(|e| e.key.as_deref() == Some("plus")).collect::<Vec<_>>()
    };
    let first = plus(&rt).first().expect("a line can be commented on").rect;
    // It shows while the pointer is on its line.
    rt.pointer_move(first[0] + 8.0, first[1] + 8.0);
    settle(&mut rt);
    harness::click_rect(&mut rt, first);
    settle(&mut rt);
    assert!(rt.find(LINE_COMMENT_FIELD).is_some());
    type_in(&mut rt, "here");
    assert_eq!(unsent(&rt), ["here"]);
    assert_eq!(rt.state.pr_reviews.comments(OTHER_PR)[0].place(), "src/new.rs:1");

    let (rt, _sent) = page(json!({ "actions": [], "verdicts": ["comment"], "comment": false }));
    assert!(plus(&rt).is_empty(), "nothing offers what the host would refuse");
}

#[test]
fn lines_of_two_hunks_become_a_comment_on_the_last_one() {
    let (mut rt, _sent) = page(everything());
    start(&mut rt, new(2), new(21));
    let comments = rt.state.pr_reviews.comments(OTHER_PR);
    assert_eq!(comments[0].place(), "src/new.rs:21");

    // So do several lines on a host that takes comments on one.
    let mut detail = detail_of("abc", "open", everything());
    if let Some(review) = detail.capabilities.as_mut().and_then(|c| c.review.as_mut()) {
        review.range_comment = Some(false);
    }
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: OTHER_PR.to_owned(), detail });
    start(&mut rt, new(1), new(3));
    assert_eq!(rt.state.pr_reviews.comments(OTHER_PR)[0].place(), "src/new.rs:3");
}

#[test]
fn a_comment_stays_until_it_is_removed_and_an_empty_one_leaves_nothing() {
    let (mut rt, sent) = page(everything());
    start(&mut rt, new(2), new(2));
    assert!(info(&rt, "pr-line-comment-add").disabled);
    press(&mut rt, Key::Escape);
    assert!(!rt.state.pr_reviews.is_writing());
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR));

    start(&mut rt, new(2), new(2));
    type_in(&mut rt, "why");
    press(&mut rt, Key::Escape);
    assert_eq!(unsent(&rt), ["why"], "Escape closes the field and keeps what it says");
    assert!(says(&rt, "Not sent yet"));
    assert!(rt.state.unsaved_work_items(true).iter().any(|item| item.contains("review")));

    start(&mut rt, new(2), new(2));
    type_in(&mut rt, "!");
    assert_eq!(unsent(&rt).len(), 1, "the same line opens the same comment");
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Chat));
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    assert_eq!(unsent(&rt).len(), 1, "it is there after going elsewhere");

    let id = rt.state.pr_reviews.comments(OTHER_PR)[0].id.clone();
    click(&mut rt, &format!("pr-line-comment-remove/{id}"));
    assert!(unsent(&rt).is_empty());
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR));
    assert_eq!(reviews(&sent), []);
}

#[test]
fn return_in_a_comment_writes_a_line_and_starts_no_agent() {
    let (mut rt, sent) = page(everything());
    start(&mut rt, new(2), new(2));
    type_in(&mut rt, "o");
    press(&mut rt, Key::Enter);
    type_in(&mut rt, "o");
    assert_eq!(unsent(&rt), ["o\no"]);
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);
    send_key(&mut rt);
    assert_eq!(unsent(&rt), ["o\no"]);
    let launched = commands(&sent).iter().any(|c| matches!(c, ClientCommand::LaunchThread(_)));
    assert!(!launched, "⌘↩ only adds the comment");
}

#[test]
fn a_push_holds_the_review_back_until_its_lines_are_found_again() {
    let (mut rt, sent) = page(everything());
    comment(&mut rt, new(2), "this");
    comment(&mut rt, new(21), "that");
    click(&mut rt, "pr-page-review");
    detail_is(&mut rt, "def", "open", everything());
    assert!(says(&rt, "Checking the lines you commented on…"));
    assert!(info(&rt, SEND).disabled);
    send_key(&mut rt);
    assert_eq!(reviews(&sent), [], "nothing is known about the new lines yet");

    diff_is(&mut rt, &PATCH.replace("+2\n", "+II\n"));
    assert!(info(&rt, SEND).disabled);
    assert!(says(&rt, "These lines changed since you wrote this."));
    let ids: Vec<String> =
        rt.state.pr_reviews.comments(OTHER_PR).iter().map(|c| c.id.clone()).collect();
    assert_eq!(
        rt.state.pr_reviews.comments(OTHER_PR).iter().map(|c| c.outdated).collect::<Vec<_>>(),
        [true, false]
    );
    click(&mut rt, &format!("confirm-pr-review-move/{}", ids[0]));
    assert_eq!(rt.state.review_summary().text, "`src/new.rs:2`: this");
    click(&mut rt, SEND);
    let sent = reviews(&sent);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].head.as_deref(), Some("def"));
    assert_eq!(sent[0].comments.len(), 1);
    assert_eq!(sent[0].body, "`src/new.rs:2`: this");
}

#[test]
fn a_comment_being_written_when_its_line_goes_is_kept() {
    let (mut rt, _sent) = page(everything());
    start(&mut rt, new(2), new(2));
    type_in(&mut rt, "wait");
    diff_is(&mut rt, PATCH);
    assert!(rt.state.pr_reviews.is_writing(), "the same lines go on being written about");
    assert!(rt.find(LINE_COMMENT_FIELD).is_some(), "the file it is in stays open");
    diff_is(&mut rt, &PATCH.replace("+2\n", "+II\n"));
    assert!(!rt.state.pr_reviews.is_writing());
    assert_eq!(unsent(&rt), ["wait"]);
}

#[test]
fn a_review_that_fails_is_still_there_and_one_that_arrives_is_gone() {
    let (mut rt, sent) = page(everything());
    comment(&mut rt, new(2), "why");
    click(&mut rt, "pr-page-review");
    click(&mut rt, SEND);
    assert_eq!(reviews(&sent).len(), 1);
    assert!(says(&rt, "Sending…"));
    send_key(&mut rt);
    assert_eq!(reviews(&sent), [], "it is sent once");

    failed(&mut rt, "The branch moved.");
    assert!(rt.find(DIALOG).is_some() && says(&rt, "The branch moved."));
    assert_eq!(unsent(&rt), ["why"]);
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { fresh: true, .. })),
        "it may have been pushed to",
    );

    send_key(&mut rt);
    assert_eq!(reviews(&sent).len(), 1);
    done(&mut rt);
    assert!(rt.find(DIALOG).is_none());
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR));
    let entry = rt.state.pull_requests.iter().find(|p| p.number == 415).expect("listed");
    assert!(!entry.viewer_review_requested);
}

#[test]
fn a_review_on_its_way_is_not_changed_and_says_when_it_fails() {
    let (mut rt, sent) = page(everything());
    comment(&mut rt, new(2), "why");
    click(&mut rt, "pr-page-review");
    click(&mut rt, SEND);
    press(&mut rt, Key::Escape);
    assert!(rt.find(DIALOG).is_none(), "it can be left to itself");
    start(&mut rt, new(3), new(3));
    assert!(!rt.state.pr_reviews.is_writing(), "a comment would miss it");
    let id = rt.state.pr_reviews.comments(OTHER_PR)[0].id.clone();
    assert!(rt.find(&format!("pr-line-comment-remove/{id}")).is_none());
    // Its view is dropped when its tab closes, and a new one opens.
    let entry = rt.state.pull_requests.iter().find(|p| p.number == 415).cloned().expect("listed");
    rt.update(move |s, _| {
        s.active_pr_view = None;
        s.cached_pr_views.clear();
        s.open_pull_request_entry(&entry);
    });
    assert!(rt.state.active_pr_view.as_ref().is_some_and(|v| v.action_busy.is_some()));
    done(&mut rt);
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR), "it isn't offered to be sent again");
    forget(&sent);

    let (mut rt, _sent) = page(everything());
    comment(&mut rt, new(2), "why");
    click(&mut rt, "pr-page-review");
    click(&mut rt, SEND);
    press(&mut rt, Key::Escape);
    failed(&mut rt, "No answer.");
    assert!(says(&rt, "No answer."), "with the dialog closed, a message says it");
    assert_eq!(unsent(&rt), ["why"]);
}

#[test]
fn a_review_says_something_and_only_what_the_viewer_may() {
    let (mut rt, sent) = page(everything());
    click(&mut rt, "pr-page-review");
    assert!(info(&rt, SEND).disabled, "a comment has to say something");
    click(&mut rt, "confirm-pr-review-as/request-changes");
    assert!(info(&rt, SEND).disabled);
    click(&mut rt, "confirm-pr-review-as/approve");
    assert!(!info(&rt, SEND).disabled);
    click(&mut rt, "confirm-pr-review-close");
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR));
    assert_eq!(reviews(&sent), []);

    // One's own pull request.
    let (mut rt, sent) = page(json!({ "actions": [], "verdicts": ["comment"], "comment": true }));
    assert!(info(&rt, "pr-page-approve").disabled);
    click(&mut rt, "pr-page-review");
    assert!(rt.find("confirm-pr-review-as/approve").is_none());
    type_in(&mut rt, "Ready for a look");
    send_key(&mut rt);
    assert_eq!(reviews(&sent)[0].verdict, ReviewVerdict::Comment);

    // Nothing at all.
    let (mut rt, _sent) = page(json!({ "actions": [], "verdicts": [], "comment": false }));
    assert!(rt.find("pr-page-review").is_none() && rt.find("pr-page-more").is_none());
    start(&mut rt, new(2), new(2));
    assert!(!rt.state.pr_reviews.is_writing());
}

#[test]
fn approve_goes_at_once_unless_something_is_written() {
    let (mut rt, sent) = page(everything());
    click(&mut rt, "pr-page-approve");
    let approved = reviews(&sent);
    assert_eq!((approved.len(), approved[0].verdict), (1, ReviewVerdict::Approve));
    failed(&mut rt, "No answer.");

    comment(&mut rt, new(2), "small thing");
    forget(&sent);
    click(&mut rt, "pr-page-approve");
    assert_eq!(reviews(&sent), [], "the comment would be left behind");
    assert!(rt.find(DIALOG).is_some());
    send_key(&mut rt);
    let sent = reviews(&sent);
    assert_eq!((sent[0].verdict, sent[0].comments.len()), (ReviewVerdict::Approve, 1));
}

#[test]
fn a_pull_request_closes_after_a_question_and_opens_again() {
    let (mut rt, sent) = page(everything());
    click(&mut rt, "pr-page-more");
    assert!(popup_has_item(rt.popup_menu().expect("a menu"), "review"));
    harness::pick_popup(&mut rt, "close");
    assert!(says(&rt, "Close #415 without merging?"));
    press(&mut rt, Key::Escape);
    assert!(rt.find("confirm-pr-close-dialog").is_none());
    assert!(actions(&sent).is_empty());

    click(&mut rt, "pr-page-more");
    harness::pick_popup(&mut rt, "close");
    click(&mut rt, "confirm-pr-close-btn");
    assert_eq!(actions(&sent), ["close"]);
    done(&mut rt);
    let state = |rt: &Runtime<AppState>| {
        let listed = rt.state.pull_requests.iter().find(|p| p.number == 415).expect("listed");
        let view = rt.state.active_pr_view.as_ref().and_then(|v| v.detail.as_ref());
        (listed.state.clone(), view.expect("loaded").state.clone())
    };
    assert_eq!(state(&rt), ("closed".to_owned(), "closed".to_owned()));
    assert!(rt.find("pr-page-review").is_none(), "only an open one is reviewed");
    forget(&sent);

    click(&mut rt, "pr-page-reopen");
    assert_eq!(actions(&sent), ["reopen"]);
    done(&mut rt);
    assert_eq!(state(&rt), ("open".to_owned(), "open".to_owned()));
}

#[test]
fn an_unsent_review_of_a_closed_pull_request_can_be_read_and_removed() {
    let (mut rt, sent) = page(everything());
    comment(&mut rt, new(2), "late");
    detail_is(&mut rt, "abc", "merged", everything());
    rt.update(|s, _| {
        s.pull_requests.iter_mut().filter(|p| p.number == 415).for_each(|p| {
            p.state = "merged".to_owned();
        });
    });
    settle(&mut rt);
    click(&mut rt, "pr-page-review");
    assert!(says(&rt, "This pull request is merged."));
    send_key(&mut rt);
    assert_eq!(reviews(&sent), []);
    let id = rt.state.pr_reviews.comments(OTHER_PR)[0].id.clone();
    click(&mut rt, &format!("confirm-pr-review-remove/{id}"));
    click(&mut rt, "confirm-pr-review-close");
    assert!(!rt.state.pr_reviews.is_started(OTHER_PR));
}

#[test]
fn the_buttons_fit_the_smallest_window() {
    let mut state = harness::scene("pr-line-comment");
    state.connection = connected_state();
    state.pr_page_detail_open = true;
    let rt = sized(state, 940.0, 620.0);
    for key in ["pr-page-merge", "pr-page-approve", "pr-page-review", "pr-page-more", "pr-thread-send"] {
        let (x, y, w, h) = harness::rect_of(&rt, key).unwrap_or_else(|| panic!("{key}"));
        assert!(x >= 0.0 && x + w <= 940.0 && y + h <= 620.0, "{key} at {x} {w}");
    }
}

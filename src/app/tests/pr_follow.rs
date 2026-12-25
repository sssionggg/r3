#![forbid(unsafe_code)]

//! Pull requests on screen are read again when the server says so, and while checks run.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use serde_json::json;

use super::integrity::{OTHER_PR, PR, active, apply, commands, detail, drawer, may_all};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::PullRequestRefresh;

fn refresh(value: serde_json::Value) -> ClientEvent {
    ClientEvent::PullRequestsChanged(Box::new(PullRequestRefresh::from_wire(&value).unwrap()))
}

fn about(number: u64, reason: &str) -> ClientEvent {
    refresh(json!({ "revision": 2, "reason": reason, "scope": {
        "reference": { "projectId": "p", "repository": "t3tools/t3code", "number": number },
    } }))
}

/// What r3 asks for once `seconds` have gone by: `view` with or without comments, `checks`, or
/// `lists`.
fn asked_at(
    rt: &mut Runtime<AppState>,
    sent: &Receiver<ClientCommand>,
    now: Instant,
) -> Vec<&'static str> {
    rt.update(move |s, tx| {
        s.poll_pull_requests(now, tx);
    });
    let mut asked: Vec<&str> = commands(sent)
        .iter()
        .filter_map(|command| match command {
            ClientCommand::LoadPullRequestDetail { include_activity: true, fresh: true, .. } => {
                Some("view with comments")
            }
            ClientCommand::LoadPullRequestDetail { fresh: true, .. } => Some("view"),
            ClientCommand::LoadPullRequestChecks { .. } => Some("checks"),
            ClientCommand::LoadPullRequests { .. } => Some("lists"),
            _ => None,
        })
        .collect();
    asked.dedup();
    asked
}

fn asked(rt: &mut Runtime<AppState>, sent: &Receiver<ClientCommand>, seconds: f64) -> Vec<&'static str> {
    asked_at(rt, sent, Instant::now() + Duration::from_secs_f64(seconds))
}

fn with_checks(status: &str, observed_at: f64) -> Box<PullRequestDetail> {
    let mut loaded = detail(PR, may_all());
    loaded.observed_at = Some(observed_at);
    loaded.checks = serde_json::from_value(json!([{ "name": "test", "status": status }])).unwrap();
    loaded
}

/// The drawer with a pull request whose checks have this status, on a server that reads them by
/// themselves.
fn drawer_with(status: &str) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut rt, sent) = drawer(may_all());
    rt.update(|s, _| {
        s.window_focused = true;
        s.environment.capabilities.pull_request_checks = Some(true);
    });
    let event =
        ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: with_checks(status, 1.0) };
    apply(&mut rt, event);
    commands(&sent);
    (rt, sent)
}

fn checks_read(rt: &mut Runtime<AppState>, value: serde_json::Value) {
    let checks = serde_json::from_value(value).unwrap();
    apply(rt, ClientEvent::PullRequestChecksLoaded { key: PR.to_owned(), checks });
}

#[test]
fn a_change_to_the_open_pull_request_is_read_a_moment_later() {
    let (mut rt, sent) = drawer_with("success");
    assert!(rt.state.is_active_pr_on_screen());
    apply(&mut rt, about(1, "mutation"));
    assert_eq!(asked(&mut rt, &sent, 10.0), ["lists"], "another one, so only the lists");
    let before = Instant::now();
    rt.update(|s, _| s.apply_event(about(3795, "turn")));
    assert_eq!(
        asked_at(&mut rt, &sent, before + Duration::from_millis(100)),
        Vec::<&str>::new(),
        "r3 may be reading it already"
    );
    assert_eq!(asked(&mut rt, &sent, 10.0), ["view with comments"]);
    assert!(!active(&rt).loading, "nobody asked, so nothing says that it loads");
    assert_eq!(asked(&mut rt, &sent, 20.0), Vec::<&str>::new());

    // Reading it for another reason does as well.
    rt.update(|s, _| {
        s.apply_event(about(3795, "turn"));
        s.refresh_active_pr_detail();
    });
    commands(&sent);
    assert_eq!(asked(&mut rt, &sent, 10.0), Vec::<&str>::new());

    // Out of sight it waits.
    rt.update(|s, _| {
        s.apply_event(about(3795, "turn"));
        s.close_right_panel();
    });
    assert!(!rt.state.is_active_pr_on_screen());
    assert_eq!(asked(&mut rt, &sent, 10.0), Vec::<&str>::new());
}

#[test]
fn lists_are_read_again_at_a_calm_pace() {
    let (mut rt, sent) = drawer_with("success");
    rt.update(|s, _| s.close_right_panel());
    apply(&mut rt, about(1, "turn"));
    assert_eq!(asked(&mut rt, &sent, 10.0), Vec::<&str>::new(), "nothing was pushed");
    apply(&mut rt, about(1, "turn-pushed"));
    assert_eq!(asked(&mut rt, &sent, 10.0), ["lists"]);
    apply(&mut rt, about(1, "turn-pushed"));
    assert_eq!(asked(&mut rt, &sent, 60.0), Vec::<&str>::new(), "only a count shows here");
    assert_eq!(asked(&mut rt, &sent, 80.0), ["lists"]);
}

#[test]
fn running_checks_are_followed_while_the_user_looks() {
    let (mut rt, sent) = drawer_with("pending");
    assert_eq!(asked(&mut rt, &sent, 40.0), Vec::<&str>::new());
    assert_eq!(asked(&mut rt, &sent, 50.0), ["checks"]);
    assert_eq!(asked(&mut rt, &sent, 60.0), Vec::<&str>::new());
    checks_read(&mut rt, json!({ "observedAt": 0.5, "state": "open", "checks": [] }));
    assert_eq!(active(&rt).detail.as_ref().unwrap().checks.len(), 1, "older than what shows");
    let failed = json!([{ "name": "test", "status": "failure" }]);
    checks_read(&mut rt, json!({ "observedAt": 2.0, "state": "open", "checks": failed }));
    assert_eq!(active(&rt).detail.as_ref().unwrap().checks[0].status, "failure");
    let listed = rt.state.pull_requests.iter().find(|p| p.number == 3795).unwrap();
    assert_eq!(listed.checks_state.as_deref(), Some("failing"));
    assert_eq!(asked(&mut rt, &sent, 70.0), ["view"], "a minute has gone by");
    assert_eq!(asked(&mut rt, &sent, 130.0), Vec::<&str>::new(), "the checks have ended");
    assert_eq!(asked(&mut rt, &sent, 140.0), ["view"]);

    rt.update(|s, _| s.window_focused = false);
    assert_eq!(asked(&mut rt, &sent, 900.0), Vec::<&str>::new(), "nobody is looking");
    rt.update(|s, _| s.window_focused = true);
    assert_eq!(asked(&mut rt, &sent, 901.0), ["view"]);
}

#[test]
fn a_pull_request_merged_on_its_host_is_read_in_full_and_then_left_alone() {
    let (mut rt, sent) = drawer_with("pending");
    checks_read(&mut rt, json!({ "observedAt": 2.0, "state": "merged", "checks": [] }));
    assert_eq!(asked(&mut rt, &sent, 5.0), ["view with comments"]);
    let mut merged = detail(PR, may_all());
    merged.state = "merged".to_owned();
    apply(&mut rt, ClientEvent::PullRequestDetailLoaded { key: PR.to_owned(), detail: merged });
    commands(&sent);
    assert_eq!(asked(&mut rt, &sent, 900.0), Vec::<&str>::new());
}

#[test]
fn a_host_that_keeps_checks_with_the_rest_is_not_asked_for_them() {
    let (mut rt, sent) = drawer_with("pending");
    checks_read(&mut rt, json!(null));
    assert_eq!(asked(&mut rt, &sent, 50.0), Vec::<&str>::new());
    assert_eq!(asked(&mut rt, &sent, 70.0), ["view"]);
}

#[test]
fn a_pull_request_from_before_a_new_connection_is_read_again() {
    let (mut rt, sent) = drawer_with("success");
    rt.update(|s, _| s.pr_follow = Default::default());
    assert_eq!(asked(&mut rt, &sent, 0.0), ["view with comments"]);
    let other = json!({ "revision": 3, "scope": { "reference": {
        "projectId": "p", "repository": OTHER_PR.split_once('#').unwrap().0, "number": 415,
    } } });
    apply(&mut rt, refresh(other));
    assert_eq!(asked(&mut rt, &sent, 10.0), ["lists"]);
}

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
    assert_eq!(asked(&mut rt, &sent, 110.0), Vec::<&str>::new(), "only a count shows here");
    assert_eq!(asked(&mut rt, &sent, 135.0), ["lists"]);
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
    assert_eq!(asked(&mut rt, &sent, 70.0), ["view"], "checks settled so detail refreshes once");
    assert_eq!(asked(&mut rt, &sent, 240.0), Vec::<&str>::new(), "calm 180s interval after checks end");
    assert_eq!(asked(&mut rt, &sent, 255.0), ["view"]);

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
    assert_eq!(asked(&mut rt, &sent, 170.0), Vec::<&str>::new());
    assert_eq!(asked(&mut rt, &sent, 185.0), ["view"]);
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

#[test]
fn linked_prs_on_active_thread_poll_summary_and_update_stale_workspace_card() {
    use super::harness::{live, runtime, settle, shows_text, test_pr_link, test_thread};
    use crate::protocol::{
        ProjectShell, PullRequestEntry, PullRequestListResult, ThreadPullRequestSnapshot,
    };

    let (mut state, sent) = live();
    state.window_focused = true;
    state.projects = vec![ProjectShell {
        id: "p1".to_owned(),
        title: "backend".to_owned(),
        ..Default::default()
    }]
    .into();

    let make_link = |num: u64, pr_state: &str, title: &str| {
        let mut link = test_pr_link("acme/backend", num);
        link.snapshot = Some(Box::new(ThreadPullRequestSnapshot {
            state: Some(pr_state.to_owned()),
            title: Some(title.to_owned()),
            head_branch: Some(format!("feat/{num}")),
            base_branch: Some("main".to_owned()),
            is_draft: Some(false),
            ..Default::default()
        }));
        link
    };

    let mut thr = test_thread("t1", "p1", "Perf improvements");
    thr.pull_requests = vec![
        make_link(553, "open", "perf(http): trim hot middleware"),
        make_link(550, "open", "perf(cache): coalesce concurrent"),
        make_link(101, "merged", "already merged PR"),
    ];
    state.threads = vec![thr].into();
    state.select_thread("t1".to_owned());
    state.thread_workspace_card_open = true;

    let mut rt = runtime(state);
    settle(&mut rt);

    assert!(
        shows_text(&rt, "2 open · 1 merged"),
        "initial workspace card should show stale 2 open · 1 merged counts"
    );

    // Selecting the active thread immediately polls non-merged linked PRs via
    // `LoadPullRequestSummary` while skipping already-merged PR #101.
    let polled_first: Vec<u64> = commands(&sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LoadPullRequestSummary { number, .. } => Some(number),
            _ => None,
        })
        .collect();
    assert!(
        polled_first.contains(&553) && polled_first.contains(&550),
        "active thread must poll non-merged linked PRs via LoadPullRequestSummary: {polled_first:?}"
    );
    assert!(
        !polled_first.contains(&101),
        "already-merged linked PR #101 must not be polled: {polled_first:?}"
    );

    let t0 = Instant::now();

    // Before the 180s cadence, no duplicate summary poll fires.
    rt.update(|s, tx| {
        s.poll_pull_requests(t0 + Duration::from_secs(60), tx);
        s.poll_pull_requests(t0 + Duration::from_secs(170), tx);
    });
    let polled_early: Vec<u64> = commands(&sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LoadPullRequestSummary { number, .. } => Some(number),
            _ => None,
        })
        .collect();
    assert!(
        polled_early.is_empty(),
        "linked PR summary poll must respect 180s cadence: {polled_early:?}"
    );

    // After 180s, non-merged linked PRs are polled again.
    rt.update(|s, tx| {
        s.poll_pull_requests(t0 + Duration::from_secs(185), tx);
    });
    let polled_next: Vec<u64> = commands(&sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LoadPullRequestSummary { number, .. } => Some(number),
            _ => None,
        })
        .collect();
    assert!(
        polled_next.contains(&553) && polled_next.contains(&550),
        "linked PR summary poll should repeat after 180s: {polled_next:?}"
    );

    // Fresh summary reports #553 is now merged: updates thread snapshot + workspace card counts.
    let merged_553 = PullRequestEntry {
        project_id: "p1".to_owned(),
        host: "github.com".to_owned(),
        repository: "acme/backend".to_owned(),
        number: 553,
        title: "perf(http): trim hot middleware".to_owned(),
        url: "https://github.com/acme/backend/pull/553".to_owned(),
        state: "merged".to_owned(),
        checks_state: Some("passing".to_owned()),
        ..Default::default()
    };
    apply(
        &mut rt,
        ClientEvent::PullRequestSummaryLoaded {
            key: merged_553.key(),
            summary: Box::new(merged_553),
        },
    );
    settle(&mut rt);

    let snap_553 = rt
        .state
        .thread_by_id("t1")
        .unwrap()
        .pull_requests
        .iter()
        .find(|p| p.number == 553)
        .unwrap()
        .snapshot
        .as_ref()
        .unwrap();
    assert_eq!(snap_553.state.as_deref(), Some("merged"));
    assert!(
        shows_text(&rt, "1 open · 2 merged"),
        "workspace card must reflect merged #553 immediately without memo staleness"
    );

    // List refresh closes #550 AND carries a stale "open" record for #553: #550 becomes closed,
    // while already-merged #553 must NOT regress back to open.
    let closed_550 = PullRequestEntry {
        project_id: "p1".to_owned(),
        host: "github.com".to_owned(),
        repository: "acme/backend".to_owned(),
        number: 550,
        title: "perf(cache): coalesce concurrent".to_owned(),
        url: "https://github.com/acme/backend/pull/550".to_owned(),
        state: "closed".to_owned(),
        ..Default::default()
    };
    let stale_open_553 = PullRequestEntry {
        project_id: "p1".to_owned(),
        host: "github.com".to_owned(),
        repository: "acme/backend".to_owned(),
        number: 553,
        title: "perf(http): trim hot middleware".to_owned(),
        url: "https://github.com/acme/backend/pull/553".to_owned(),
        state: "open".to_owned(),
        ..Default::default()
    };
    apply(
        &mut rt,
        ClientEvent::PullRequestsLoaded {
            result: PullRequestListResult {
                entries: vec![closed_550, stale_open_553],
                ..Default::default()
            },
            merge: false,
            refresh_epoch: 0,
            next_page: None,
        },
    );
    settle(&mut rt);

    assert!(
        shows_text(&rt, "2 merged · 1 closed"),
        "workspace card must move #550 to closed and protect merged #553 from stale regression"
    );
    // And the merged PR's visual health badge must ALSO render as Merged (never green Open)
    // even when a stale "open" list entry arrived.
    let thr_after = rt.state.thread_by_id("t1").unwrap();
    let pr_553 = thr_after
        .active_pull_requests()
        .into_iter()
        .find(|p| p.number == 553)
        .unwrap();
    let (_, _, lbl_553) =
        crate::ui::timeline::pr_health_visual(&rt.state, Some(thr_after), &pr_553, &rune_kit::Kit::neutral(true));
    assert_eq!(lbl_553, "Merged");
    assert_eq!(
        rt.state
            .pull_requests
            .iter()
            .find(|p| p.number == 553)
            .map(|p| p.state.as_str()),
        Some("merged"),
        "stale open list entry must not overwrite known-merged PR #553 in pull_requests"
    );

    // Once merged or closed, #553, #550, and #101 are no longer polled even while user is active.
    rt.update(|s, tx| {
        s.last_user_activity_at = t0 + Duration::from_secs(360);
        s.poll_pull_requests(t0 + Duration::from_secs(375), tx);
    });
    let polled_after: Vec<u64> = commands(&sent)
        .into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LoadPullRequestSummary { number, .. } => Some(number),
            _ => None,
        })
        .collect();
    assert!(
        !polled_after.contains(&553)
            && !polled_after.contains(&550)
            && !polled_after.contains(&101),
        "terminal PRs #553, #550, and #101 must stop being polled: {polled_after:?}"
    );
}

#[test]
fn rate_limit_backoff_pauses_polling_and_recovers_on_manual_refresh() {
    use crate::app::pr_follow::{is_rate_limit_error, parse_rate_limit_retry_at};

    assert!(is_rate_limit_error("GitHub API rate limit exceeded. Retry at 2030-01-01T00:00:00Z."));
    assert!(is_rate_limit_error("HTTP 429 Too Many Requests"));
    assert!(is_rate_limit_error("secondary rate-limit / abuse detection triggered"));
    assert!(!is_rate_limit_error("Network timeout"));

    let now = Instant::now();
    let fallback = parse_rate_limit_retry_at("GitHub rate limit hit", now, 0).unwrap();
    assert!(fallback >= now + Duration::from_secs(120));
    let escalated = parse_rate_limit_retry_at("GitHub rate limit hit", now, 1).unwrap();
    assert!(escalated >= now + Duration::from_secs(300));

    let (mut rt, sent) = drawer_with("pending");
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailFailed {
            key: PR.to_owned(),
            error: "GitHub API rate limit exceeded".to_owned(),
        },
    );
    commands(&sent);

    // During the 120s rate-limit backoff, neither checks nor detail nor event-driven lists fire.
    apply(&mut rt, about(1, "turn-pushed"));
    assert_eq!(asked(&mut rt, &sent, 60.0), Vec::<&str>::new());
    assert_eq!(asked(&mut rt, &sent, 110.0), Vec::<&str>::new());

    // Manual refresh clears the backoff immediately so explicit user retries always work.
    rt.update(|s, _| s.refresh_active_pr_detail());
    let manual = commands(&sent);
    assert!(
        manual
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { fresh: true, .. })),
        "manual refresh must bypass and clear rate-limit backoff"
    );
    assert!(!rt.state.is_pr_env_rate_limited(None, Instant::now()));
}

#[test]
fn idle_inactivity_pauses_periodic_polling_until_user_activity() {
    let (mut rt, sent) = drawer_with("success");
    let t0 = Instant::now();
    // Simulate 6 minutes passing with zero user interaction (> 5 min IDLE_POLL_PAUSE).
    assert_eq!(
        asked_at(&mut rt, &sent, t0 + Duration::from_secs(360)),
        Vec::<&str>::new(),
        "periodic PR detail polling must pause after 5 minutes of inactivity"
    );
    // Any user activity resumes polling on the next tick.
    rt.update(|s, _| s.last_user_activity_at = t0 + Duration::from_secs(361));
    assert_eq!(
        asked_at(&mut rt, &sent, t0 + Duration::from_secs(362)),
        ["view"],
        "user activity must resume overdue periodic PR polling"
    );
}

#[test]
fn hover_prefetch_skips_background_stacks_and_reuses_fresh_detail() {
    use super::integrity::on_tab;
    use crate::protocol::PullRequestCapabilities;

    let (mut rt, sent) = on_tab(WorkspaceTab::PullRequests);
    let pr_key = rt.state.pull_requests[0].key();
    let pr_entry = rt.state.pull_requests[0].clone();
    // Ensure pr_key is not already active/cached.
    rt.update(|s, _| {
        s.active_pr_view = None;
        s.cached_pr_views.clear();
        s.pr_page_key = None;
    });
    commands(&sent);

    // Fast cursor sweep (< 50ms) across a PR row fires 0 RPCs (no sweep storm).
    rt.update(|s, tx| {
        s.on_pr_row_hover(None, &pr_key, true, tx);
        s.poll_pr_page(1.0, tx);
        s.poll_pr_page(1.03, tx);
        s.on_pr_row_hover(None, &pr_key, false, tx);
        s.poll_pr_page(1.20, tx);
    });
    assert!(
        commands(&sent).is_empty(),
        "fast cursor sweep (< 50ms) across PR rows must fire 0 RPCs"
    );

    // Dwelling >= 50ms fires 1 lightweight detail prefetch (`include_activity: false, fresh: false`).
    rt.update(|s, tx| {
        s.on_pr_row_hover(None, &pr_key, true, tx);
        s.poll_pr_page(2.0, tx);
        s.poll_pr_page(2.06, tx);
    });
    let prefetched = commands(&sent);
    assert_eq!(
        prefetched
            .iter()
            .filter(|c| matches!(
                c,
                ClientCommand::LoadPullRequestDetail {
                    include_activity: false,
                    fresh: false,
                    ..
                }
            ))
            .count(),
        1,
        "50ms hover dwell must send 1 detail prefetch: {prefetched:?}"
    );

    // Delivering detail with `stacks: true` for a background hover prefetch must NOT cascade
    // `LoadPullRequestStack`.
    let mut loaded = detail(&pr_key, may_all());
    loaded.capabilities = Some(PullRequestCapabilities {
        stacks: Some(true),
        ..Default::default()
    });
    apply(
        &mut rt,
        ClientEvent::PullRequestDetailLoaded {
            key: pr_key.clone(),
            detail: loaded,
        },
    );
    let after_prefetch_load = commands(&sent);
    assert!(
        !after_prefetch_load
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestStack { .. })),
        "background hover prefetch must not cascade LoadPullRequestStack: {after_prefetch_load:?}"
    );

    // Opening that freshly-prefetched PR reuses detail (0 LoadPullRequestDetail), and lazily loads
    // activity + stack once.
    rt.update(|s, tx| {
        s.open_pull_request_entry_in_env(None, &pr_entry);
        s.poll_pr_page(3.0, tx);
        s.poll_pr_page(3.05, tx);
    });
    let on_open = commands(&sent);
    assert!(
        !on_open
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { .. })),
        "opening freshly-prefetched PR must reuse cached detail: {on_open:?}"
    );
    assert!(
        on_open
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestActivity { .. })),
        "opening prefetched PR must load missing activity: {on_open:?}"
    );
    assert!(
        on_open
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestStack { .. })),
        "opening prefetched PR must now load stack: {on_open:?}"
    );

    // Switching away and back within 60s fires 0 network calls.
    rt.update(|s, tx| {
        if let Some(prev) = s.active_pr_view.take() {
            s.cache_pr_view(prev);
        }
        s.open_pull_request_entry_in_env(None, &pr_entry);
        s.poll_pr_page(4.0, tx);
        s.poll_pr_page(4.05, tx);
    });
    assert!(
        commands(&sent).is_empty(),
        "reopening a fresh cached PR within 60s must fire 0 RPCs"
    );

    // A PullRequestsChanged event invalidates the cached PR so reopening it revalidates.
    rt.update(|s, _| {
        if let Some(prev) = s.active_pr_view.take() {
            s.cache_pr_view(prev);
        }
    });
    let change = refresh(json!({
        "revision": 9,
        "reason": "mutation",
        "scope": {
            "reference": {
                "projectId": pr_entry.project_id,
                "repository": pr_entry.repository,
                "number": pr_entry.number,
            }
        }
    }));
    apply(&mut rt, change);
    rt.update(|s, tx| {
        s.open_pull_request_entry_in_env(None, &pr_entry);
        s.poll_pr_page(5.0, tx);
        s.poll_pr_page(5.05, tx);
    });
    let after_invalidation = commands(&sent);
    assert!(
        after_invalidation
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestDetail { fresh: true, .. })),
        "reopening an invalidated cached PR must revalidate: {after_invalidation:?}"
    );
}

#[test]
fn connect_palette_filters_issues_and_link_previews_avoid_redundant_github_calls() {
    use super::harness::{live, runtime, settle};
    use crate::protocol::{IssueDetail, IssueEntry, IssueState};

    let (mut state, sent) = live();
    state.active_tab = WorkspaceTab::Chat;
    state.pull_requests.clear();
    state.issues.clear();
    state.prs_loaded_once = false;
    state.issues_loaded_once = false;
    commands(&sent);

    // 1. Connected while on Chat warms open PRs (limit 99) and open issues once.
    state.apply_event(ClientEvent::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        bearer_token: String::new(),
        descriptor: Box::new(state.environment.clone()),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    });
    let on_connect = commands(&sent);
    assert_eq!(
        on_connect
            .iter()
            .filter(|c| matches!(c, ClientCommand::LoadPullRequests { state, limit: 99, .. } if state == "open"))
            .count(),
        1
    );
    assert_eq!(
        on_connect
            .iter()
            .filter(|c| matches!(c, ClientCommand::LoadIssues { state, .. } if state == "open"))
            .count(),
        1,
        "Connected must pre-warm open issues once: {on_connect:?}"
    );

    // 2. Opening CommandPalette does NOT re-fetch already-loaded PRs or issues (even when empty).
    let mut rt = runtime(state);
    rt.update(|s, _| s.open_modal(ActiveModal::CommandPalette));
    assert!(
        commands(&sent)
            .iter()
            .all(|c| !matches!(c, ClientCommand::LoadIssues { .. } | ClientCommand::LoadPullRequests { .. })),
        "opening CommandPalette must not re-fetch PRs or issues once loaded"
    );
    rt.update(|s, _| s.close_modals());

    // 3. On PR subtab 0: project filter sends ONLY 1 open PR fetch (no merged/closed, no issues),
    // and set_pr_filter_state sends LoadIssues ONLY (no PR refresh).
    rt.update(|s, _| {
        s.active_tab = WorkspaceTab::PullRequests;
        s.pr_issues_subtab = 0;
    });
    commands(&sent);
    rt.update(|s, _| s.toggle_pr_filter_project("proj-t3code".to_owned()));
    let on_proj = commands(&sent);
    assert_eq!(
        on_proj
            .iter()
            .filter(|c| matches!(c, ClientCommand::LoadPullRequests { state, limit: 99, .. } if state == "open"))
            .count(),
        1
    );
    assert!(
        !on_proj.iter().any(|c| matches!(c, ClientCommand::LoadIssues { .. })
            || matches!(c, ClientCommand::LoadPullRequests { state, .. } if state != "open")),
        "PR project filter must not fetch merged/closed PRs or issues: {on_proj:?}"
    );

    rt.update(|s, _| s.set_pr_filter_state("closed"));
    let on_state = commands(&sent);
    assert!(
        on_state.iter().any(|c| matches!(c, ClientCommand::LoadIssues { .. })),
        "set_pr_filter_state must refresh issues"
    );
    assert!(
        !on_state.iter().any(|c| matches!(c, ClientCommand::LoadPullRequests { .. })),
        "set_pr_filter_state must never refresh pull requests: {on_state:?}"
    );

    // 4. refresh_pr_page on Issues subtab 1 refreshes Issues directly without InvalidatePullRequests.
    rt.update(|s, _| {
        s.pr_issues_subtab = 1;
        s.refresh_pr_page();
    });
    let on_issue_refresh = commands(&sent);
    assert!(on_issue_refresh.iter().any(|c| matches!(c, ClientCommand::LoadIssues { .. })));
    assert!(
        !on_issue_refresh
            .iter()
            .any(|c| matches!(c, ClientCommand::InvalidatePullRequests { .. })),
        "refreshing Issues subtab must not invalidate server PR caches"
    );

    // 5. refresh_pr_page on PR subtab 0 suppresses the self-triggered invalidate echo.
    rt.update(|s, _| {
        s.pr_issues_subtab = 0;
        s.refresh_pr_page();
    });
    commands(&sent);
    apply(
        &mut rt,
        refresh(json!({ "revision": 5, "reason": "invalidate", "scope": {} })),
    );
    assert_eq!(
        asked(&mut rt, &sent, 20.0),
        Vec::<&str>::new(),
        "self-triggered invalidate echo must not queue a duplicate list reload"
    );

    // 6. Reopening a cached IssueDetail within 60s reuses it without calling LoadIssueDetail.
    let issue = IssueEntry {
        project_id: "proj-t3code".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/shop".to_owned(),
        key: "88".to_owned(),
        display_key: "#88".to_owned(),
        title: "Avoid rate limits".to_owned(),
        state: IssueState {
            category: "open".to_owned(),
            name: "Open".to_owned(),
        },
        ..IssueEntry::default()
    };
    let ikey = crate::app::issue_detail::issue_key(&issue);
    rt.update(|s, _| s.open_issue(&issue));
    let first_issue_loads: Vec<_> = commands(&sent)
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::LoadIssueDetail { .. }))
        .collect();
    assert_eq!(first_issue_loads.len(), 1);
    let generation = rt.state.issue_view.as_ref().unwrap().generation;
    apply(
        &mut rt,
        ClientEvent::IssueDetailLoaded {
            key: ikey,
            generation,
            detail: Box::new(IssueDetail {
                summary: issue.clone(),
                body: "Details".to_owned(),
                ..IssueDetail::default()
            }),
        },
    );
    rt.update(|s, _| {
        s.close_issue();
        s.open_issue(&issue);
    });
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadIssueDetail { .. })),
        "reopening a fresh IssueDetail within 60s must reuse cache"
    );
    rt.update(|s, _| s.refresh_open_issue());
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadIssueDetail { fresh: true, .. })),
        "explicit refresh_open_issue must bypass cache"
    );

    // 7. Inline markdown PR link hover immediately prefetches unknown PRs on hover enter, while
    // skipping preview RPCs for PRs already present in memory.
    let known_pr = PullRequestEntry {
        project_id: "proj-t3code".to_owned(),
        host: "github.com".to_owned(),
        repository: "acme/known".to_owned(),
        number: 77,
        title: "Already in list".to_owned(),
        url: "https://github.com/acme/known/pull/77".to_owned(),
        state: "open".to_owned(),
        ..Default::default()
    };
    rt.update(|s, _| {
        s.pull_requests.push(known_pr);
    });
    settle(&mut rt);
    commands(&sent);
    // Hovering an unknown PR immediately requests its preview before the card opens.
    rt.update(|s, tx| {
        s.handle_markdown_link_hover(
            Some("https://github.com/acme/unknown/pull/99"),
            Some([10.0, 10.0, 40.0, 16.0]),
            tx,
        );
    });
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestPreview { number: 99, .. })),
        "hovering an unknown PR link must immediately prefetch its preview"
    );
    // Hovering an already-known PR fires 0 preview RPCs.
    rt.update(|s, tx| {
        s.handle_markdown_link_hover(
            Some("https://github.com/acme/known/pull/77"),
            Some([10.0, 10.0, 40.0, 16.0]),
            tx,
        );
        s.poll_pr_link_hover_card(2.0, tx);
        s.poll_pr_link_hover_card(2.3, tx);
    });
    assert!(
        !commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestPreview { number: 77, .. })),
        "PR already present in pull_requests list must not fire LoadPullRequestPreview"
    );
}

#[test]
fn merged_linked_prs_stay_merged_across_stale_caches_list_and_thread_updates() {
    use super::harness::{live, runtime, settle, shows_text, test_pr_link, test_thread};
    use crate::app::{OpenPullRequestView, RightPanelSurfaceKind};
    use crate::protocol::{
        ProjectShell, PullRequestDetail, PullRequestEntry, PullRequestListResult,
        PullRequestStack, PullRequestStackLayer, ThreadPullRequestSnapshot,
    };
    use crate::ui::theme::{ICON_PR_MERGED, merged_color};
    use crate::ui::timeline::pr_health_visual;
    use rune_kit::Kit;

    let (mut state, sent) = live();
    state.window_focused = true;
    state.projects = vec![ProjectShell {
        id: "p1".to_owned(),
        title: "orders-api".to_owned(),
        ..Default::default()
    }]
    .into();

    let make_link = |num: u64, pr_state: &str| {
        let mut link = test_pr_link("acme/orders-api", num);
        link.snapshot = Some(Box::new(ThreadPullRequestSnapshot {
            state: Some(pr_state.to_owned()),
            title: Some(format!("refactor(orders-api): change #{num}")),
            head_branch: Some(format!("feat/{num}")),
            base_branch: Some("main".to_owned()),
            is_draft: Some(false),
            ..Default::default()
        }));
        link
    };

    // 1. Reproduce the exact workspace-card regression: all 7 linked PRs are merged on the
    // thread snapshot, while `cached_pr_views` holds stale "open" details for #229/#228 and
    // `pull_requests` holds a stale "open" list entry for #227.
    let mut thr = test_thread("t1", "p1", "Orders refactor");
    thr.pull_requests = vec![
        make_link(235, "merged"),
        make_link(234, "merged"),
        make_link(229, "merged"),
        make_link(228, "merged"),
        make_link(227, "merged"),
        make_link(226, "merged"),
        make_link(225, "merged"),
    ];
    state.threads = vec![thr].into();

    for num in [229u64, 228u64] {
        let mut view = OpenPullRequestView::new(
            "p1".to_owned(),
            Some("github.com".to_owned()),
            "acme/orders-api".to_owned(),
            num,
            format!("https://github.com/acme/orders-api/pull/{num}"),
        );
        view.fallback_state = Some("open".to_owned());
        view.fallback_title = Some(format!("refactor(orders-api): change #{num}"));
        view.detail = Some(PullRequestDetail {
            project_id: "p1".to_owned(),
            repository: "acme/orders-api".to_owned(),
            number: num,
            title: format!("refactor(orders-api): change #{num}"),
            state: "open".to_owned(),
            updated_at: "2026-12-30T10:00:00Z".to_owned(),
            ..Default::default()
        });
        state.cached_pr_views.insert(view.key.clone(), view);
    }
    state.pull_requests = vec![PullRequestEntry {
        project_id: "p1".to_owned(),
        host: "github.com".to_owned(),
        repository: "acme/orders-api".to_owned(),
        number: 227,
        title: "refactor(orders-api): change #227".to_owned(),
        url: "https://github.com/acme/orders-api/pull/227".to_owned(),
        state: "open".to_owned(),
        updated_at: "2026-12-30T10:00:00Z".to_owned(),
        ..Default::default()
    }]
    .into();

    state.select_thread("t1".to_owned());
    state.thread_workspace_card_open = true;
    let mut rt = runtime(state);
    settle(&mut rt);

    let k = Kit::neutral(true);
    let thr_ref = rt.state.thread_by_id("t1").unwrap();
    for pr in thr_ref.active_pull_requests() {
        let live_pr = rt.state.resolved_live_thread_pr(Some(thr_ref), &pr);
        let (ic, col, lbl) = pr_health_visual(&rt.state, Some(thr_ref), &live_pr, &k);
        assert_eq!(
            live_pr.state.as_deref(),
            Some("merged"),
            "PR #{} must resolve as merged",
            pr.number
        );
        assert!(
            std::ptr::eq(ic, &ICON_PR_MERGED) && col == merged_color(&k) && lbl == "Merged",
            "PR #{} must render purple Merged, not {lbl}",
            pr.number
        );
    }
    // Workspace card accessibility labels confirm #229, #228, #227 render as Merged.
    for num in [235u64, 234, 229, 228, 227, 226, 225] {
        assert!(
            rt.find_by_role("button", &format!("Open PR #{num} (Merged)")).is_ok(),
            "workspace card row for PR #{num} must render with Merged status"
        );
    }

    // 2. A fresh `ThreadUpdated` carrying merged #229/#228/#227 must also propagate "merged" into
    // stale `cached_pr_views` and `pull_requests` — and a subsequent stale `ThreadUpdated` with
    // "open" snapshots must NEVER regress merged PRs back to "open".
    let merged_thr = rt.state.thread_by_id("t1").unwrap().clone();
    apply(&mut rt, ClientEvent::ThreadUpdated(Box::new(merged_thr)));
    assert_eq!(
        rt.state
            .cached_pr_views
            .get("acme/orders-api#229")
            .and_then(|v| v.detail.as_ref())
            .map(|d| d.state.as_str()),
        Some("merged"),
        "ThreadUpdated with merged snapshot must heal stale cached_pr_views"
    );
    assert_eq!(
        rt.state
            .pull_requests
            .iter()
            .find(|p| p.number == 227)
            .map(|p| p.state.as_str()),
        Some("merged"),
        "ThreadUpdated with merged snapshot must heal stale pull_requests entry"
    );

    let mut stale_thr = rt.state.thread_by_id("t1").unwrap().clone();
    for link in &mut stale_thr.pull_requests {
        if let Some(snap) = link.snapshot.as_deref_mut() {
            snap.state = Some("open".to_owned());
        }
    }
    apply(&mut rt, ClientEvent::ThreadUpdated(Box::new(stale_thr)));
    settle(&mut rt);
    for link in &rt.state.thread_by_id("t1").unwrap().pull_requests {
        assert_eq!(
            link.snapshot.as_deref().and_then(|s| s.state.as_deref()),
            Some("merged"),
            "stale ThreadUpdated must not regress merged PR #{} back to open",
            link.number
        );
    }

    // 3. `PullRequestsLoaded` carrying merged #240 heals a stale open `cached_pr_views` entry (even
    // when key casing differs) AND updates right-panel PR tab + workspace card immediately.
    rt.update(|s, _| {
        let mut view = OpenPullRequestView::new(
            "p1".to_owned(),
            Some("github.com".to_owned()),
            "Acme/ORDERS-API".to_owned(),
            240,
            "https://github.com/Acme/ORDERS-API/pull/240".to_owned(),
        );
        view.fallback_state = Some("open".to_owned());
        view.fallback_title = Some("feat: PR 240".to_owned());
        view.detail = Some(PullRequestDetail {
            project_id: "p1".to_owned(),
            repository: "Acme/ORDERS-API".to_owned(),
            number: 240,
            title: "feat: PR 240".to_owned(),
            state: "open".to_owned(),
            updated_at: "2026-12-30T10:00:00Z".to_owned(),
            ..Default::default()
        });
        s.cached_pr_views.insert(view.key.clone(), view);
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "t1") {
            t.pull_requests.push(make_link(240, "open"));
        }
    });
    settle(&mut rt);
    assert!(shows_text(&rt, "1 open · 7 merged"));

    // Open #240 in the right panel (reusing the mixed-case cached view via case-insensitive lookup).
    rt.update(|s, _| {
        let open_240 = s
            .thread_by_id("t1")
            .unwrap()
            .active_pull_requests()
            .into_iter()
            .find(|p| p.number == 240)
            .unwrap();
        s.open_thread_pr(Some("t1".to_owned()), open_240);
    });
    settle(&mut rt);

    apply(
        &mut rt,
        ClientEvent::PullRequestsLoaded {
            result: PullRequestListResult {
                entries: vec![PullRequestEntry {
                    project_id: "p1".to_owned(),
                    host: "github.com".to_owned(),
                    repository: "acme/orders-api".to_owned(),
                    number: 240,
                    title: "feat: PR 240".to_owned(),
                    url: "https://github.com/acme/orders-api/pull/240".to_owned(),
                    state: "merged".to_owned(),
                    updated_at: "2026-12-30T11:00:00Z".to_owned(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            merge: true,
            refresh_epoch: 0,
            next_page: None,
        },
    );
    settle(&mut rt);

    assert!(
        rt.state
            .active_pr_view
            .as_ref()
            .filter(|v| v.number == 240)
            .or_else(|| rt.state.cached_pr_views.values().find(|v| v.number == 240))
            .is_some_and(|v| {
                v.invalidated
                    && v.detail
                        .as_ref()
                        .is_some_and(|d| d.state.eq_ignore_ascii_case("merged"))
            }),
        "PullRequestsLoaded must sync merged state and invalidate cached view case-insensitively"
    );
    assert!(
        rt.state
            .active_right_panel()
            .is_some_and(|p| p.surfaces.iter().any(|s| matches!(
                &s.kind,
                RightPanelSurfaceKind::PullRequest(pr) if pr.number == 240
            )))
    );

    // 4. Merging a PR stack via `finish_pr_action` marks all merged stack layers across
    // `cached_pr_views`, `pull_requests`, and `thread.pull_requests`.
    rt.update(|s, _| {
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "t1") {
            t.pull_requests.push(make_link(250, "open"));
            t.pull_requests.push(make_link(251, "open"));
        }
        let mut lower = OpenPullRequestView::new(
            "p1".to_owned(),
            Some("github.com".to_owned()),
            "acme/orders-api".to_owned(),
            250,
            "https://github.com/acme/orders-api/pull/250".to_owned(),
        );
        lower.fallback_state = Some("open".to_owned());
        lower.fallback_title = Some("stack lower".to_owned());
        lower.detail = Some(PullRequestDetail {
            project_id: "p1".to_owned(),
            repository: "acme/orders-api".to_owned(),
            number: 250,
            state: "open".to_owned(),
            ..Default::default()
        });
        s.cached_pr_views.insert(lower.key.clone(), lower);

        let mut upper = OpenPullRequestView::new(
            "p1".to_owned(),
            Some("github.com".to_owned()),
            "acme/orders-api".to_owned(),
            251,
            "https://github.com/acme/orders-api/pull/251".to_owned(),
        );
        upper.fallback_state = Some("open".to_owned());
        upper.fallback_title = Some("stack upper".to_owned());
        upper.detail = Some(PullRequestDetail {
            project_id: "p1".to_owned(),
            repository: "acme/orders-api".to_owned(),
            number: 251,
            state: "open".to_owned(),
            ..Default::default()
        });
        upper.stack = Some(PullRequestStack {
            id: "stack-1".to_owned(),
            number: 1,
            url: String::new(),
            base: "main".to_owned(),
            layers: vec![
                PullRequestStackLayer {
                    number: 250,
                    title: Some("stack lower".to_owned()),
                    is_draft: Some(false),
                    head_sha: None,
                    head_branch: "feat/250".to_owned(),
                    state: "open".to_owned(),
                },
                PullRequestStackLayer {
                    number: 251,
                    title: Some("stack upper".to_owned()),
                    is_draft: Some(false),
                    head_sha: None,
                    head_branch: "feat/251".to_owned(),
                    state: "open".to_owned(),
                },
            ],
        });
        upper.action_busy = Some("merge".to_owned());
        s.active_pr_view = Some(upper);
    });
    apply(
        &mut rt,
        ClientEvent::PullRequestActionDone {
            key: "acme/orders-api#251".to_owned(),
            message: "Merged PR #251".to_owned(),
            summary: None,
            merge: None,
        },
    );
    settle(&mut rt);

    for num in [250u64, 251u64] {
        let link = rt
            .state
            .thread_by_id("t1")
            .unwrap()
            .pull_requests
            .iter()
            .find(|l| l.number == num)
            .unwrap();
        assert_eq!(
            link.snapshot.as_deref().and_then(|s| s.state.as_deref()),
            Some("merged"),
            "stack merge must sync merged state to thread link #{num}"
        );
    }
    assert_eq!(
        rt.state
            .cached_pr_views
            .get("acme/orders-api#250")
            .and_then(|v| v.detail.as_ref())
            .map(|d| d.state.as_str()),
        Some("merged"),
        "stack merge must sync merged state to cached lower stack PR #250"
    );

    // 5. Opening the workspace card refreshes stale open linked PRs via `LoadPullRequestSummary`.
    commands(&sent);
    rt.update(|s, _| {
        s.thread_workspace_card_open = false;
        if let Some(t) = s.threads.iter_mut().find(|t| t.id == "t1") {
            t.pull_requests.push(make_link(260, "open"));
        }
        s.toggle_thread_workspace_card();
    });
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequestSummary { number: 260, .. })),
        "opening the workspace card must refresh stale open linked PR #260"
    );
}

#[test]
fn hub_skips_passive_open_pr_polling_and_workspace_card_dirty_and_behind_health() {
    use super::harness::{live, runtime};
    use crate::protocol::{
        ProjectShell, PullRequestDetail, PullRequestEntry, ResolvedThreadPr,
    };
    use crate::ui::timeline::pr_health_visual;
    use rune_kit::Kit;

    let (mut state, sent) = live();
    state.window_focused = true;
    state.projects = vec![ProjectShell {
        id: "p1".to_owned(),
        title: "helm".to_owned(),
        ..Default::default()
    }]
    .into();
    state.prs_loaded_once = false;
    state.pr_last_refreshed_at = None;
    commands(&sent);

    // 1. Workspace card `pr_health_visual` never labels DIRTY or rebase_required PRs as "Ready to merge".
    let k = Kit::neutral(true);
    state.pull_requests.push(PullRequestEntry {
        project_id: "p1".to_owned(),
        repository: "acme/helm".to_owned(),
        number: 701,
        state: "open".to_owned(),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        mergeability: "DIRTY".to_owned(),
        ..Default::default()
    });
    state.pull_requests.push(PullRequestEntry {
        project_id: "p1".to_owned(),
        repository: "acme/helm".to_owned(),
        number: 702,
        state: "open".to_owned(),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        mergeability: "mergeable".to_owned(),
        rebase_required: Some(true),
        ..Default::default()
    });
    let mut behind_view = crate::app::OpenPullRequestView::new(
        "p1".to_owned(),
        Some("github.com".to_owned()),
        "acme/helm".to_owned(),
        703,
        "https://github.com/acme/helm/pull/703".to_owned(),
    );
    behind_view.detail = Some(PullRequestDetail {
        project_id: "p1".to_owned(),
        repository: "acme/helm".to_owned(),
        number: 703,
        state: "open".to_owned(),
        review_decision: Some("approved".to_owned()),
        mergeability: "mergeable".to_owned(),
        base_comparison: Some("behind".to_owned()),
        ..Default::default()
    });
    state
        .cached_pr_views
        .insert(behind_view.key.clone(), behind_view);

    let make_ref = |num: u64| ResolvedThreadPr {
        project_id: "p1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/helm".to_owned(),
        number: num,
        url: format!("https://github.com/acme/helm/pull/{num}"),
        state: Some("open".to_owned()),
        review_decision: Some("approved".to_owned()),
        checks_state: Some("passing".to_owned()),
        ..Default::default()
    };
    let (_, _, lbl_701) = pr_health_visual(&state, None, &make_ref(701), &k);
    let (_, _, lbl_702) = pr_health_visual(&state, None, &make_ref(702), &k);
    let (_, _, lbl_703) = pr_health_visual(&state, None, &make_ref(703), &k);
    assert_eq!(lbl_701, "Conflicts", "DIRTY mergeability must show Conflicts");
    assert_eq!(lbl_702, "Behind base", "rebase_required=true must show Behind base");
    assert_eq!(lbl_703, "Behind base", "base_comparison=behind must show Behind base");

    // 2. Switching to Hub triggers an open-only PR refresh when stale, does NOT passively poll
    //    on a background timer, and still reloads open PRs when the server pushes `PullRequestsChanged`.
    let mut rt = runtime(state);
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Master));
    let on_enter = commands(&sent);
    assert!(
        on_enter
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequests { state, refresh_epoch, .. } if state == "open" && *refresh_epoch > 0)),
        "entering Hub when PRs are stale must trigger an epoch-tracked open-PR refresh: {on_enter:?}"
    );
    assert!(
        !on_enter
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequests { state, .. } if state != "open")),
        "Hub open-PR refresh must not fetch merged/closed history"
    );

    let t0 = Instant::now();
    for secs in [120, 185, 600] {
        rt.update(|s, tx| {
            s.last_user_activity_at = t0 + Duration::from_secs(secs);
            s.poll_pull_requests(t0 + Duration::from_secs(secs), tx);
        });
        assert!(
            commands(&sent)
                .iter()
                .all(|c| !matches!(c, ClientCommand::LoadPullRequests { .. })),
            "Hub must not passively poll open PRs at +{secs}s without a server push event"
        );
    }

    // Event-driven server `PullRequestsChanged` broadcasts still refresh open PRs on Hub.
    rt.update(|s, _| {
        s.apply_event(refresh(json!({
            "revision": 2,
            "reason": "mutation",
            "scope": {
                "reference": { "projectId": "p1", "repository": "acme/helm", "number": 701 }
            }
        })));
    });
    rt.update(|s, tx| {
        s.poll_pull_requests(Instant::now() + Duration::from_secs(20), tx);
    });
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::LoadPullRequests { state, .. } if state == "open")),
        "Hub must still refresh open PRs when the server broadcasts PullRequestsChanged"
    );
}

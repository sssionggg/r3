#![forbid(unsafe_code)]

//! Notifications outside r3's window: what is worth one, what isn't, and what pressing one does.

use std::time::Duration;

use rune_notify::Permission;
use serde_json::{Value, json};

use super::harness::{click, connected_state, live, runtime, says, test_lineage};
use super::*;
use crate::app::thread_alerts::{Alert, AlertSignal};
use crate::protocol::ShellSnapshot;
use crate::storage::AlertWhen;

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";

/// Two idle threads that r3 knows, with A open and r3 in the background.
fn away() -> AppState {
    let (mut state, _) = live();
    state.environment.capabilities.thread_visited_tracking = Some(true);
    for thread in &mut state.threads {
        thread.last_visited_at = Some("2026-12-24T00:00:00Z".into());
        thread.status = "completed".to_owned();
        thread.activity_run_status = None;
        thread.pending_runtime_request = None;
        thread.pending_background_tasks.clear();
        thread.last_error = None;
        thread.latest_run_id = Some("run-1".into());
        thread.latest_run_completed_at = Some("2026-12-20T10:00:00.500Z".into());
        thread.settled_at = None;
        thread.settled_override = None;
        thread.snoozed_until = None;
    }
    state.select_thread(A.to_owned());
    state.handle_window_focus(false);
    reload(&mut state);
    assert_eq!(state.alerts.posted, Vec::<Alert>::new(), "what was there already is no news");
    state
}

fn reload(state: &mut AppState) {
    let snapshot = ShellSnapshot {
        projects: state.projects.to_vec(),
        threads: state.threads.to_vec(),
        ..Default::default()
    };
    state.apply_event(ClientEvent::ShellLoaded(snapshot));
}

fn patch(state: &mut AppState, id: &str, patch: Value) {
    state.apply_event(ClientEvent::ThreadPatched { thread_id: id.to_owned(), patch });
}

fn start(state: &mut AppState, id: &str, run: u32) {
    patch(state, id, json!({
        "status": "running", "activeRunId": format!("run-{run}"), "latestRunId": format!("run-{run}"),
        "latestRunCompletedAt": null, "lastError": null,
    }));
}

fn done(run: u32) -> Value {
    json!({
        "status": "completed", "activeRunId": null,
        "latestRunCompletedAt": format!("2027-01-{run:02}T00:00:00Z"),
    })
}

fn with(mut value: Value, more: Value) -> Value {
    value.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    value
}

fn run(state: &mut AppState, id: &str, run: u32) {
    start(state, id, run);
    patch(state, id, done(run));
}

/// The titles since the last look.
fn posted(state: &mut AppState) -> Vec<String> {
    std::mem::take(&mut state.alerts.posted).into_iter().map(|a| a.title).collect()
}

fn ask(id: &str, kind: &str) -> Value {
    json!({ "status": "waiting", "pendingRuntimeRequest": { "id": id, "kind": kind } })
}

#[test]
fn custom_hub_alerts_only_show_bounded_redacted_single_lines() {
    use crate::hub_events::{CustomEventInput, CustomEventLevel};

    let mut state = away();
    state.push_hub_custom_events(
        vec![
            CustomEventInput {
                level: CustomEventLevel::Decide,
                badge: Some("CI\u{202e}\n token=badge-secret".into()),
                title: Some("Build\u{0007}\t failed\nBearer title-secret".into()),
                summary: Some("Private deployment log".into()),
                ..Default::default()
            },
            CustomEventInput {
                level: CustomEventLevel::Decide,
                source: Some(format!("secret=hidden-source \u{2067}{}", "日".repeat(200))),
                title: Some("日".repeat(200)),
                ..Default::default()
            },
        ],
        None,
    );
    let [first, second] = state.alerts.posted.as_slice() else { panic!("two alerts") };
    assert_eq!(first.title, "Hub · CI token=[REDACTED]");
    assert_eq!(first.body, "Build failed Bearer [REDACTED]");
    assert!(second.title.starts_with("Hub · secret=[REDACTED]"));
    assert!(second.title.chars().count() <= 38);
    assert_eq!(second.body.chars().count(), 72);
    assert!(second.body.ends_with('…'));
    assert!(!second.title.contains('\u{2067}'));
}

#[test]
fn a_finished_thread_is_told_once() {
    let mut state = away();
    start(&mut state, B, 2);
    assert!(posted(&mut state).is_empty());
    patch(&mut state, B, done(2));
    let [alert] = &state.alerts.posted[..] else { panic!("{:?}", state.alerts.posted) };
    let thread = state.thread_by_id(B).unwrap();
    let project = state.project_for(&thread.project_id).unwrap();
    assert_eq!((alert.thread_id.as_str(), alert.title.as_str()), (B, "Finished"));
    assert_eq!(alert.body, format!("{} · {}", thread.title, project.title));
    assert!(!alert.sound);
    state.alerts.posted.clear();

    // The same news again, in a patch, a snapshot after a reconnect, or with a corrected time.
    patch(&mut state, B, json!({ "title": "Another name" }));
    state.apply_event(ClientEvent::WsStatus(false));
    state.connection = connected_state();
    reload(&mut state);
    patch(&mut state, B, json!({ "latestRunCompletedAt": "2027-01-02T00:00:03Z" }));
    assert!(posted(&mut state).is_empty());

    // The open thread counts too: nobody looks at it.
    run(&mut state, A, 3);
    run(&mut state, B, 4);
    assert_eq!(posted(&mut state), ["Finished", "Finished"]);
}

#[test]
fn what_finished_during_a_reconnect_is_told() {
    let mut state = away();
    start(&mut state, B, 2);
    state.apply_event(ClientEvent::WsStatus(false));
    let row = state.thread_by_id_mut(B).unwrap();
    row.apply_patch(&done(2));
    state.connection = connected_state();
    reload(&mut state);
    assert_eq!(posted(&mut state), ["Finished"]);
}

#[test]
fn nothing_is_told_while_r3_is_in_front() {
    let mut state = away();
    state.handle_window_focus(true);
    run(&mut state, B, 2);
    patch(&mut state, A, ask("req-1", "command"));
    assert!(posted(&mut state).is_empty());
    // Leaving doesn't bring up what was on screen.
    state.handle_window_focus(false);
    patch(&mut state, A, json!({ "title": "Renamed" }));
    assert!(posted(&mut state).is_empty());

    state.focused_popout_windows.insert(B.to_owned());
    run(&mut state, B, 3);
    assert!(posted(&mut state).is_empty(), "a window of its own is in front");
}

#[test]
fn a_request_is_told_once_and_by_its_kind() {
    let mut state = away();
    start(&mut state, B, 2);
    patch(&mut state, B, ask("req-1", "command"));
    patch(&mut state, B, with(ask("req-1", "command"), json!({ "latestRunId": "run-3" })));
    assert_eq!(posted(&mut state), ["Command approval"]);
    patch(&mut state, B, ask("req-2", "user_input"));
    patch(&mut state, B, ask("req-3", "secret"));
    // One that comes back while another is answered is the same one.
    patch(&mut state, B, ask("req-2", "user_input"));
    assert_eq!(posted(&mut state), ["Question", "Secret requested"]);

    patch(&mut state, B, json!({ "status": "running", "pendingRuntimeRequest": null }));
    patch(&mut state, B, with(done(3), json!({
        "status": "failed", "lastError": "API key sk-123 was refused",
    })));
    let [alert] = &state.alerts.posted[..] else { panic!("{:?}", state.alerts.posted) };
    assert_eq!(alert.title, "Failed");
    assert!(!alert.body.contains("sk-123"), "an error can quote anything");
}

#[test]
fn a_subagents_question_is_told_for_its_thread() {
    let mut state = away();
    let mut child = state.thread_by_id(B).unwrap().clone();
    child.id = "sub-1".to_owned();
    child.lineage = Some(Box::new(test_lineage(B, "subagent")));
    child.status = "running".to_owned();
    state.apply_event(ClientEvent::ThreadUpdated(Box::new(child)));
    assert!(posted(&mut state).is_empty());
    patch(&mut state, "sub-1", ask("req-1", "command"));
    let [alert] = &state.alerts.posted[..] else { panic!("{:?}", state.alerts.posted) };
    assert_eq!((alert.thread_id.as_str(), alert.title.as_str()), (B, "Command approval"));
}

#[test]
fn what_is_no_news_stays_quiet() {
    for quiet in [
        json!({ "latestRunQuiet": true }),
        json!({ "latestRunStopRequested": true }),
        json!({ "status": "interrupted" }),
        json!({ "snoozedUntil": "2099-01-01T00:00:00Z" }),
        json!({ "settledOverride": "settled" }),
        json!({ "archivedAt": "2027-01-01T00:00:00Z" }),
        // Read on the phone before r3 heard of it.
        json!({ "lastVisitedAt": "2027-02-01T00:00:00Z" }),
    ] {
        let mut state = away();
        start(&mut state, B, 2);
        patch(&mut state, B, with(done(2), quiet.clone()));
        assert!(posted(&mut state).is_empty(), "{quiet}");
        // Nor does it become news later.
        patch(&mut state, B, json!({
            "latestRunQuiet": false, "latestRunStopRequested": false, "status": "completed",
            "snoozedUntil": null, "settledOverride": null, "archivedAt": null,
        }));
        assert!(posted(&mut state).is_empty(), "{quiet} later");
    }

    // Work goes on in the background: it isn't over yet.
    let mut state = away();
    start(&mut state, B, 2);
    let task = json!({ "taskId": "t1", "kind": "background_task" });
    patch(&mut state, B, with(done(2), json!({ "pendingBackgroundTasks": [task] })));
    assert!(posted(&mut state).is_empty());
    patch(&mut state, B, json!({ "pendingBackgroundTasks": [] }));
    assert_eq!(posted(&mut state), ["Finished"]);

    // Rolling back makes an earlier run the latest.
    patch(&mut state, B, json!({
        "latestRunId": "run-1", "latestRunCompletedAt": "2026-12-20T10:00:00.500Z",
    }));
    assert!(posted(&mut state).is_empty());
}

#[test]
fn an_answer_to_background_output_waits_for_the_next_one() {
    let mut state = away();
    let wake = json!({ "latestRunBackgroundWake": true });
    start(&mut state, B, 2);
    patch(&mut state, B, with(done(2), wake.clone()));
    start(&mut state, B, 3);
    patch(&mut state, B, with(done(3), wake));
    let mut rt = runtime(state);
    assert!(posted(&mut rt.state).is_empty(), "the next line may follow at once");
    rt.update(|s, tx| {
        s.poll_thread_alerts(Instant::now() + Duration::from_secs(6), tx);
    });
    assert_eq!(posted(&mut rt.state), ["Finished"]);
    rt.update(|s, tx| {
        patch(s, B, json!({ "title": "Renamed" }));
        s.poll_thread_alerts(Instant::now() + Duration::from_secs(20), tx);
    });
    assert!(posted(&mut rt.state).is_empty());
}

#[test]
fn the_setting_decides_what_is_told() {
    let mut state = away();
    state.set_alert_when(AlertWhen::NeedsYou);
    state.toggle_alert_sound();
    run(&mut state, B, 2);
    patch(&mut state, A, ask("req-1", "user_input"));
    let [alert] = &state.alerts.posted[..] else { panic!("{:?}", state.alerts.posted) };
    assert_eq!((alert.title.as_str(), alert.sound), ("Question", true));
    state.alerts.posted.clear();

    state.set_alert_when(AlertWhen::Never);
    patch(&mut state, B, ask("req-2", "command"));
    assert!(posted(&mut state).is_empty());
}

#[test]
fn a_notification_goes_away_once_it_is_old() {
    let mut state = away();
    run(&mut state, B, 2);
    patch(&mut state, A, ask("req-1", "command"));
    assert_eq!(posted(&mut state).len(), 2);
    let mut rt = runtime(state);
    let later = |rt: &mut rune::Runtime<AppState>| {
        rt.update(|s, tx| {
            s.poll_thread_alerts(Instant::now() + Duration::from_secs(7), tx);
        });
        std::mem::take(&mut rt.state.alerts.withdrawn)
    };
    assert!(later(&mut rt).is_empty(), "both still say something");
    // Read on another device, and answered there.
    patch(&mut rt.state, B, json!({ "lastVisitedAt": "2027-02-01T00:00:00Z" }));
    patch(&mut rt.state, A, json!({ "status": "running", "pendingRuntimeRequest": null }));
    rt.frame(0.1);
    assert!(rt.state.alerts.withdrawn.is_empty(), "macOS may still be showing it");
    let mut gone = later(&mut rt);
    gone.sort();
    assert_eq!(gone, [B, A]);
    assert!(later(&mut rt).is_empty());
}

#[test]
fn pressing_one_opens_its_thread() {
    let mut state = away();
    run(&mut state, B, 2);
    state.switch_tab(WorkspaceTab::Usage);
    state.open_modal(ActiveModal::Settings);
    let server = state.environment.environment_id.clone();
    let mut rt = runtime(state);
    let press = |rt: &mut rune::Runtime<AppState>, server: &str, thread: &str| {
        let (server, thread) = (Some(server.to_owned()), thread.to_owned());
        rt.update(move |s, tx| s.alert_signal(AlertSignal::Pressed { server, thread }, tx));
        harness::settle(rt);
    };
    press(&mut rt, &server, B);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(B));
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.on_threads_page());

    // One of a server r3 has left connects there first.
    rt.state.persisted.saved_environments.push(crate::storage::SavedEnvironment {
        id: "env-other".to_owned(),
        label: "Other".to_owned(),
        base_url: "http://127.0.0.1:4999".to_owned(),
        bearer_token: "token".to_owned(),
        managed_local: false,
        paired_over_https: false,
    });
    press(&mut rt, "env-other", "thr-far");
    assert_eq!(rt.state.pending_open_thread.as_ref().map(|p| p.thread_id.as_str()), Some("thr-far"));
}

#[test]
fn settings_say_what_macos_makes_of_it() {
    let (mut state, _sent) = live();
    state.settings_tab = SettingsTab::General;
    state.open_modal(ActiveModal::Settings);
    let mut rt = runtime(state);
    assert!(rt.find("settings-alert-sound").is_some());
    assert!(rt.find("settings-alert-system").is_none());

    rt.state.alerts.permission = Some(Permission::Denied);
    harness::settle(&mut rt);
    assert!(rt.find("settings-alert-system").is_some());
    rt.state.alerts.permission = Some(Permission::Unavailable);
    harness::settle(&mut rt);
    assert!(rt.find("settings-alert-system").is_none());
    assert!(says(&rt, "Only in the app"));

    click(&mut rt, "settings-alert-never");
    assert_eq!(rt.state.persisted.alert_when, AlertWhen::Never);
    assert!(rt.find("settings-alert-sound").is_none());
    assert!(!says(&rt, "Only in the app"));
}

#[test]
fn quiet_scheduled_run_preserves_unread_from_last_result_at() {
    let mut state = away();
    // Quiet scheduled run with no earlier result stays quiet and cannot be marked unread.
    patch(
        &mut state,
        B,
        json!({
            "status": "completed",
            "latestRunCompletedAt": "2026-12-25T10:00:00Z",
            "latestRunQuiet": true,
            "lastResultAt": null,
            "lastVisitedAt": "2026-12-24T00:00:00Z"
        }),
    );
    let thr = state.thread_by_id(B).unwrap();
    assert!(!state.is_thread_unread(thr));
    assert!(!state.can_toggle_thread_unread(thr));

    // When an earlier result arrived after the last visit, a subsequent quiet check keeps it unread.
    patch(
        &mut state,
        B,
        json!({
            "latestRunCompletedAt": "2026-12-26T10:00:00Z",
            "latestRunQuiet": true,
            "lastResultAt": "2026-12-25T10:00:00Z",
            "lastVisitedAt": "2026-12-24T00:00:00Z"
        }),
    );
    let thr = state.thread_by_id(B).unwrap();
    assert!(state.is_thread_unread(thr), "lastResultAt must preserve earlier unread report");
    assert!(state.can_toggle_thread_unread(thr), "unread thread can still be marked read");
    assert!(!state.can_mark_unread(thr), "Mark unread stays hidden after quiet runs");

    // Visiting after lastResultAt clears unread state, and Mark unread remains hidden.
    patch(
        &mut state,
        B,
        json!({ "lastVisitedAt": "2026-12-25T12:00:00Z" }),
    );
    let thr = state.thread_by_id(B).unwrap();
    assert!(!state.is_thread_unread(thr));
    assert!(!state.can_toggle_thread_unread(thr));
}

#[test]
fn permission_denied_run_surfaces_as_needing_attention_until_visited() {
    let mut state = away();
    state.set_alert_when(AlertWhen::NeedsYou);
    patch(
        &mut state,
        B,
        json!({
            "status": "completed",
            "latestRunId": "run-perm-1",
            "latestRunCompletedAt": "2026-12-25T10:00:00Z",
            "latestRunPermissionDenied": true,
            "lastVisitedAt": "2026-12-24T00:00:00Z"
        }),
    );
    let thr = state.thread_by_id(B).unwrap();
    assert!(thr.has_unseen_permission_denial());
    assert!(
        state.attention_items().iter().any(|item| item.thread_id == B),
        "permission-denied run must appear in approvals inbox"
    );
    assert!(state.threads_waiting_on_user() >= 1);
    assert!(
        state.alerts.posted.iter().any(|a| a.title == "Action blocked"),
        "permission-denied run must trigger Action blocked alert: {:?}",
        state.alerts.posted
    );

    // Visiting the thread clears the unseen permission denial.
    patch(
        &mut state,
        B,
        json!({ "lastVisitedAt": "2026-12-25T10:05:00Z" }),
    );
    let thr = state.thread_by_id(B).unwrap();
    assert!(!thr.has_unseen_permission_denial());
    assert!(!state.attention_items().iter().any(|item| item.thread_id == B));
}

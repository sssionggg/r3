#![forbid(unsafe_code)]

//! Stop asks the agent to end its turn. Force stop is for one that doesn't answer.

use std::sync::mpsc::Receiver;

use serde_json::json;

use super::harness::{self, click, commands, forget, says, settle, shows};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{ForceStopOutcome, RunStopChange};

const A: &str = "thr-rune-port";

fn working() -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    let thread = state.thread_by_id_mut(A).unwrap();
    thread.status = "running".to_owned();
    thread.active_run_id = Some("run-1".into());
    thread.pending_background_tasks.clear();
    state.select_thread(A.to_owned());
    let rt = harness::runtime(state);
    forget(&sent);
    (rt, sent)
}

/// The commands that stop something, in short.
fn stops(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::StopThread(thread) => Some(format!("stop {thread}")),
            ClientCommand::InterruptRun { thread_id, run_id } => {
                Some(format!("interrupt {run_id} of {thread_id}"))
            }
            ClientCommand::ForceStopThread { thread_id, run_id } => {
                Some(format!("force {} of {thread_id}", run_id.unwrap_or_default()))
            }
            _ => None,
        })
        .collect()
}

fn item(rt: &mut Runtime<AppState>, item: serde_json::Value) {
    let change = RunStopChange::from_item(&item).expect("a change");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadRunStopChanged { thread_id: A.to_owned(), change });
    });
    settle(rt);
}

#[test]
fn stop_asks_the_agent_and_never_starts_with_killing_it() {
    let (mut rt, sent) = working();
    click(&mut rt, "composer-send");
    assert_eq!(stops(&sent), [format!("stop {A}")]);

    // An older server needs to be told which run, and one whose run r3 doesn't know has only
    // Force stop.
    rt.state.environment.capabilities.thread_stop = None;
    rt.state.stop_thread_by_id(A);
    assert_eq!(stops(&sent), [format!("interrupt run-1 of {A}")]);
    let thread = rt.state.thread_by_id_mut(A).unwrap();
    (thread.active_run_id, thread.latest_run_id) = (None, None);
    rt.state.active_run_ids.clear();
    rt.state.stop_thread_by_id(A);
    assert_eq!(stops(&sent), [format!("force  of {A}")]);
}

#[test]
fn an_agent_that_ignores_stop_can_be_force_stopped() {
    let (mut rt, sent) = working();
    let asked = json!({
        "type": "run_interrupt_request", "runId": "run-1", "startedAt": "2026-12-24T10:00:00Z",
    });
    item(&mut rt, asked.clone());
    assert!(says(&rt, "Stopping"));
    let button = format!("force-stop/{A}");
    assert!(!shows(&rt, &button), "it has only just been asked");

    let mut ignored = asked;
    ignored["unresponsiveAt"] = "2026-12-24T10:00:20Z".into();
    item(&mut rt, ignored);
    assert!(says(&rt, "The agent isn’t responding to Stop"));
    click(&mut rt, &button);
    rt.click(&button);
    assert_eq!(stops(&sent), [format!("force run-1 of {A}")], "once, and only for that run");
    assert!(says(&rt, "Force stopping…"));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::ForceStopFinished {
            thread_id: A.to_owned(),
            result: Ok(ForceStopOutcome::Shared(2)),
        });
    });
    item(&mut rt, json!({ "type": "run_interrupt_result", "runId": "run-1" }));
    assert!(!shows(&rt, &format!("run-stop/{A}")));
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.contains("2 other threads"), "{notice}");
}

#[test]
fn a_stop_of_an_earlier_run_says_nothing_about_the_next() {
    let (mut rt, _sent) = working();
    item(&mut rt, json!({
        "type": "run_interrupt_request", "runId": "run-0", "unresponsiveAt": "2026-12-24T10:00:20Z",
    }));
    assert!(!shows(&rt, &format!("run-stop/{A}")));

    // Nor about one that is over, unless what it left running ignored the Stop.
    rt.update(|s, _| {
        let thread = s.thread_by_id_mut(A).unwrap();
        thread.status = "idle".to_owned();
        thread.active_run_id = None;
        thread.latest_run_id = Some("run-0".into());
    });
    settle(&mut rt);
    assert!(rt.state.run_stop(A).is_none());
    rt.state.thread_by_id_mut(A).unwrap().pending_background_tasks = vec![Default::default()];
    assert!(rt.state.run_stop(A).is_some());
}

#[test]
fn background_work_running_refusal_offers_stop_button_in_banner_and_composer() {
    let (mut rt, sent) = working();
    rt.update(|s, _| {
        let thr = s.thread_by_id_mut(A).unwrap();
        thr.status = "error".to_owned();
        thr.active_run_id = None;
        thr.last_error = Some("Background work is still running".into());
        thr.last_error_code = Some(crate::protocol::ORCHESTRATION_V2_BACKGROUND_WORK_RUNNING_CODE.into());
        s.set_error_banner("Background work is still running");
        s.apply_event(ClientEvent::BackgroundWorkRefusal { thread_id: A.to_owned() });
    });
    settle(&mut rt);

    assert!(shows(&rt, "banner-error-stop"), "error banner must offer Stop action");
    assert!(shows(&rt, &format!("bg-work-stop/{A}")), "composer bar must offer Stop action");

    click(&mut rt, "banner-error-stop");
    assert_eq!(stops(&sent), [format!("stop {A}")]);
    assert!(rt.state.error_banner.is_none());

    click(&mut rt, &format!("bg-work-stop-btn/{A}"));
    assert_eq!(stops(&sent), [format!("stop {A}")]);
}

#[test]
fn individual_subagent_stopping_handles_provider_native_and_app_owned() {
    let (mut state, sent) = harness::live();
    let native_child = "thr-native-sub";
    let weak_child = "thr-weak-sub";
    let app_child = "thr-app-sub";
    let proj_id = state.thread_by_id(A).unwrap().project_id.clone();
    let make_child = |id: &str, creation_source: Option<&str>| ThreadShell {
        id: id.to_owned(),
        project_id: proj_id.clone(),
        title: format!("Sub {id}"),
        status: "running".to_owned(),
        creation_source: creation_source.map(Into::into),
        lineage: Some(Box::new(crate::protocol::ThreadLineage {
            parent_thread_id: Some(A.to_owned()),
            root_thread_id: Some(A.to_owned()),
            relationship_to_parent: Some("subagent".to_owned()),
            ..Default::default()
        })),
        ..Default::default()
    };
    state.threads.push(make_child(native_child, Some("provider")));
    state.threads.push(make_child(weak_child, Some("provider")));
    state.threads.push(make_child(app_child, None));
    state.thread_subagents.insert(
        A.to_owned(),
        vec![
            crate::protocol::ProjectedSubagent {
                id: "sub-native-1".to_owned(),
                thread_id: A.to_owned(),
                run_id: Some("run-parent-1".to_owned()),
                origin: Some("provider_native".to_owned()),
                driver: Some("claudeAgent".to_owned()),
                child_thread_id: Some(native_child.to_owned()),
                status: "running".to_owned(),
                native_task_ref: Some(crate::protocol::NativeTaskRef {
                    strength: Some("strong".to_owned()),
                    native_id: Some("task-xyz".to_owned()),
                }),
                ..Default::default()
            },
            crate::protocol::ProjectedSubagent {
                id: "sub-weak-1".to_owned(),
                thread_id: A.to_owned(),
                run_id: Some("run-parent-1".to_owned()),
                origin: Some("provider_native".to_owned()),
                driver: Some("claudeAgent".to_owned()),
                child_thread_id: Some(weak_child.to_owned()),
                status: "running".to_owned(),
                native_task_ref: Some(crate::protocol::NativeTaskRef {
                    strength: Some("weak".to_owned()),
                    native_id: Some("task-weak".to_owned()),
                }),
                ..Default::default()
            },
            crate::protocol::ProjectedSubagent {
                id: "sub-app-1".to_owned(),
                thread_id: A.to_owned(),
                run_id: Some("run-parent-1".to_owned()),
                origin: Some("app_owned".to_owned()),
                driver: Some("codex".to_owned()),
                child_thread_id: Some(app_child.to_owned()),
                status: "running".to_owned(),
                ..Default::default()
            },
        ],
    );
    state.select_thread(A.to_owned());
    state.open_subagent_thread(native_child.to_owned(), "Native".into(), Some("claudeAgent".into()), false);

    assert!(state.can_stop_subagent_child(native_child));
    assert!(!state.can_stop_subagent_child(weak_child));
    assert!(state.can_stop_subagent_child(app_child));

    let mut rt = harness::runtime(state);
    forget(&sent);

    // Provider-native strong subagent shows Stop button and dispatches ONLY subagent.stop on parent.
    assert!(shows(&rt, &format!("subagent-stop/{native_child}")));
    click(&mut rt, &format!("subagent-stop/{native_child}"));
    let cmds = commands(&sent);
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            ClientCommand::StopSubagent { thread_id, run_id, subagent_id, best_effort: false }
                if thread_id == A && run_id == "run-parent-1" && subagent_id == "sub-native-1"
        )),
        "must dispatch subagent.stop on parent: {cmds:?}"
    );
    assert!(
        !cmds.iter().any(|c| matches!(c, ClientCommand::StopThread(_))),
        "stopping a provider-native subagent must leave parent & child thread.stop untouched: {cmds:?}"
    );

    // Weak provider-native subagent cannot be stopped individually.
    rt.update(|s, _| s.open_subagent_thread(weak_child.to_owned(), "Weak".into(), Some("claudeAgent".into()), false));
    settle(&mut rt);
    assert!(!shows(&rt, &format!("subagent-stop/{weak_child}")));

    // App-owned subagent sends best-effort subagent.stop + StopThread(child).
    rt.update(|s, _| s.stop_subagent_child(app_child));
    let cmds = commands(&sent);
    assert!(cmds.iter().any(|c| matches!(
        c,
        ClientCommand::StopSubagent { thread_id, run_id, subagent_id, best_effort: true }
            if thread_id == A && run_id == "run-parent-1" && subagent_id == "sub-app-1"
    )));
    assert!(cmds.iter().any(|c| matches!(c, ClientCommand::StopThread(id) if id == app_child)));
}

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
    thread.active_run_id = Some("run-1".to_owned());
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
        thread.latest_run_id = Some("run-0".to_owned());
    });
    settle(&mut rt);
    assert!(rt.state.run_stop(A).is_none());
    rt.state.thread_by_id_mut(A).unwrap().pending_background_tasks = vec![Default::default()];
    assert!(rt.state.run_stop(A).is_some());
}

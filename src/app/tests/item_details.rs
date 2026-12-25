#![forbid(unsafe_code)]

//! What a command printed and what an edit changed load once their row is open.

use std::sync::mpsc::Receiver;

use serde_json::{Value, json};

use super::harness::{self, click, commands, forget, says, settle, shows, user_msg};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{CommandOutputFrame, TurnItemDetail};

const A: &str = "thr-rune-port";
/// The thread that `A` was forked from.
const SOURCE: &str = "thr-source";

fn command(id: &str, running: bool) -> TimelineItem {
    TimelineItem::CommandExecution(Box::new(crate::protocol::CommandExecutionItem {
        id: id.to_owned(),
        title: None,
        command: format!("make {id}"),
        description: None,
        output: None,
        output_from: Some(SOURCE.to_owned()),
        exit_code: (!running).then_some(0),
        running,
        started_at: None,
        updated_at: None,
    }))
}

fn edit(id: &str) -> TimelineItem {
    TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
        id: id.to_owned(),
        file_name: format!("src/{id}.rs"),
        additions: 1,
        deletions: 1,
        diff_str: None,
        old_str: None,
        new_str: None,
        diff_from: Some(A.to_owned()),
        started_at: None,
        updated_at: None,
    }))
}

fn showing(items: Vec<TimelineItem>, streams: bool) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.environment.capabilities.command_output_streaming = Some(streams);
    state.select_thread(A.to_owned());
    let mut timeline = vec![user_msg("u1", "Build it")];
    timeline.extend(items);
    state.timelines.insert(A.to_owned(), timeline);
    let mut rt = harness::runtime(state);
    // The work of a turn that is over is folded.
    let group = rt
        .elements()
        .into_iter()
        .filter_map(|e| e.key)
        .find(|key| key.starts_with("work-group/"));
    if let Some(group) = group {
        click(&mut rt, &group);
    }
    forget(&sent);
    (rt, sent)
}

/// What was asked for, as `method item@thread`.
fn asked(sent: &Receiver<ClientCommand>) -> Vec<String> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::WatchCommandOutput { thread_id, item_id } => {
                Some(format!("watch {item_id}@{thread_id}"))
            }
            ClientCommand::UnwatchCommandOutput { item_id } => Some(format!("unwatch {item_id}")),
            ClientCommand::LoadTurnItem { thread_id, item_id } => {
                Some(format!("load {item_id}@{thread_id}"))
            }
            _ => None,
        })
        .collect()
}

fn toggle(rt: &mut Runtime<AppState>, id: &str) {
    let id = id.to_owned();
    rt.update(|s, _| s.toggle_command(&id));
    settle(rt);
}

fn ended(rt: &mut Runtime<AppState>, id: &str) {
    let event = ClientEvent::ThreadItemUpserted {
        thread_id: A.to_owned(),
        item: Box::new(command(id, false)),
        run_id: None,
    };
    rt.update(|s, _| s.apply_event(event));
    settle(rt);
}

fn printed(rt: &mut Runtime<AppState>, id: &str, frame: Value) {
    let event = ClientEvent::CommandOutputArrived {
        item_id: id.to_owned(),
        frame: CommandOutputFrame::from_wire(&frame).expect("a frame"),
    };
    rt.update(|s, _| s.apply_event(event));
    settle(rt);
}

fn loaded(rt: &mut Runtime<AppState>, id: &str, result: Result<Value, &str>) {
    let event = ClientEvent::TurnItemLoaded {
        item_id: id.to_owned(),
        result: result
            .map(|item| TurnItemDetail::from_wire(&json!({ "item": item })).map(Box::new))
            .map_err(str::to_owned),
    };
    rt.update(|s, _| s.apply_event(event));
    settle(rt);
}

#[test]
fn an_open_command_shows_what_it_prints_as_it_comes() {
    let (mut rt, sent) = showing(vec![command("c1", true)], true);
    assert_eq!(asked(&sent), [""; 0], "nothing is loaded for a closed row");

    click(&mut rt, "live/c1");
    assert_eq!(asked(&sent), ["watch c1@thr-source"], "a fork asks the thread it came from");
    assert!(says(&rt, "Loading output…"));

    printed(&mut rt, "c1", json!({ "kind": "replace", "text": "", "truncated": false, "running": true }));
    assert!(says(&rt, "No output yet."));
    printed(&mut rt, "c1", json!({ "kind": "append", "text": "compiling\n", "truncated": false, "running": true }));
    printed(&mut rt, "c1", json!({ "kind": "append", "text": "linking\n", "truncated": false, "running": true }));
    assert!(says(&rt, "2 lines"));
    assert_eq!(rt.state.item_details.get("c1").unwrap().output, "compiling\nlinking\n");

    click(&mut rt, "live/c1");
    assert_eq!(asked(&sent), ["unwatch c1"]);
    click(&mut rt, "live/c1");
    assert_eq!(asked(&sent), ["watch c1@thr-source"], "it went on while the row was closed");

    printed(&mut rt, "c1", json!({ "kind": "replace", "text": "all of it\n", "truncated": false, "running": false }));
    assert!(says(&rt, "1 line"));
    ended(&mut rt, "c1");
    assert!(says(&rt, "1 line"), "it doesn't fold away while it is read");
    click(&mut rt, "work-group/wg-c1");
    assert!(!says(&rt, "1 line"));
    click(&mut rt, "work-group/wg-c1");
    assert!(says(&rt, "1 line"));
    assert_eq!(asked(&sent), [""; 0], "it is over, and r3 has it");
}

#[test]
fn output_that_is_cut_says_so_and_where_the_rest_is() {
    let (mut rt, sent) = showing(vec![command("c1", false)], true);
    let copied = rune::clipboard::memory();
    rt.use_clipboard(&copied);
    toggle(&mut rt, "c1");
    printed(&mut rt, "c1", json!({
        "kind": "replace", "text": "the end\n", "truncated": true, "running": false,
        "savedOutputPath": "/tmp/c1.log",
    }));
    assert!(says(&rt, "Earlier output isn’t shown."));
    click(&mut rt, "cmd-log-copy/c1");
    assert_eq!(copied.content().unwrap().text(), "/tmp/c1.log");

    // Whatever a command prints, r3 keeps the end of it.
    let line = "x".repeat(1023);
    for _ in 0..80 {
        let frame = json!({
            "kind": "append", "text": format!("{line}\n"), "truncated": false, "running": true,
        });
        let event = ClientEvent::CommandOutputArrived {
            item_id: "c1".to_owned(),
            frame: CommandOutputFrame::from_wire(&frame).unwrap(),
        };
        rt.state.apply_event(event);
    }
    let detail = rt.state.item_details.get("c1").unwrap();
    assert!(detail.output.len() <= 64 * 1024 && detail.output.starts_with('x'));
    assert!(detail.output.lines().all(|l| l.len() == 1023), "whole lines are dropped");
    drop(sent);
}

#[test]
fn a_command_that_did_not_load_can_be_tried_again() {
    let (mut rt, sent) = showing(vec![command("c1", false)], true);
    toggle(&mut rt, "c1");
    forget(&sent);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::CommandOutputFailed {
            item_id: "c1".to_owned(),
            error: "No such command.".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(says(&rt, "No such command."));
    click(&mut rt, "detail-retry/c1");
    assert_eq!(asked(&sent), ["watch c1@thr-source"]);
    assert!(says(&rt, "Loading output…"));
    printed(&mut rt, "c1", json!({ "kind": "replace", "text": "", "truncated": false, "running": false }));
    assert!(says(&rt, "No output."));
}

#[test]
fn a_server_that_cannot_stream_is_asked_again_when_the_command_ends() {
    let (mut rt, sent) = showing(vec![command("c1", true)], false);
    click(&mut rt, "live/c1");
    assert_eq!(asked(&sent), ["load c1@thr-source"]);
    loaded(&mut rt, "c1", Ok(json!({ "status": "running", "output": "half\n" })));
    assert!(says(&rt, "1 line"));

    ended(&mut rt, "c1");
    assert_eq!(asked(&sent), ["load c1@thr-source"]);
    loaded(&mut rt, "c1", Ok(json!({ "status": "completed", "output": "half\nwhole\n" })));
    assert!(says(&rt, "2 lines"));
}

#[test]
fn an_edit_loads_what_it_changed_once() {
    let (mut rt, sent) = showing(vec![edit("e1")], true);
    // `showing` opened the group, and the request went out with that.
    assert!(says(&rt, "Loading the change…"));
    loaded(&mut rt, "e1", Err("The server didn’t answer."));
    click(&mut rt, "detail-retry/e1");
    assert_eq!(asked(&sent), ["load e1@thr-rune-port"]);
    loaded(&mut rt, "e1", Ok(json!({
        "status": "completed", "diffStr": "@@ -1 +1 @@\n-old line\n+new line\n",
    })));
    assert!(says(&rt, "new line") && says(&rt, "old line"));
    assert!(!shows(&rt, "detail-failed/e1"));

    // An update of the thread replaces its items, not what was loaded for them.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadItemUpserted {
            thread_id: A.to_owned(),
            item: Box::new(edit("e1")),
            run_id: None,
        });
    });
    settle(&mut rt);
    assert!(says(&rt, "new line"));
    assert_eq!(asked(&sent), [""; 0]);
}

#[test]
fn a_new_connection_asks_again_for_what_had_not_come() {
    let (mut rt, sent) = showing(vec![command("c1", false), edit("e1")], true);
    toggle(&mut rt, "c1");
    forget(&sent);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::WsStatus(false));
        s.apply_event(ClientEvent::WsStatus(true));
    });
    settle(&mut rt);
    assert_eq!(asked(&sent), ["watch c1@thr-source", "load e1@thr-rune-port"]);
}

#[test]
fn find_in_thread_reads_what_was_loaded() {
    let (mut rt, _sent) = showing(vec![command("c1", false)], true);
    let hits = |state: &AppState| {
        let item = &state.timelines[A][1];
        state.find_in_item(item, "needle").is_some()
    };
    assert!(!hits(&rt.state));
    toggle(&mut rt, "c1");
    printed(&mut rt, "c1", json!({ "kind": "replace", "text": "a Needle\n", "truncated": false, "running": false }));
    assert!(hits(&rt.state));
}

#![forbid(unsafe_code)]

//! What goes to the server for a thread's terminals, and the list of them that comes back.

use super::delivery::{Answer, Client};
use super::*;
use crate::protocol::TerminalListNews;

fn attach(terminal_id: &str) -> TerminalAttach {
    TerminalAttach {
        thread_id: "thr-1".to_owned(),
        terminal_id: terminal_id.to_owned(),
        cwd: "/work/tree".to_owned(),
        project_root: Some("/work/repo".to_owned()),
        worktree_path: Some("/work/tree".to_owned()),
        cols: 90,
        rows: 20,
        restart: false,
        stop_on_settle: None,
    }
}

fn close(terminal_id: &str) -> ClientCommand {
    ClientCommand::TerminalClose {
        thread_id: "thr-1".to_owned(),
        terminal_id: terminal_id.to_owned(),
    }
}

#[test]
fn closing_a_terminal_leaves_the_stream_of_another_one_alone() {
    let mut client = Client::serve(|method, payload, _| {
        if !method.ends_with("terminal.attach") {
            return Answer::Succeed(Value::Null);
        }
        Answer::Stream(json!([{
            "type": "snapshot",
            "snapshot": { "history": payload["terminalId"], "status": "running", "cwd": "/work/tree" },
        }]))
    });
    let shown = |client: &mut Client| {
        client.wait(|ev| match ev {
            ClientEvent::TerminalSnapshot { terminal_id, history, .. } => {
                Some((terminal_id.clone(), history.clone()))
            }
            _ => None,
        })
    };
    client.send(ClientCommand::TerminalAttach(attach("term-1")));
    assert_eq!(shown(&mut client), ("term-1".to_owned(), "term-1".to_owned()));
    let mut plain = attach("term-2");
    (plain.worktree_path, plain.restart, plain.stop_on_settle) = (None, true, Some(true));
    client.send(ClientCommand::TerminalAttach(plain));
    assert_eq!(shown(&mut client), ("term-2".to_owned(), "term-2".to_owned()));
    client.send(close("term-1"));
    client.send(close("term-2"));

    let rpcs = client.wait_for_rpcs(6);
    let methods: Vec<&str> = rpcs.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        methods,
        ["terminal.attach", "Interrupt", "terminal.attach", "terminal.close", "Interrupt", "terminal.close"],
        "the second stream only ends with its own terminal"
    );
    assert_eq!(
        rpcs[0].1,
        json!({
            "threadId": "thr-1", "terminalId": "term-1", "cwd": "/work/tree",
            "worktreePath": "/work/tree", "cols": 90, "rows": 20, "restartIfNotRunning": false,
            "env": { "T3CODE_PROJECT_ROOT": "/work/repo", "T3CODE_WORKTREE_PATH": "/work/tree" },
        })
    );
    assert_eq!(
        rpcs[2].1,
        json!({
            "threadId": "thr-1", "terminalId": "term-2", "cwd": "/work/tree",
            "cols": 90, "rows": 20, "restartIfNotRunning": true, "stopOnSettle": true,
            "env": { "T3CODE_PROJECT_ROOT": "/work/repo" },
        })
    );
    assert_eq!(
        rpcs[3].1,
        json!({ "threadId": "thr-1", "terminalId": "term-1", "deleteHistory": true })
    );
}

#[test]
fn the_list_of_terminals_comes_by_itself() {
    let mut client = Client::serve(|_, _, _| Answer::Silence);
    let news = client.wait(|ev| match ev {
        ClientEvent::TerminalsListed(news) => Some(news.clone()),
        _ => None,
    });
    let [TerminalListNews::All(all), TerminalListNews::Gone { terminal_id, .. }] = news.as_slice()
    else {
        panic!("{news:?}")
    };
    assert_eq!((all[0].label.as_str(), terminal_id.as_str()), ("npm run dev", "term-1"));
}

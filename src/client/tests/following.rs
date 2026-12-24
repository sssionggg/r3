#![forbid(unsafe_code)]

//! A bridge that only follows a server's threads: what it asks for, and what it leaves alone.

use std::collections::BTreeSet;

use super::*;
use crate::protocol::ThreadChange;

/// Everything that was asked of the server: the paths of requests, and the methods of RPCs. A new
/// socket shows as `socket`.
type Asked = Arc<Mutex<Vec<String>>>;

/// A server with a thread in a repository. The first change to a thread breaks the connection.
fn serve() -> (String, Asked) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock t3 server");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked = Asked::default();
    let seen = Arc::clone(&asked);
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let seen = Arc::clone(&seen);
            thread::spawn(move || serve_connection(stream, &seen));
        }
    });
    (url, asked)
}

fn serve_connection(mut stream: TcpStream, asked: &Asked) {
    let Some(req) = MockHttpRequest::read(&mut stream) else { return };
    let note = |what: &str| asked.lock().unwrap().push(what.to_owned());
    if !req.is_ws_upgrade() {
        let path = req.path.split('?').next().unwrap_or_default();
        note(path);
        if path == "/api/orchestration/shell" {
            let at = "2026-12-20T00:00:00Z";
            let repo = json!({ "branch": "main", "worktreePath": "/work/tree" });
            return respond_ok(&mut stream, &json!({
                "snapshotSequence": 1,
                "projects": [mock_project_json("p-1", "acme/app", "/work/app", at)],
                "threads": [mock_thread_json("thr-1", "p-1", "Crash on launch", at, at, repo)],
            }));
        }
        let env = mock_environment_json("env-far", "Far", "0.1.20", None);
        return respond_standard_bootstrap(&mut stream, &req.path, &env, "ws-ticket", 1);
    }
    let Some(mut ws) = req.try_accept_ws(stream) else { return };
    note("socket");
    while let Some(rpc) = ws.next_json() {
        let (id, method) = (rpc["id"].as_str().unwrap_or_default(), rpc["tag"].as_str());
        // Pings and acks have none.
        let Some(method) = method else { continue };
        note(method);
        if method.ends_with("subscribeShell") {
            let renamed = json!({
                "kind": "thread.patched", "sequence": 2, "threadId": "thr-1",
                "patch": { "title": "Crash on every launch" },
            });
            ws.chunk(id, json!([renamed, { "kind": "synchronized", "throughSequence": 2 }]));
        } else if method.ends_with("dispatchCommand") {
            let before = asked.lock().unwrap().iter().filter(|m| m.ends_with(method)).count();
            if before == 1 {
                return;
            }
            ws.exit_ok(id, json!({ "sequence": 3 }));
        }
    }
}

fn wait<T>(bridge: &ServerBridge, pick: impl Fn(&ClientEvent) -> Option<T>) -> (T, Vec<ClientEvent>) {
    let mut passed = Vec::new();
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        // What comes along with it is kept.
        let mut found = None;
        for event in bridge.drain() {
            found = found.or_else(|| pick(&event));
            passed.push(event);
        }
        if let Some(found) = found {
            return (found, passed);
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("event did not arrive; got {passed:?}");
}

#[test]
fn a_follower_asks_for_the_list_of_threads_and_nothing_else() {
    let (url, asked) = serve();
    let bridge = ServerBridge::follow_threads();
    bridge.send(ClientCommand::Connect(bearer_connect_config(url, "tok")));
    let is_renamed = |ev: &ClientEvent| {
        matches!(ev, ClientEvent::ThreadPatched { thread_id, .. } if thread_id == "thr-1").then_some(())
    };
    let ((), told) = wait(&bridge, is_renamed);
    assert!(told.iter().any(|ev| matches!(ev, ClientEvent::Connected { ws_live: true, .. })));
    let listed = told.iter().any(|ev| match ev {
        ClientEvent::ShellLoaded(shell) => shell.threads.len() == 1 && shell.projects.len() == 1,
        _ => false,
    });
    assert!(listed);

    // It can change threads as well, and comes back by itself.
    let settle = |command_id: &str| ClientCommand::ChangeThread {
        command_id: command_id.to_owned(),
        thread_id: "thr-1".to_owned(),
        change: ThreadChange::Settle,
    };
    let finished = |ev: &ClientEvent| match ev {
        ClientEvent::ThreadChangeFinished { command_id, result } => {
            Some((command_id.clone(), result.is_ok()))
        }
        _ => None,
    };
    bridge.send(settle("cmd-1"));
    wait(&bridge, |ev| matches!(ev, ClientEvent::WsStatus(true)).then_some(()));
    bridge.send(settle("cmd-2"));
    let second = |ev: &ClientEvent| finished(ev).filter(|(id, _)| id == "cmd-2");
    assert_eq!(wait(&bridge, second).0, ("cmd-2".to_owned(), true));

    // Long enough for one more to show up.
    thread::sleep(Duration::from_millis(300));
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|m| *m == "socket").count(), 2);
    let kinds: BTreeSet<&str> = asked.iter().map(String::as_str).collect();
    let expected = [
        "/.well-known/t3/environment",
        "/api/auth/session",
        "/api/auth/websocket-ticket/rpc",
        "/api/orchestration/shell",
        "orchestration.dispatchCommand",
        "orchestration.subscribeShell",
        "socket",
    ];
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), expected);
}

#[test]
fn retiring_a_bridge_doesnt_wait_for_a_server_that_is_slow() {
    // It takes the connection and never answers.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock t3 server");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bridge = ServerBridge::follow_threads();
    bridge.send(ClientCommand::Connect(bearer_connect_config(url, "tok")));
    let _held = listener.accept().expect("the bridge connects");
    let before = Instant::now();
    bridge.retire();
    assert!(before.elapsed() < Duration::from_millis(500));
}

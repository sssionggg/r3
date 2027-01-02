#![forbid(unsafe_code)]

//! Messages and file saves against a server that drops connections and refuses writes.

use super::*;
use crate::protocol::{DiffScope, LineNote, ThreadChange, file_content_revision, with_line_notes};

const USER_RPC_SUFFIXES: &[&str] = &[
    "dispatchCommand",
    "launchThread",
    "readFile",
    "writeFile",
    "getDiffPreview",
    "getTurnDiff",
    "getFullThreadDiff",
    "getBranchCommits",
    "searchEntries",
    "pullRequests.list",
    "pullRequests.summary",
    "pullRequests.detail",
    "pullRequests.activity",
    "pullRequests.runAction",
    "pullRequests.submitReview",
    "pullRequests.filesViewed",
    "pullRequests.setFilesViewed",
    "pullRequests.comment",
    "pullRequests.reviewGuide",
    "pullRequests.generateReviewGuide",
    "pullRequests.artifacts",
    "git.runStackedAction",
    "issues.list",
    "issues.detail",
    "issues.comment",
    "issues.setState",
    "issues.linkedThreads",
    "orchestration.getOlderSettledThreads",
    "orchestration.searchThread",
    "threadHandoff.options",
    "threadHandoff.start",
    "threadHandoff.cancel",
    "threadHandoff.adopt",
    "server.updateSettings",
    "server.updateProvider",
    "provider.auth.start",
    "provider.auth.logout",
    "server.getNpmRelease",
    "server.updateServer",
    "server.runStorageCleanup",
    "server.reclaimDatabaseSpace",
    "tools.list",
    "workflows.answer",
    "workflows.getDefinition",
    "workflows.saveDefinition",
    "workflows.deleteDefinition",
    "scheduledTasks.upsert",
    "scheduledTasks.runNow",
    "scheduledTasks.rotateWebhookToken",
    "scheduledTasks.listWebhookDeliveries",
    "scheduledTasks.getWebhookDelivery",
    "orchestration.subscribePromptSuggestion",
    "server.getWrappedHistory",
    "server.getHostResources",
    "getUsageSummary",
    "getTurnItem",
    "forceStopThread",
    "subscribeCommandOutput",
    "subscribeVcsStatus",
    "vcs.listRefs",
    "vcs.createWorktree",
    "threads.moveWorkspace",
    "guestShare.list",
    "terminal.attach",
    "terminal.close",
    "preview.list",
    "preview.open",
    "preview.close",
    "subscribeDiscoveredLocalServers",
    "attachments.createUploadUrl",
    "assets.createUrl",
];

/// How the mock server treats one RPC.
pub(super) enum Answer {
    Succeed(Value),
    Fail(Value),
    /// Closes the socket without answering.
    HangUp,
    /// Leaves the request waiting.
    Silence,
    /// Sends these values and leaves the stream open.
    Stream(Value),
    /// Sends these values, then ends the stream like this.
    StreamThen(Value, Result<(), Value>),
}

impl Answer {
    pub(super) fn fail_msg(message: &str) -> Self {
        Self::Fail(json!({ "message": message }))
    }
}

type Rpcs = Arc<Mutex<Vec<(String, Value)>>>;

/// Serves a paired environment whose user-made RPCs are answered by `answer`, which gets the
/// method, the payload, and how many such RPCs came before.
fn serve(answer: impl Fn(&str, &Value, usize) -> Answer + Send + Sync + 'static) -> (String, Rpcs) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock t3 server");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let rpcs: Rpcs = Arc::default();
    let (seen, answer) = (Arc::clone(&rpcs), Arc::new(answer));
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
            thread::spawn(move || serve_connection(stream, &seen, answer.as_ref()));
        }
    });
    (url, rpcs)
}

fn serve_connection(
    mut stream: TcpStream,
    seen: &Rpcs,
    answer: &dyn Fn(&str, &Value, usize) -> Answer,
) {
    let Some(req) = MockHttpRequest::read(&mut stream) else {
        return;
    };
    if req.is_ws_upgrade() {
        if let Some(mut ws) = req.try_accept_ws(stream) {
            let mut streams = std::collections::HashSet::new();
            while let Some(env) = ws.next_json() {
                if env["_tag"] == "Interrupt" {
                    let id = env["requestId"].as_str().unwrap_or_default();
                    if streams.contains(id) {
                        seen.lock().unwrap().push(("Interrupt".to_owned(), Value::Null));
                    }
                    continue;
                }
                let method = env["tag"].as_str().unwrap_or_default();
                if method.ends_with("subscribeShell")
                    && env["payload"]["requestCompletionMarker"] == true
                {
                    let id = env["id"].as_str().unwrap_or_default();
                    ws.chunk(id, json!([{ "kind": "synchronized", "throughSequence": 1 }]));
                }
                if method.ends_with("subscribeRefreshes") {
                    let id = env["id"].as_str().unwrap_or_default();
                    let last = json!({ "revision": 1, "streamId": "a", "reason": "turn-pushed" });
                    ws.chunk(id, json!([last]));
                }
                if method == "subscribeTerminalMetadata" {
                    let id = env["id"].as_str().unwrap_or_default();
                    let dev = json!({
                        "threadId": "thr-1", "terminalId": "term-1", "cwd": "/w", "status": "running",
                        "hasRunningSubprocess": true, "label": "npm run dev",
                    });
                    let ended = json!({ "type": "remove", "threadId": "thr-1", "terminalId": "term-1" });
                    ws.chunk(id, json!([{ "type": "snapshot", "terminals": [dev] }, ended]));
                }
                if !USER_RPC_SUFFIXES.iter().any(|m| method.ends_with(m)) {
                    continue;
                }
                let earlier = {
                    let mut seen = seen.lock().unwrap();
                    seen.push((method.to_owned(), env["payload"].clone()));
                    seen.len() - 1
                };
                let id = env["id"].as_str().unwrap_or_default();
                match answer(method, &env["payload"], earlier) {
                    Answer::Succeed(value) => ws.exit_ok(id, value),
                    Answer::Fail(error) => ws.exit_fail(id, error),
                    Answer::HangUp => return,
                    Answer::Silence => continue,
                    Answer::Stream(values) => {
                        ws.chunk(id, values);
                        streams.insert(id.to_owned());
                    }
                    Answer::StreamThen(values, end) => {
                        ws.chunk(id, values);
                        match end {
                            Ok(()) => ws.exit_ok(id, Value::Null),
                            Err(error) => ws.exit_fail(id, error),
                        }
                    }
                }
            }
        }
        return;
    }
    let env = mock_environment_json("env-delivery", "Delivery", "0.1.20", None);
    respond_standard_bootstrap(&mut stream, &req.path, &env, "ws-ticket", 1);
}

pub(super) struct Client {
    bridge: ServerBridge,
    rpcs: Rpcs,
    waiting: std::collections::VecDeque<ClientEvent>,
    /// Events that no `wait` took.
    passed: Vec<ClientEvent>,
}

impl Client {
    pub(super) fn serve(
        answer: impl Fn(&str, &Value, usize) -> Answer + Send + Sync + 'static,
    ) -> Self {
        let (url, rpcs) = serve(answer);
        let mut client = Self {
            bridge: connect_bridge(bearer_connect_config(url, "tok")),
            rpcs,
            waiting: Default::default(),
            passed: Vec::new(),
        };
        client.wait(|ev| matches!(ev, ClientEvent::Connected { .. }).then_some(()));
        client
    }

    pub(super) fn send(&self, cmd: ClientCommand) {
        self.bridge.send(cmd);
    }

    pub(super) fn disconnect(&self) {
        self.send(ClientCommand::Disconnect);
    }

    /// The first event that `pick` takes.
    pub(super) fn wait<T>(&mut self, pick: impl Fn(&ClientEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            self.waiting.extend(self.bridge.drain());
            while let Some(event) = self.waiting.pop_front() {
                if let Some(found) = pick(&event) {
                    return found;
                }
                self.passed.push(event);
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("event did not arrive; got {:?}", self.passed);
    }

    pub(super) fn wait_ws_live(&mut self) {
        self.wait(|ev| matches!(ev, ClientEvent::WsStatus(true)).then_some(()));
    }

    pub(super) fn rpcs(&self) -> Vec<(String, Value)> {
        self.rpcs.lock().unwrap().clone()
    }

    pub(super) fn wait_for_rpcs(&self, count: usize) -> Vec<(String, Value)> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.rpcs.lock().unwrap().len() < count && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        // Long enough for one too many to show up.
        thread::sleep(Duration::from_millis(150));
        self.rpcs()
    }

    fn drain_remaining(&mut self) {
        self.passed.extend(self.waiting.drain(..));
        self.passed.extend(self.bridge.drain());
    }

    fn send_message(&self, text: &str) {
        self.send(ClientCommand::SendMessage {
            thread_id: "thr-1".to_owned(),
            message_id: format!("msg-{text}"),
            draft: Box::new(MessageDraft::text_only(ComposerKind::Main, text.to_owned())),
            model_selection: None,
            title_seed: None,
            dispatch_mode: None,
            target_run_id: None,
        });
    }

    /// The next message handed back, as its text and the reason.
    fn returned_message(&mut self) -> (String, String) {
        self.wait(|ev| match ev {
            ClientEvent::MessageDispatchFailed { draft, error, .. } => {
                Some((draft.text.clone(), error.clone()))
            }
            _ => None,
        })
    }
}

#[test]
fn a_message_whose_answer_got_lost_goes_out_again_under_the_same_command() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::HangUp,
        _ => Answer::Succeed(json!({})),
    });
    client.send_message("Ship it");
    client.wait_ws_live();

    let sent = client.wait_for_rpcs(2);
    assert_eq!(sent.len(), 2, "answered, so it is not sent a third time");
    assert_eq!(sent[0], sent[1], "one commandId and messageId for both");
    client.drain_remaining();
    assert!(
        !client.passed.iter().any(|ev| matches!(ev, ClientEvent::MessageDispatchFailed { .. })),
        "a delivered message must not come back"
    );
}

#[test]
fn a_message_that_keeps_losing_its_connection_comes_back_after_three_tries() {
    let mut client = Client::serve(|_, _, _| Answer::HangUp);
    client.send_message("Poison");
    let (text, reason) = client.returned_message();
    assert_eq!(text, "Poison");
    assert!(reason.contains("Check the thread"), "it may have arrived: {reason}");
    assert_eq!(client.rpcs().len(), 3);
}

#[test]
fn leaving_the_server_hands_unanswered_messages_back_latest_first() {
    let mut client = Client::serve(|_, _, _| Answer::Silence);
    client.send_message("first");
    client.send_message("second");
    client.wait_for_rpcs(2);
    client.disconnect();
    assert_eq!(client.returned_message().0, "second");
    assert_eq!(client.returned_message().0, "first");

    client.send_message("third");
    let (text, reason) = client.returned_message();
    assert_eq!(text, "third");
    assert!(reason.contains("wasn’t sent"), "{reason}");
}

#[test]
fn a_refused_message_comes_back_with_the_servers_reason() {
    let mut client = Client::serve(|_, _, _| Answer::fail_msg("Thread is archived"));
    client.send_message("Hello");
    assert_eq!(
        client.returned_message(),
        ("Hello".to_owned(), "Thread is archived".to_owned())
    );
}

#[test]
fn a_side_chats_first_message_is_kept_when_only_the_fork_worked() {
    let mut client = Client::serve(|_, payload, _| match payload["type"].as_str() {
        Some("message.dispatch") => Answer::fail_msg("No provider"),
        _ => Answer::Succeed(json!({})),
    });
    client.send(ClientCommand::StartSideChat {
        source_thread_id: "thr-1".to_owned(),
        title: "Side chat".to_owned(),
        initial_prompt: Some("Why this approach?".to_owned()),
        from_composer: true,
        model_selection: None,
        runtime_mode: None,
    });
    assert_eq!(client.returned_message().0, "Why this approach?");
    assert!(client.passed.iter().any(|ev| matches!(ev, ClientEvent::SideChatReady { .. })));
}

fn queued(run_id: &str) -> QueuedRunItem {
    QueuedRunItem { run_id: run_id.to_owned(), text: "Later".to_owned(), ..Default::default() }
}

#[test]
fn queue_changes_survive_a_lost_connection() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::HangUp,
        _ => Answer::Succeed(json!({})),
    });
    let steer = QueueChange::Steer { run: queued("run-3"), target_run_id: "run-0".to_owned() };
    for change in [
        QueueChange::Cancel(queued("run-1")),
        QueueChange::Start(queued("run-2")),
        steer,
        QueueChange::Resume,
    ] {
        client.send(ClientCommand::ChangeQueue {
            thread_id: "thr-1".to_owned(),
            change: Box::new(change),
        });
    }
    client.wait_ws_live();

    let sent = client.wait_for_rpcs(5);
    assert_eq!(sent[0], sent[1], "the first one goes out again under its own commandId");
    let changes: Vec<Value> = sent
        .into_iter()
        .skip(1)
        .map(|(_, mut payload)| {
            payload.as_object_mut().unwrap().remove("commandId").expect("a commandId");
            payload
        })
        .collect();
    assert_eq!(
        changes,
        [
            json!({ "type": "queued-run.cancel", "threadId": "thr-1", "runId": "run-1" }),
            json!({ "type": "queued-run.start", "threadId": "thr-1", "runId": "run-2" }),
            json!({
                "type": "queued-message.promote-to-steer",
                "threadId": "thr-1",
                "queuedRunId": "run-3",
                "targetRunId": "run-0",
            }),
            json!({ "type": "queue.resume", "threadId": "thr-1" }),
        ]
    );
}

#[test]
fn a_queue_change_that_fails_gives_the_message_back() {
    let mut client = Client::serve(|_, _, _| Answer::fail_msg("Run is not queued"));
    let failed = |ev: &ClientEvent| match ev {
        ClientEvent::QueueChangeFailed { change, error, .. } => {
            Some(((**change).clone(), error.clone()))
        }
        _ => None,
    };
    let change = QueueChange::Cancel(queued("run-1"));
    let cancel = || ClientCommand::ChangeQueue {
        thread_id: "thr-1".to_owned(),
        change: Box::new(change.clone()),
    };
    client.send(cancel());
    assert_eq!(client.wait(failed), (change.clone(), "Run is not queued".to_owned()));

    client.disconnect();
    client.send(cancel());
    let (returned, error) = client.wait(failed);
    assert_eq!(returned, change);
    assert!(error.contains("wasn’t removed"), "{error}");
}

fn read(path: &str) -> ClientCommand {
    ClientCommand::ReadProjectFile {
        cwd: "/repo".to_owned(),
        relative_path: path.to_owned(),
    }
}

#[test]
fn a_file_read_survives_a_lost_connection() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::HangUp,
        1 => Answer::Succeed(json!({ "relativePath": "a.rs", "contents": "a\n" })),
        _ => Answer::fail_msg("No such file"),
    });
    client.send(read("a.rs"));
    let contents = client.wait(|ev| match ev {
        ClientEvent::ProjectFileLoaded { contents, .. } => Some(contents.clone()),
        _ => None,
    });
    assert_eq!(contents, "a\n");
    assert_eq!(client.rpcs().len(), 2);

    let failed = |ev: &ClientEvent| match ev {
        ClientEvent::ProjectFileLoadFailed { relative_path, error, .. } => {
            Some((relative_path.clone(), error.clone()))
        }
        _ => None,
    };
    client.send(read("b.rs"));
    assert_eq!(client.wait(failed), ("b.rs".to_owned(), "No such file".to_owned()));
    client.disconnect();
    client.send(read("c.rs"));
    let (path, error) = client.wait(failed);
    assert_eq!(path, "c.rs");
    assert!(error.contains("wasn’t opened"), "{error}");
}

#[test]
fn only_the_last_file_asked_for_is_read_again() {
    let mut client = Client::serve(|_, payload, earlier| match (earlier, &payload["relativePath"]) {
        (0, _) => Answer::Silence,
        (1, _) => Answer::HangUp,
        (_, path) => Answer::Succeed(json!({ "relativePath": path, "contents": "" })),
    });
    client.send(read("a.rs"));
    client.send(read("b.rs"));
    client.wait(|ev| matches!(ev, ClientEvent::ProjectFileLoaded { .. }).then_some(()));
    let paths: Vec<Value> =
        client.wait_for_rpcs(3).iter().map(|(_, p)| p["relativePath"].clone()).collect();
    assert_eq!(paths, ["a.rs", "b.rs", "b.rs"]);
}

fn save(replaces: Option<&str>) -> FileSave {
    FileSave {
        cwd: "/repo".to_owned(),
        relative_path: "src/lib.rs".to_owned(),
        contents: std::sync::Arc::from("mine\n"),
        replaces: replaces.map(|text| vec![file_content_revision(text)]),
    }
}

/// Sends `save` to a server that has `disk` and ignores `ifRevisions`, as older ones do.
fn save_over(disk: &'static str, save: FileSave) -> (Result<(), FileSaveFailure>, Vec<String>) {
    let mut client = Client::serve(move |method, _, _| match method {
        "projects.readFile" => Answer::Succeed(json!({
            "relativePath": "src/lib.rs",
            "contents": disk,
            "byteLength": disk.len(),
            "truncated": false,
        })),
        _ => Answer::Succeed(json!({ "relativePath": "src/lib.rs" })),
    });
    client.send(ClientCommand::WriteProjectFile(save));
    let result = client.wait(|ev| match ev {
        ClientEvent::ProjectFileSaved(_) => Some(Ok(())),
        ClientEvent::ProjectFileSaveFailed { failure, .. } => Some(Err(failure.clone())),
        _ => None,
    });
    let methods = client.rpcs().into_iter().map(|(method, _)| method).collect();
    (result, methods)
}

#[test]
fn a_save_only_replaces_the_text_it_started_from() {
    let (read, write) = ("projects.readFile".to_owned(), "projects.writeFile".to_owned());
    let checked_write = vec![read.clone(), write.clone()];
    assert_eq!(save_over("old\n", save(Some("old\n"))), (Ok(()), checked_write.clone()));
    assert_eq!(
        save_over("mine\n", save(Some("old\n"))),
        (Ok(()), checked_write),
        "an earlier try of the same save is no conflict"
    );
    assert_eq!(
        save_over("an agent's\n", save(Some("old\n"))),
        (Err(FileSaveFailure::ChangedOnDisk), vec![read]),
        "nothing is written over text the user has not seen"
    );
    assert_eq!(
        save_over("an agent's\n", save(None)),
        (Ok(()), vec![write]),
        "unless they chose to"
    );
}

#[test]
fn a_save_names_its_revisions_and_hears_that_the_file_changed() {
    let mut client = Client::serve(|method, _, _| match method {
        "projects.readFile" => {
            Answer::Succeed(json!({ "relativePath": "src/lib.rs", "contents": "old\n" }))
        }
        _ => Answer::Fail(json!({
            "_tag": "ProjectWriteFileError",
            "failure": "changed_on_disk",
            "message": "The file changed on disk.",
        })),
    });
    client.send(ClientCommand::WriteProjectFile(save(Some("old\n"))));
    let failure = client.wait(|ev| match ev {
        ClientEvent::ProjectFileSaveFailed { failure, .. } => Some(failure.clone()),
        _ => None,
    });
    assert_eq!(failure, FileSaveFailure::ChangedOnDisk);
    let sent = client.rpcs();
    assert_eq!(sent[0].1["allowMissing"], json!(true));
    assert_eq!(sent[1].1["ifRevisions"], json!([file_content_revision("old\n")]));
}

#[test]
fn file_revisions_match_the_servers() {
    // From `fileContentRevision` in t3code: UTF-16 units, then the SHA-256 of the UTF-8 bytes.
    assert_eq!(
        file_content_revision(""),
        "0:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        file_content_revision("abc"),
        "3:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(file_content_revision("é😀").starts_with("3:"));
}

#[test]
fn a_checkpoint_diff_bypasses_the_workspace_preview_and_keeps_its_range() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Succeed(json!({ "diff": "turn" })),
        1 => Answer::Fail(json!({ "message": "No checkpoint" })),
        _ => Answer::Succeed(json!({ "diff": "full" })),
    });
    for expected in [Ok("turn".to_owned()), Err("No checkpoint".to_owned())] {
        client.send(ClientCommand::LoadThreadDiff {
            thread_id: "thr-1".into(),
            cwd: Some("/repo".into()),
            scope: DiffScope::Turn(2),
            last_turn: 5,
        });
        let result = client.wait(|ev| match ev {
            ClientEvent::ScopedDiffFinished {
                thread_id,
                scope: DiffScope::Turn(2),
                result,
            } if thread_id == "thr-1" => Some(result.clone()),
            _ => None,
        });
        assert_eq!(result, expected);
    }
    client.send(ClientCommand::LoadThreadDiff {
        thread_id: "thr-1".into(),
        cwd: None,
        scope: DiffScope::All,
        last_turn: 2,
    });
    client.wait(|ev| match ev {
        ClientEvent::ThreadDiffLoaded { diff, .. } if diff == "full" => Some(()),
        _ => None,
    });
    let calls = client.wait_for_rpcs(3);
    assert_eq!(
        calls[0],
        (
            "orchestration.getTurnDiff".to_owned(),
            json!({
                "threadId": "thr-1", "fromTurnCount": 1, "toTurnCount": 2
            })
        )
    );
    assert_eq!(calls[1], calls[0]);
    assert_eq!(
        calls[2],
        (
            "orchestration.getFullThreadDiff".to_owned(),
            json!({
                "threadId": "thr-1", "toTurnCount": 2
            })
        )
    );
}

#[test]
fn part_of_the_changes_is_asked_for_by_what_it_is() {
    let mut client = Client::serve(|_, payload, _| {
        // An older server doesn't know single commits, and answers with what it does know.
        let kind = if payload.get("sourceKind").is_some() { "working-tree" } else { "branch-range" };
        Answer::Succeed(json!({ "sources": [{ "kind": kind, "diff": "dirty" }] }))
    });
    let load = |scope: DiffScope, cwd: Option<&str>| ClientCommand::LoadThreadDiff {
        thread_id: "thr-1".to_owned(),
        scope,
        cwd: cwd.map(str::to_owned),
        last_turn: 3,
    };
    let mut result = |command: ClientCommand| {
        client.send(command);
        client.wait(|ev| match ev {
            ClientEvent::ScopedDiffFinished { result, .. } => Some(result.clone()),
            _ => None,
        })
    };
    assert_eq!(result(load(DiffScope::Uncommitted, Some("/repo"))), Ok("dirty".to_owned()));
    let commit = DiffScope::Commit("abc".to_owned());
    let refused = result(load(commit.clone(), Some("/repo"))).unwrap_err();
    assert!(refused.contains("Updating it may help"), "{refused}");
    assert!(result(load(commit, None)).unwrap_err().contains("no folder"));
    let preview = "review.getDiffPreview".to_owned();
    assert_eq!(
        client.wait_for_rpcs(2),
        [
            (preview.clone(), json!({ "cwd": "/repo", "sourceKind": "working-tree" })),
            (preview, json!({ "cwd": "/repo", "commitSha": "abc" })),
        ]
    );
}

#[test]
fn commits_and_file_names_come_back_with_what_was_asked() {
    let mut client = Client::serve(|method, _, earlier| match (method, earlier) {
        ("review.getBranchCommits", 0) => Answer::Succeed(json!({
            "commits": [{
                "sha": "abc", "subject": "One", "committedAt": "2026-12-18T10:00:00Z"
            }],
            "truncated": false,
        })),
        ("projects.searchEntries", 1) => Answer::Succeed(json!({
            "entries": [{ "path": "src/a.rs", "kind": "file" }],
            "truncated": false,
        })),
        _ => Answer::fail_msg("Too slow"),
    });
    let commits = || ClientCommand::LoadBranchCommits { cwd: "/repo".to_owned() };
    let listed = |ev: &ClientEvent| match ev {
        ClientEvent::BranchCommitsFinished { cwd, result } => Some((cwd.clone(), result.clone())),
        _ => None,
    };
    client.send(commits());
    let (cwd, list) = client.wait(listed);
    let list = list.expect("a list");
    assert_eq!((cwd.as_str(), list.commits[0].subject.as_str()), ("/repo", "One"));

    let search = || ClientCommand::SearchProjectEntries {
        cwd: "/repo".to_owned(),
        query: "a".to_owned(),
        limit: 5,
    };
    let found = |ev: &ClientEvent| match ev {
        ClientEvent::ProjectEntriesFound { query, result, .. } if query == "a" => {
            Some(result.clone().map(|entries| entries.len()))
        }
        _ => None,
    };
    client.send(search());
    assert_eq!(client.wait(found), Ok(1));
    client.send(search());
    assert_eq!(client.wait(found), Err("Too slow".to_owned()));
    client.send(commits());
    assert_eq!(client.wait(listed).1, Err("Too slow".to_owned()));
    let payload = json!({ "cwd": "/repo", "query": "a", "limit": 5, "kind": "file" });
    assert_eq!(client.rpcs()[1], ("projects.searchEntries".to_owned(), payload));
}

#[test]
fn comments_on_lines_travel_as_records_the_message_refers_to() {
    let client = Client::serve(|_, _, _| Answer::Succeed(json!({})));
    let note = LineNote {
        section_id: "unstaged".to_owned(),
        section_title: "Uncommitted".to_owned(),
        file_path: "src/a.rs".to_owned(),
        start_index: 1,
        end_index: 2,
        range_label: "+2 to +3".to_owned(),
        text: "Why?".to_owned(),
        diff: "@@ -2,0 +2,2 @@\n+a\n+b".to_owned(),
        fence_language: "diff".to_owned(),
        ..LineNote::default()
    };
    let text = with_line_notes(&[note], "Please check");
    client.send_message(&text);
    client.send(ClientCommand::EditQueuedRun {
        thread_id: "thr-1".to_owned(),
        previous: Box::new(queued("run-1")),
        draft: Box::new(MessageDraft::text_only(ComposerKind::Main, text.clone())),
    });
    client.send(ClientCommand::EditQueuedRun {
        thread_id: "thr-1".to_owned(),
        previous: Box::new(queued("run-1")),
        draft: Box::new(MessageDraft::text_only(ComposerKind::Main, "Later".to_owned())),
    });
    let sent = client.wait_for_rpcs(3);
    let mut ids = Vec::new();
    for (_, payload) in &sent[..2] {
        let record = &payload["context"]["records"][0];
        let id = record["contextId"].as_str().expect("an id");
        assert_eq!(
            payload["text"],
            format!("[a.rs +2 to +3](t3-context://v1/review-comment/{id})\n\nPlease check")
        );
        assert_eq!(payload["context"]["version"], 1);
        assert_eq!(record["kind"], "review-comment");
        assert_eq!((&record["startIndex"], &record["endIndex"]), (&json!(1), &json!(2)));
        assert_eq!((&record["text"], &record["filePath"]), (&json!("Why?"), &json!("src/a.rs")));
        ids.push(id.to_owned());
    }
    assert_ne!(ids[0], ids[1]);
    assert_eq!((&sent[2].1["text"], sent[2].1.get("context")), (&json!("Later"), None));
}

#[test]
fn a_thread_without_changes_says_so_and_a_diff_that_fails_says_why() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Succeed(json!({ "sources": [{ "kind": "working-tree", "diff": "" }] })),
        _ => Answer::fail_msg("Not a repository"),
    });
    let load = || ClientCommand::LoadThreadDiff {
        scope: DiffScope::All,
        thread_id: "thr-1".to_owned(),
        cwd: Some("/repo".to_owned()),
        last_turn: 0,
    };
    client.send(load());
    let diff = client.wait(|ev| match ev {
        ClientEvent::ThreadDiffLoaded { diff, .. } => Some(diff.clone()),
        _ => None,
    });
    assert_eq!(diff, "", "an empty diff arrives, to clear the one before");
    client.send(load());
    let error = client.wait(|ev| match ev {
        ClientEvent::ThreadDiffFailed { error, .. } => Some(error.clone()),
        _ => None,
    });
    assert_eq!(error, "Not a repository");
}

#[test]
fn dismissal_dispatch_returns_the_servers_result() {
    let mut client = Client::serve(|_, _, earlier| {
        if earlier == 0 {
            Answer::Fail(json!({"message": "Still required"}))
        } else {
            Answer::Succeed(json!({}))
        }
    });
    let key = crate::client::RuntimeKey { thread_id: "t".into(), request_id: "q".into() };
    for accepted in [false, true] {
        client.send(ClientCommand::DismissUserInput { key: key.clone() });
        let result = client.wait(|ev| match ev {
            ClientEvent::RuntimeResponseFinished { key: answered, result } if *answered == key => {
                Some(result.clone())
            }
            _ => None,
        });
        assert_eq!(result.is_ok(), accepted);
    }
    let calls = client.wait_for_rpcs(2);
    assert_eq!(calls[0].1["type"], "thread.user-input.dismiss");
    assert_eq!(calls[0].1["threadId"], "t");
    assert_eq!(calls[0].1["requestId"], "q");
}

fn watch(item_id: &str) -> ClientCommand {
    ClientCommand::WatchCommandOutput { thread_id: "thr-1".to_owned(), item_id: item_id.to_owned() }
}

fn output(ev: &ClientEvent) -> Option<(String, String)> {
    match ev {
        ClientEvent::CommandOutputArrived { item_id, frame } => {
            Some((item_id.clone(), frame.text.clone()))
        }
        _ => None,
    }
}

#[test]
fn a_watched_command_goes_on_after_a_lost_connection_until_it_is_closed() {
    let frame = |text: &str| {
        json!([{ "kind": "replace", "text": text, "truncated": false, "running": true }])
    };
    let mut client = Client::serve(move |method, _, earlier| match (method, earlier) {
        ("orchestration.subscribeCommandOutput", 0) => Answer::Stream(frame("one")),
        ("orchestration.subscribeCommandOutput", _) => Answer::Stream(frame("one two")),
        (_, 1) => Answer::HangUp,
        _ => Answer::Succeed(json!({})),
    });
    client.send(watch("item-1"));
    assert_eq!(client.wait(output), ("item-1".to_owned(), "one".to_owned()));
    client.send(watch("item-1"));

    client.send_message("which loses the connection");
    client.wait_ws_live();
    assert_eq!(client.wait(output), ("item-1".to_owned(), "one two".to_owned()));
    client.send(ClientCommand::UnwatchCommandOutput { item_id: "item-1".to_owned() });

    let watched = json!({ "threadId": "thr-1", "itemId": "item-1" });
    let deadline = Instant::now() + Duration::from_secs(8);
    while !client.rpcs().iter().any(|(m, _)| m == "Interrupt") && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let mut asked = client.rpcs();
    asked.retain(|(method, _)| !method.ends_with("dispatchCommand"));
    assert_eq!(
        asked,
        [
            ("orchestration.subscribeCommandOutput".to_owned(), watched.clone()),
            ("orchestration.subscribeCommandOutput".to_owned(), watched),
            ("Interrupt".to_owned(), Value::Null),
        ],
        "watching what is watched already asks for nothing"
    );
}

#[test]
fn what_an_item_lacks_loads_or_says_why_not() {
    let mut client = Client::serve(|method, payload, _| match payload["itemId"].as_str() {
        Some("gone") if method.ends_with("getTurnItem") => Answer::Succeed(json!({ "item": null })),
        Some("edit") => Answer::Succeed(json!({
            "item": { "type": "file_change", "status": "completed", "diffStr": "+a" },
        })),
        _ => Answer::fail_msg("No such command."),
    });
    let load = |item_id: &str| ClientCommand::LoadTurnItem {
        thread_id: "thr-1".to_owned(),
        item_id: item_id.to_owned(),
    };
    let result = |ev: &ClientEvent| match ev {
        ClientEvent::TurnItemLoaded { result, .. } => Some(result.clone()),
        _ => None,
    };
    client.send(load("gone"));
    assert_eq!(client.wait(result), Ok(None));
    client.send(load("edit"));
    assert_eq!(client.wait(result).unwrap().unwrap().diff.as_deref(), Some("+a"));

    client.send(watch("item-1"));
    let failure = client.wait(|ev| match ev {
        ClientEvent::CommandOutputFailed { item_id, error } => {
            Some((item_id.clone(), error.clone()))
        }
        _ => None,
    });
    assert_eq!(failure, ("item-1".to_owned(), "No such command.".to_owned()));

    client.disconnect();
    client.send(load("edit"));
    assert!(client.wait(result).is_err(), "nothing waits for an answer that can't come");
}

#[test]
fn stopping_goes_through_the_agent_and_force_stop_says_how_it_ended() {
    let mut client = Client::serve(|method, payload, _| {
        match (method.ends_with("forceStopThread"), payload["runId"].as_str()) {
            (true, Some("run-1")) => {
                Answer::Succeed(json!({ "outcome": "shared", "sharedWithThreadIds": ["b"] }))
            }
            (true, _) => Answer::fail_msg("A new turn started, so nothing was force stopped."),
            _ => Answer::Succeed(json!({})),
        }
    });
    let thread_id = || "thr-1".to_owned();
    client.send(ClientCommand::StopThread(thread_id()));
    client.send(ClientCommand::InterruptRun { thread_id: thread_id(), run_id: "run-1".to_owned() });
    let sent: Vec<Value> = client
        .wait_for_rpcs(2)
        .into_iter()
        .map(|(_, mut payload)| {
            payload.as_object_mut().unwrap().remove("commandId").expect("a commandId");
            payload
        })
        .collect();
    assert_eq!(
        sent,
        [
            json!({ "type": "thread.stop", "threadId": "thr-1" }),
            json!({
                "type": "run.interrupt", "threadId": "thr-1", "runId": "run-1", "holdQueue": true,
            }),
        ]
    );

    let mut force = |run_id: Option<&str>| {
        client.send(ClientCommand::ForceStopThread {
            thread_id: thread_id(),
            run_id: run_id.map(str::to_owned),
        });
        client.wait(|ev| match ev {
            ClientEvent::ForceStopFinished { result, .. } => Some(result.clone()),
            _ => None,
        })
    };
    assert_eq!(force(Some("run-1")), Ok(crate::protocol::ForceStopOutcome::Shared(1)));
    assert!(force(None).unwrap_err().contains("A new turn started"));
}

#[test]
fn a_thread_change_can_go_out_again_under_the_same_command() {
    let mut client = Client::serve(|_, payload, earlier| match (earlier, &payload["type"]) {
        (0, _) => Answer::HangUp,
        (_, kind) if kind == "thread.settle" => Answer::Succeed(json!({ "sequence": 1 })),
        _ => Answer::fail_msg("Thread thr-1 has no completed run to mark unread."),
    });
    let change = |command_id: &str, change: ThreadChange| ClientCommand::ChangeThread {
        command_id: command_id.to_owned(),
        thread_id: "thr-1".to_owned(),
        change,
    };
    let finished = |ev: &ClientEvent| match ev {
        ClientEvent::ThreadChangeFinished { command_id, result } => {
            Some((command_id.clone(), result.clone()))
        }
        _ => None,
    };
    client.send(change("cmd-1", ThreadChange::Settle));
    client.wait_ws_live();
    client.wait(|ev| matches!(ev, ClientEvent::ShellSynchronized).then_some(()));
    client.send(change("cmd-1", ThreadChange::Settle));
    assert_eq!(client.wait(finished), ("cmd-1".to_owned(), Ok(())));
    client.send(change("cmd-2", ThreadChange::MarkUnread));
    let (command_id, refused) = client.wait(finished);
    assert_eq!(command_id, "cmd-2");
    assert!(refused.unwrap_err().contains("no completed run"));

    let settle = json!({ "type": "thread.settle", "commandId": "cmd-1", "threadId": "thr-1" });
    let sent: Vec<Value> = client.rpcs().into_iter().map(|(_, payload)| payload).collect();
    assert_eq!(sent[..2], [settle.clone(), settle]);
}

#[test]
fn the_server_says_when_a_repository_or_a_pull_request_changes() {
    let local = |branch: &str| json!({ "isRepo": true, "refName": branch });
    let mut client = Client::serve(move |method, payload, earlier| match (method, earlier) {
        ("subscribeVcsStatus", _) if payload["cwd"] == "/refused" => Answer::fail_msg("Unknown RPC"),
        ("subscribeVcsStatus", 0) => Answer::Stream(json!([
            { "_tag": "snapshot", "local": local("main"), "remote": null },
            { "_tag": "remoteUpdated", "remote": { "aheadCount": 2, "refsRevision": 1 } },
        ])),
        ("subscribeVcsStatus", _) => {
            Answer::Stream(json!([{ "_tag": "snapshot", "local": local("topic"), "remote": null }]))
        }
        ("vcs.listRefs", _) => Answer::Succeed(json!({ "refs": [{ "name": "topic" }] })),
        (_, 1) => Answer::HangUp,
        _ => Answer::Succeed(json!({})),
    });
    let watch = |cwd: &str| ClientCommand::WatchRepo { cwd: Some(cwd.to_owned()) };
    let status = |ev: &ClientEvent| match ev {
        ClientEvent::VcsStatusLoaded { cwd, status } => {
            Some((cwd.clone(), status.ref_name.clone().unwrap_or_default(), status.ahead_count))
        }
        _ => None,
    };
    client.send(watch("/work"));
    assert_eq!(client.wait(status), ("/work".to_owned(), "main".to_owned(), 2), "both at once");
    client.send(watch("/work"));
    assert_eq!(client.wait(status).2, 2, "known already");

    client.send_message("which loses the connection");
    client.wait_ws_live();
    assert_eq!(client.wait(status), ("/work".to_owned(), "topic".to_owned(), 0));
    client.wait(|ev| matches!(ev, ClientEvent::VcsRefsLoaded { cwd, .. } if cwd == "/work").then_some(()));

    client.send(watch("/refused"));
    client.wait_for_rpcs(7);
    client.drain_remaining();
    let methods: Vec<String> = client.rpcs().into_iter().map(|(method, _)| method).collect();
    assert_eq!(methods.iter().filter(|m| *m == "subscribeVcsStatus").count(), 3);
    assert!(methods.iter().any(|m| m == "Interrupt"), "one repository at a time");
    let changes = client.passed.iter().filter(|ev| matches!(ev, ClientEvent::PullRequestsChanged(_)));
    assert_eq!(changes.count(), 1, "the server says its last one again on a new connection");
    let errors = client.passed.iter().filter(|ev| matches!(ev, ClientEvent::Error(_)));
    assert_eq!(errors.count(), 0, "an older server is no news");
}

#[test]
fn tier1_rpcs_round_trip_worktree_ahead_subagent_stop_move_guest_list_and_bg_refusal() {
    let mut client = Client::serve(|method, payload, _| match method {
        "vcs.createWorktree" => Answer::Silence,
        "threads.moveWorkspace" => Answer::Succeed(json!({
            "projectId": "proj-dest",
            "cwd": "/work/dest"
        })),
        "guestShare.list" => Answer::Succeed(json!({
            "shares": [{
                "threadId": "thr-1",
                "shareId": "share-9",
                "title": "Shared work",
                "guestName": "Sam"
            }]
        })),
        "orchestration.dispatchCommand" if payload["type"] != "subagent.stop" => Answer::Fail(json!({
            "code": "background_work_running",
            "message": "Background work is still running"
        })),
        _ => Answer::Succeed(json!({})),
    });

    // Duplicate CreateWorktreeAhead requests deduplicate while one is in flight.
    let ahead_cmd = || ClientCommand::CreateWorktreeAhead {
        cwd: "/work/repo".to_owned(),
        ref_name: "origin/main".to_owned(),
        start_from_origin: true,
    };
    client.send(ahead_cmd());
    client.send(ahead_cmd());

    // StopSubagent dispatches exact subagent.stop command payload.
    client.send(ClientCommand::StopSubagent {
        thread_id: "thr-parent".to_owned(),
        run_id: "run-1".to_owned(),
        subagent_id: "sub-1".to_owned(),
        best_effort: false,
    });

    // MoveThreadWorkspace round-trips threads.moveWorkspace.
    client.send(ClientCommand::MoveThreadWorkspace {
        thread_id: "thr-1".to_owned(),
        target: ThreadMoveTarget::Project("proj-dest".to_owned()),
        destination_label: "Dest".to_owned(),
    });
    let moved = client.wait(|ev| match ev {
        ClientEvent::ThreadWorkspaceMoved { thread_id, destination_label, result } => {
            Some((thread_id.clone(), destination_label.clone(), result.clone()))
        }
        _ => None,
    });
    assert_eq!(
        moved,
        ("thr-1".to_owned(), "Dest".to_owned(), Ok(("proj-dest".to_owned(), "/work/dest".to_owned())))
    );

    // ListGuestShares round-trips guestShare.list.
    client.send(ClientCommand::ListGuestShares);
    let shares = client.wait(|ev| match ev {
        ClientEvent::GuestSharesLoaded(Ok(list)) => Some(list.clone()),
        _ => None,
    });
    assert_eq!(shares.len(), 1);
    assert_eq!(shares[0].share_id, "share-9");
    assert_eq!(shares[0].guest_name.as_deref(), Some("Sam"));

    // A background_work_running RPC refusal emits BackgroundWorkRefusal for the thread.
    client.send(ClientCommand::SendMessage {
        thread_id: "thr-bg".to_owned(),
        message_id: "msg-bg".to_owned(),
        draft: Box::new(MessageDraft::text_only(ComposerKind::Main, "hello".to_owned())),
        model_selection: None,
        title_seed: None,
        dispatch_mode: None,
        target_run_id: None,
    });
    let refused_tid = client.wait(|ev| match ev {
        ClientEvent::BackgroundWorkRefusal { thread_id } => Some(thread_id.clone()),
        _ => None,
    });
    assert_eq!(refused_tid, "thr-bg");

    let rpcs = client.rpcs();
    assert_eq!(
        rpcs.iter().filter(|(m, _)| m == "vcs.createWorktree").count(),
        1,
        "in-flight CreateWorktreeAhead must deduplicate"
    );
    let ahead_payload = &rpcs.iter().find(|(m, _)| m == "vcs.createWorktree").unwrap().1;
    assert_eq!(ahead_payload["ahead"], json!(true));
    assert_eq!(ahead_payload["refName"], json!("origin/main"));

    let sub_stop = &rpcs
        .iter()
        .find(|(m, p)| m == "orchestration.dispatchCommand" && p["type"] == "subagent.stop")
        .expect("subagent.stop RPC")
        .1;
    assert_eq!(sub_stop["threadId"], json!("thr-parent"));
    assert_eq!(sub_stop["runId"], json!("run-1"));
    assert_eq!(sub_stop["subagentId"], json!("sub-1"));
}

#[test]
fn tier2_upstream_rpcs_round_trip() {
    let mut client = Client::serve(|method, payload, _| match method {
        "orchestration.getOlderSettledThreads" => Answer::Succeed(json!({
            "threads": [{
                "id": "thr-old-1",
                "projectId": "proj-1",
                "title": "Archived work",
                "createdAt": "2026-12-01T00:00:00Z",
                "updatedAt": "2026-12-01T00:00:00Z",
                "settledAt": "2026-12-02T00:00:00Z",
                "modelSelection": { "provider": "codex", "model": "gpt-5.4" }
            }]
        })),
        "orchestration.searchThread" => Answer::Succeed(json!({
            "complete": true,
            "snapshotSequence": 5,
            "totalMatches": 2,
            "activeIndex": 0,
            "match": {
                "entryId": "entry-9",
                "runId": null,
                "occurrence": 0
            }
        })),
        "threadHandoff.options" => Answer::Succeed(json!({
            "options": [{
                "environmentId": "env-2",
                "label": "Remote",
                "projectId": "proj-r",
                "reason": null
            }],
            "scratch": false
        })),
        "threadHandoff.start" => Answer::Succeed(json!({
            "state": "pending",
            "handoffId": "ho-1",
            "environmentId": "env-2",
            "label": "Remote",
            "projectId": "proj-r"
        })),
        "server.updateSettings" => Answer::Succeed(json!({
            "fastWorktreeCheckout": true,
            "reviewGuidesEnabled": true
        })),
        "server.updateProvider" => Answer::Succeed(json!({ "providers": [] })),
        "provider.auth.start" => Answer::Succeed(json!({
            "instanceId": "codex",
            "phase": "waiting",
            "flowId": "flow-1",
            "authorizationUrl": null,
            "expiresAt": null,
            "message": "Check browser"
        })),
        "server.getNpmRelease" => Answer::Succeed(json!({
            "version": "0.5.0",
            "databaseMigration": 12
        })),
        "server.updateServer" => Answer::Succeed(json!({
            "targetVersion": "0.5.0",
            "method": "npm"
        })),
        "server.runStorageCleanup" => Answer::Succeed(json!({
            "trigger": "manual",
            "startedAt": "2026-12-27T00:00:00Z",
            "finishedAt": "2026-12-27T00:00:01Z",
            "entries": [],
            "counts": { "removed": 3, "kept": 1, "failed": 0 },
            "omittedCount": 0,
            "bytesFreed": 4096
        })),
        "tools.list" => Answer::Succeed(json!({
            "mcpServers": [{
                "name": "linear",
                "summary": "https://mcp.linear.app",
                "definedBy": "settings",
                "settingsEnabled": true,
                "enabled": false
            }],
            "skills": []
        })),
        "pullRequests.filesViewed" => Answer::Succeed(json!({
            "files": [{ "path": "src/main.rs", "state": "viewed" }],
            "truncated": false
        })),
        "pullRequests.reviewGuide" | "pullRequests.generateReviewGuide" => Answer::Succeed(json!({
            "guide": {
                "headSha": "deadbeef",
                "generatedAt": "2026-12-27T00:00:00Z",
                "stops": []
            },
            "run": null,
            "currentHeadSha": "deadbeef"
        })),
        "pullRequests.artifacts" => Answer::Succeed(json!({
            "items": [{
                "number": 1,
                "name": "test-log",
                "author": "ci",
                "commitSha": "deadbeef",
                "markdown": "All passed"
            }],
            "hasNextPage": false
        })),
        "issues.linkedThreads" => Answer::Succeed(json!({
            "threads": [{
                "id": "thr-linked",
                "projectId": "proj-1",
                "title": "Fix bug",
                "archivedAt": null,
                "settled": false
            }]
        })),
        "orchestration.dispatchCommand" => {
            assert!(matches!(
                payload["type"].as_str(),
                Some("thread.tool-overrides.set" | "thread.issue.link" | "thread.issue.unlink")
            ));
            Answer::Succeed(json!({}))
        }
        _ => Answer::Succeed(json!({})),
    });

    // Pillar 1: Older settled + server Find in Thread
    client.send(ClientCommand::LoadOlderSettledThreads {
        before_settled_at: "2026-12-10T00:00:00Z".to_owned(),
        before_thread_id: None,
        project_ids: None,
        limit: 10,
    });
    let (older, exhausted) = client.wait(|ev| match ev {
        ClientEvent::OlderSettledThreadsLoaded { threads, exhausted } => {
            Some((threads.len(), *exhausted))
        }
        _ => None,
    });
    assert_eq!((older, exhausted), (1, true));

    client.send(ClientCommand::SearchThread {
        request_id: 7,
        thread_id: "thr-1".to_owned(),
        query: "needle".to_owned(),
        index: Some(0),
        offset: None,
        dark: true,
    });
    let found_total = client.wait(|ev| match ev {
        ClientEvent::ThreadInFindResult { request_id: 7, result: Ok(r), .. } => Some(r.total_matches),
        _ => None,
    });
    assert_eq!(found_total, 2);

    // Pillar 2: Handoff options/start/cancel/adopt
    client.send(ClientCommand::LoadThreadHandoffOptions { thread_id: "thr-1".to_owned() });
    let opts = client.wait(|ev| match ev {
        ClientEvent::ThreadHandoffOptionsLoaded { result: Ok(r), .. } => Some(r.options.len()),
        _ => None,
    });
    assert_eq!(opts, 1);

    client.send(ClientCommand::StartThreadHandoff {
        thread_id: "thr-1".to_owned(),
        environment_id: "env-2".to_owned(),
        project_id: Some("proj-r".to_owned()),
        turn_item_id: None,
    });
    let ho_status = client.wait(|ev| match ev {
        ClientEvent::ThreadHandoffStarted { result: Ok(h), .. } => h.state.clone(),
        _ => None,
    });
    assert_eq!(ho_status, "pending");

    client.send(ClientCommand::CancelThreadHandoff {
        thread_id: "thr-1".to_owned(),
        handoff_id: Some("ho-1".to_owned()),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ThreadHandoffCancelled { result: Ok(()), .. }).then_some(()));

    client.send(ClientCommand::AdoptThreadHandoff { thread_id: "thr-1".to_owned() });
    client.wait(|ev| matches!(ev, ClientEvent::ThreadHandoffAdopted { result: Ok(()), .. }).then_some(()));

    // Pillar 3: Settings, provider update/auth, server update, storage cleanup, DB reclaim, tools
    client.send(ClientCommand::UpdateServerSettings {
        patch: Box::new(json!({ "fastWorktreeCheckout": true })),
        notice: Some("Saved".to_owned()),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ServerSettingsUpdated { result: Ok(_) }).then_some(()));

    client.send(ClientCommand::UpdateProvider {
        provider: "codex".to_owned(),
        instance_id: "codex".to_owned(),
        target_version: Some("1.2.0".to_owned()),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ProviderUpdateFinished { result: Ok(_), .. }).then_some(()));

    client.send(ClientCommand::ProviderAuthStart { instance_id: "codex".to_owned() });
    let phase = client.wait(|ev| match ev {
        ClientEvent::ProviderAuthStateLoaded { result: Ok(st), .. } => Some(st.phase.clone()),
        _ => None,
    });
    assert_eq!(phase, "waiting");

    client.send(ClientCommand::CheckServerRelease { spec: "latest".to_owned() });
    let ver = client.wait(|ev| match ev {
        ClientEvent::ServerReleaseChecked { result: Ok(Some(r)), .. } => Some(r.version.clone()),
        _ => None,
    });
    assert_eq!(ver, "0.5.0");

    client.send(ClientCommand::UpdateServer {
        target_version: "0.5.0".to_owned(),
        target_database_migration: Some(12),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ServerSelfUpdateStarted { result: Ok(_) }).then_some(()));

    client.send(ClientCommand::RunStorageCleanup);
    let freed = client.wait(|ev| match ev {
        ClientEvent::StorageCleanupFinished(Ok(r)) => Some(r.bytes_freed),
        _ => None,
    });
    assert_eq!(freed, 4096);

    client.send(ClientCommand::ReclaimDatabaseSpace);
    client.wait(|ev| matches!(ev, ClientEvent::DatabaseSpaceReclaimed(Ok(()))).then_some(()));

    client.send(ClientCommand::LoadAgentTools { thread_id: "thr-1".to_owned() });
    let mcp_count = client.wait(|ev| match ev {
        ClientEvent::AgentToolsLoaded { result: Ok(l), .. } => Some(l.mcp_servers.len()),
        _ => None,
    });
    assert_eq!(mcp_count, 1);

    let mut mcp_ovr = std::collections::BTreeMap::new();
    mcp_ovr.insert("linear".to_owned(), false);
    client.send(ClientCommand::SetThreadToolOverrides {
        thread_id: "thr-1".to_owned(),
        mcp_servers: mcp_ovr,
        skills: std::collections::BTreeMap::new(),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ThreadToolOverridesUpdated { result: Ok(()), .. }).then_some(()));

    // Pillar 4: PR viewed files, comment, review guide, artifacts
    client.send(ClientCommand::LoadPullRequestFilesViewed {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 9,
        head_generation: 1,
    });
    let viewed = client.wait(|ev| match ev {
        ClientEvent::PullRequestFilesViewedLoaded { result: Ok(r), .. } => Some(r.files.len()),
        _ => None,
    });
    assert_eq!(viewed, 1);

    client.send(ClientCommand::SetPullRequestFilesViewed {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 9,
        head_generation: 1,
        files: vec![("src/main.rs".to_owned(), true)],
    });
    client.wait(|ev| {
        matches!(ev, ClientEvent::PullRequestFilesViewedSaved { result: Ok(()), .. }).then_some(())
    });

    client.send(ClientCommand::CommentOnPullRequest {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 9,
        body: "LGTM".to_owned(),
    });
    client.wait(|ev| matches!(ev, ClientEvent::PullRequestActionDone { .. }).then_some(()));

    client.send(ClientCommand::GeneratePullRequestReviewGuide {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 9,
        head_generation: 1,
    });
    let guide_sha = client.wait(|ev| match ev {
        ClientEvent::PullRequestReviewGuideLoaded { result: Ok(r), .. } => {
            r.guide.as_ref().map(|g| g.head_sha.clone())
        }
        _ => None,
    });
    assert_eq!(guide_sha, "deadbeef");

    client.send(ClientCommand::LoadPullRequestArtifacts {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 9,
        page: 1,
        head_sha: Some("deadbeef".to_owned()),
        head_generation: 1,
    });
    let art_count = client.wait(|ev| match ev {
        ClientEvent::PullRequestArtifactsLoaded { result: Ok(a), .. } => Some(a.items.len()),
        _ => None,
    });
    assert_eq!(art_count, 1);

    // Pillar 5: Issue comment, state, linked threads, thread.issue.link/unlink
    client.send(ClientCommand::CommentOnIssue(Box::new(IssueCommentCommand {
        key: "k1".to_owned(),
        project_id: "proj-1".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        issue_key: "77".to_owned(),
        body: "Working on it".to_owned(),
    })));
    client.wait(|ev| matches!(ev, ClientEvent::IssueActionDone { .. }).then_some(()));

    client.send(ClientCommand::SetIssueState(Box::new(IssueSetStateCommand {
        key: "k1".to_owned(),
        project_id: "proj-1".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        issue_key: "77".to_owned(),
        state: "closed".to_owned(),
    })));
    client.wait(|ev| matches!(ev, ClientEvent::IssueActionDone { .. }).then_some(()));

    client.send(ClientCommand::LoadIssueLinkedThreads {
        key: "k1".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        issue_key: "77".to_owned(),
    });
    let linked_count = client.wait(|ev| match ev {
        ClientEvent::IssueLinkedThreadsLoaded { result: Ok(t), .. } => Some(t.len()),
        _ => None,
    });
    assert_eq!(linked_count, 1);

    client.send(ClientCommand::LinkThreadIssue(Box::new(ThreadIssueLinkCommand {
        thread_id: "thr-1".to_owned(),
        project_id: "proj-1".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        issue_key: "77".to_owned(),
        url: "https://github.com/acme/r3/issues/77".to_owned(),
        display_key: "#77".to_owned(),
        title: "Bug".to_owned(),
        source: "manual".to_owned(),
    })));
    client.wait(|ev| matches!(ev, ClientEvent::ThreadIssueLinkFinished { linked: true, result: Ok(()), .. }).then_some(()));

    client.send(ClientCommand::UnlinkThreadIssue {
        thread_id: "thr-1".to_owned(),
        tracker: "github".to_owned(),
        host: "github.com".to_owned(),
        scope: "acme/r3".to_owned(),
        issue_key: "77".to_owned(),
    });
    client.wait(|ev| matches!(ev, ClientEvent::ThreadIssueLinkFinished { linked: false, result: Ok(()), .. }).then_some(()));
}

#[test]
fn tier3_upstream_rpcs_round_trip() {
    let mut client = Client::serve(|method, payload, _| match method {
        "scheduledTasks.upsert" => {
            assert_eq!(payload["schedule"]["type"], "once");
            assert_eq!(payload["threadMode"], "continue");
            assert_eq!(payload["sendMode"], "auto");
            assert_eq!(payload["gateScript"], "test -f READY");
            assert_eq!(payload["unbindThread"], true);
            Answer::Succeed(json!({ "task": { "id": "task-1", "title": "Once" } }))
        }
        "scheduledTasks.rotateWebhookToken" => {
            assert_eq!(payload["id"], "task-1");
            Answer::Succeed(json!({
                "task": {
                    "id": "task-1",
                    "title": "Hook",
                    "schedule": { "type": "webhook", "signature": null },
                    "webhook": {
                        "path": "/api/webhooks/rotated",
                        "url": "https://host/api/webhooks/rotated",
                        "hasSecret": true
                    }
                }
            }))
        }
        "scheduledTasks.listWebhookDeliveries" => {
            assert_eq!(payload["id"], "task-1");
            assert_eq!(payload["acceptAnyOutcome"], true);
            Answer::Succeed(json!({
                "deliveries": [{
                    "id": "dlv-9",
                    "taskId": "task-1",
                    "receivedAt": "2026-12-27T12:00:00Z",
                    "method": "POST",
                    "contentType": "application/json",
                    "bodyBytes": 16,
                    "outcome": "accepted",
                    "signatureVerified": true,
                    "missingFields": [],
                    "error": null
                }]
            }))
        }
        "scheduledTasks.getWebhookDelivery" => {
            assert_eq!(payload["id"], "task-1");
            assert_eq!(payload["deliveryId"], "dlv-9");
            assert_eq!(payload["acceptAnyOutcome"], true);
            Answer::Succeed(json!({
                "delivery": {
                    "id": "dlv-9",
                    "taskId": "task-1",
                    "receivedAt": "2026-12-27T12:00:00Z",
                    "method": "POST",
                    "contentType": "application/json",
                    "bodyBytes": 16,
                    "outcome": "accepted",
                    "signatureVerified": true,
                    "missingFields": [],
                    "error": null,
                    "query": "v=1",
                    "headers": { "x-test": "ok" },
                    "body": "{\"ok\":true}",
                    "bodyTruncated": false,
                    "renderedPrompt": "Run hook"
                }
            }))
        }
        "workflows.getDefinition" => Answer::Succeed(json!({
            "directory": "/srv/workflows",
            "single": false,
            "files": [{
                "name": "ci.ts",
                "source": "export default {};",
                "workflows": ["ci@1"],
                "problems": []
            }],
            "problems": [],
            "revision": 7,
            "problem": null
        })),
        "workflows.saveDefinition" => {
            assert_eq!(payload["name"], "ci.ts");
            assert_eq!(payload["source"], "export default { v: 2 };");
            Answer::Succeed(json!({ "changed": true, "problems": [] }))
        }
        "workflows.deleteDefinition" => {
            assert_eq!(payload["name"], "ci.ts");
            Answer::Succeed(json!({ "changed": true, "problems": [] }))
        }
        "orchestration.subscribePromptSuggestion" => {
            assert_eq!(payload["threadId"], "thr-ps");
            Answer::Stream(json!([
                { "runId": "run-1", "text": "Summarize the diff" },
                null,
            ]))
        }
        "server.getWrappedHistory" => Answer::Succeed(json!({
            "threads": ["t1"],
            "models": [{ "name": "claude-opus-5-6", "family": "claude" }],
            "prompts": [{ "t": 0, "at": 1796083200000u64, "f": "claude", "m": 0 }],
            "settled": [[0, 1796083260000u64]],
            "turns": [[0, 1796083200000u64, 1796083260000u64]],
            "tasks": [],
            "spend": { "since": 1796083200000u64, "items": [{ "t": 0, "m": 0, "usd": 3.5 }] }
        })),
        "server.getHostResources" => Answer::Succeed(json!({
            "sampledAt": 1796083265000u64,
            "cpuUtilization": 0.62,
            "cpuCount": 12,
            "availableMemoryBytes": 8_589_934_592u64,
            "totalMemoryBytes": 34_359_738_368u64,
            "diskFreeBytes": 53_687_091_200u64,
            "diskTotalBytes": 536_870_912_000u64,
            "disks": [{
                "mount": "/",
                "label": "Macintosh HD",
                "freeBytes": 53_687_091_200u64,
                "totalBytes": 536_870_912_000u64,
                "isT3Storage": true
            }]
        })),
        other => panic!("unexpected RPC {other}"),
    });

    // 1. Scheduled task upsert + webhook token rotation + deliveries
    client.send(ClientCommand::SaveScheduledTask(Box::new(ScheduledTaskInput {
        id: Some("task-1".to_owned()),
        title: "Once".to_owned(),
        prompt: "Check".to_owned(),
        enabled: true,
        schedule: json!({ "type": "once", "runAt": "2026-12-31T09:00:00Z" }),
        project_id: "proj-1".to_owned(),
        workspace_strategy: json!({ "type": "root" }),
        model_selection: ModelSelection::new("claude", "claude-opus-5-6"),
        runtime_mode: "auto".to_owned(),
        interaction_mode: "default".to_owned(),
        thread_mode: Some("continue".to_owned()),
        send_mode: Some("auto".to_owned()),
        gate_script: Some(Some("test -f READY".to_owned())),
        unbind_thread: true,
    })));
    client.wait(|ev| matches!(ev, ClientEvent::ScheduledTaskSaved(Ok(()))).then_some(()));

    client.send(ClientCommand::RotateScheduledTaskWebhookToken("task-1".to_owned()));
    let rotated_url = client.wait(|ev| match ev {
        ClientEvent::ScheduledTaskWebhookTokenRotated { id, result: Ok(task) } if id == "task-1" => {
            task.webhook.as_ref().and_then(|w| w.url.clone())
        }
        _ => None,
    });
    assert_eq!(rotated_url, "https://host/api/webhooks/rotated");

    client.send(ClientCommand::ListScheduledTaskWebhookDeliveries("task-1".to_owned()));
    let dlv_len = client.wait(|ev| match ev {
        ClientEvent::ScheduledTaskWebhookDeliveriesLoaded { id, result: Ok(list) } if id == "task-1" => {
            Some(list.len())
        }
        _ => None,
    });
    assert_eq!(dlv_len, 1);

    client.send(ClientCommand::GetScheduledTaskWebhookDelivery {
        id: "task-1".to_owned(),
        delivery_id: "dlv-9".to_owned(),
    });
    let rendered = client.wait(|ev| match ev {
        ClientEvent::ScheduledTaskWebhookDeliveryLoaded { id, delivery_id, result: Ok(d) }
            if id == "task-1" && delivery_id == "dlv-9" =>
        {
            d.rendered_prompt.clone()
        }
        _ => None,
    });
    assert_eq!(rendered, "Run hook");

    // 2. Workflow definitions get / save / delete
    client.send(ClientCommand::LoadWorkflowDefinitions);
    let rev = client.wait(|ev| match ev {
        ClientEvent::WorkflowDefinitionsLoaded(Ok(defs)) => Some(defs.revision),
        _ => None,
    });
    assert_eq!(rev, 7);

    client.send(ClientCommand::SaveWorkflowDefinition {
        name: "ci.ts".to_owned(),
        source: "export default { v: 2 };".to_owned(),
    });
    client.wait(|ev| {
        matches!(ev, ClientEvent::WorkflowDefinitionSaved { name, result: Ok(r) } if name == "ci.ts" && r.changed)
            .then_some(())
    });

    client.send(ClientCommand::DeleteWorkflowDefinition {
        name: "ci.ts".to_owned(),
    });
    client.wait(|ev| {
        matches!(ev, ClientEvent::WorkflowDefinitionDeleted { name, result: Ok(r) } if name == "ci.ts" && r.changed)
            .then_some(())
    });

    // 3. Prompt suggestion stream (value then null clear)
    client.send(ClientCommand::SubscribePromptSuggestion {
        thread_id: Some("thr-ps".to_owned()),
    });
    let suggested = client.wait(|ev| match ev {
        ClientEvent::PromptSuggestionUpdated { thread_id, suggestion: Some(s) } if thread_id == "thr-ps" => {
            Some(s.text.clone())
        }
        _ => None,
    });
    assert_eq!(suggested, "Summarize the diff");
    client.wait(|ev| {
        matches!(ev, ClientEvent::PromptSuggestionUpdated { thread_id, suggestion: None } if thread_id == "thr-ps")
            .then_some(())
    });

    // 4. Wrapped history
    client.send(ClientCommand::LoadWrappedHistory);
    let wrapped_prompts = client.wait(|ev| match ev {
        ClientEvent::WrappedHistoryLoaded(Ok(h)) => Some(h.prompts.len()),
        _ => None,
    });
    assert_eq!(wrapped_prompts, 1);

    // 5. Live host resources (`server.getHostResources`)
    client.send(ClientCommand::GetHostResources);
    let resources = client.wait(|ev| match ev {
        ClientEvent::HostResourcesLoaded(Some(snap)) => Some((**snap).clone()),
        _ => None,
    });
    assert_eq!(resources.cpu_count, 12);
    assert_eq!(resources.cpu_utilization, Some(0.62));
    assert_eq!(resources.disks.as_ref().map(Vec::len), Some(1));
}

#[test]
fn pull_request_summary_disables_stale_cache_and_preserves_host_identity_key() {
    let seen_payloads = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_for_srv = Arc::clone(&seen_payloads);
    let mut client = Client::serve(move |tag, payload, _| {
        if tag == "pullRequests.summary" {
            seen_for_srv.lock().unwrap().push(payload.clone());
            let number = payload["number"].as_u64().unwrap_or(0);
            let repo = payload["repository"].as_str().unwrap_or("").to_owned();
            let host = payload["host"].as_str().unwrap_or("github.com").to_owned();
            return Answer::Succeed(json!({
                "provider": "github",
                "projectId": payload["projectId"],
                "host": host,
                "repository": repo,
                "number": number,
                "title": format!("PR #{number}"),
                "url": format!("https://{host}/{repo}/pull/{number}"),
                "state": "merged",
                "headBranch": "feat",
                "baseBranch": "main",
                "updatedAt": "2026-12-30T12:00:00Z"
            }));
        }
        Answer::Succeed(json!({}))
    });

    client.send(ClientCommand::LoadPullRequestSummary {
        project_id: "proj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/orders-api".to_owned(),
        number: 229,
    });
    let (key_gh, state_gh) = client.wait(|ev| match ev {
        ClientEvent::PullRequestSummaryLoaded { key, summary } if summary.number == 229 => {
            Some((key.clone(), summary.state.clone()))
        }
        _ => None,
    });
    assert_eq!(key_gh, "acme/orders-api#229");
    assert_eq!(state_gh, "merged");

    client.send(ClientCommand::LoadPullRequestSummary {
        project_id: "proj-1".to_owned(),
        host: Some("GHE.CORP.COM".to_owned()),
        repository: "acme/orders-api".to_owned(),
        number: 230,
    });
    let key_ghe = client.wait(|ev| match ev {
        ClientEvent::PullRequestSummaryLoaded { key, summary } if summary.number == 230 => {
            Some(key.clone())
        }
        _ => None,
    });
    assert_eq!(key_ghe, "ghe.corp.com/acme/orders-api#230");

    let payloads = seen_payloads.lock().unwrap();
    assert_eq!(payloads.len(), 2);
    for p in payloads.iter() {
        assert_eq!(
            p["allowStale"],
            Value::Bool(false),
            "pullRequests.summary must send allowStale: false to avoid forever-stale lastGoodSummary: {p}"
        );
    }
}

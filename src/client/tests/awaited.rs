#![forbid(unsafe_code)]

//! Whatever the app shows as under way ends, also when its server refuses, hangs up or is left.

use super::delivery::{Answer, Client};
use super::*;
use crate::protocol::{MergeOutcome, ModelSelection, UsageWindowBounds};

const KEY: &str = "acme/shop#7";

fn merge() -> ClientCommand {
    ClientCommand::RunPullRequestAction {
        project_id: "proj".to_owned(),
        host: None,
        repository: "acme/shop".to_owned(),
        number: 7,
        action: "merge".to_owned(),
        merge_method: Some("squash".to_owned()),
        expected_head_sha: None,
        stack_number: None,
        expected_stack_heads: None,
    }
}

fn answer(reason: Option<&str>) -> ClientCommand {
    ClientCommand::AnswerWorkflowQuestion {
        run_id: "run-1".to_owned(),
        name: "deploy".to_owned(),
        choice: "Reject".to_owned(),
        reason: reason.map(str::to_owned),
    }
}

fn new_task() -> ClientCommand {
    let mut input = task(None);
    input.enabled = true;
    input.schedule = json!({ "type": "interval", "everyMs": 90 * 60_000 });
    ClientCommand::SaveScheduledTask(Box::new(input))
}

fn task(id: Option<&str>) -> ScheduledTaskInput {
    ScheduledTaskInput {
        id: id.map(str::to_owned),
        title: "Lint".to_owned(),
        prompt: "Run the linter".to_owned(),
        enabled: false,
        schedule: json!({ "type": "fixed_time", "timeOfDay": "09:05", "weekdays": [1, 3] }),
        project_id: "proj".to_owned(),
        workspace_strategy: json!({ "type": "worktree", "baseRef": "main" }),
        model_selection: ModelSelection::new("codex", "gpt-6"),
        runtime_mode: "approval-required".to_owned(),
        interaction_mode: "default".to_owned(),
        thread_mode: None,
        send_mode: None,
        gate_script: None,
        unbind_thread: false,
    }
}

fn load_detail(fresh: bool) -> ClientCommand {
    ClientCommand::LoadPullRequestDetail {
        project_id: "proj".to_owned(),
        host: None,
        repository: "acme/shop".to_owned(),
        number: 7,
        include_activity: true,
        fresh,
    }
}

fn load_usage() -> ClientCommand {
    ClientCommand::LoadUsageSummary {
        bounds: Box::new(UsageWindowBounds::default()),
        await_refresh: false,
        recap_id: None,
    }
}

fn load_lists() -> [ClientCommand; 2] {
    let state = "open".to_owned();
    [
        ClientCommand::LoadPullRequests {
            state: state.clone(),
            project_id: None,
            project_ids: Vec::new(),
            limit: 99,
            cursors: std::collections::HashMap::new(),
            page: 0,
            merge: true,
            refresh_epoch: 4,
        },
        ClientCommand::LoadIssues {
            state,
            project_id: None,
            exclude_project_ids: Vec::new(),
            limit: 99,
            merge: true,
            refresh_epoch: 5,
        },
    ]
}

fn action_failure(client: &mut Client) -> String {
    client.wait(|ev| match ev {
        ClientEvent::PullRequestActionFailed { key, error } if key == KEY => Some(error.clone()),
        _ => None,
    })
}

fn merge_failure(client: &mut Client) -> String {
    client.send(merge());
    action_failure(client)
}

#[test]
fn a_merge_that_loses_its_connection_ends_unconfirmed_and_is_not_repeated() {
    let mut client = Client::serve(|_, _, _| Answer::HangUp);
    let error = merge_failure(&mut client);
    assert!(error.contains("before the server confirmed"), "it may have merged: {error}");
    client.wait_ws_live();
    assert_eq!(client.wait_for_rpcs(2).len(), 1, "a second merge is up to the user");
}

#[test]
fn a_merge_ends_when_its_server_refuses_it_or_is_left() {
    let mut client = Client::serve(|_, _, _| Answer::fail_msg("Checks are red"));
    assert!(merge_failure(&mut client).contains("Checks are red"));

    let mut client = Client::serve(|_, _, _| Answer::Silence);
    client.send(merge());
    client.wait_for_rpcs(1);
    client.disconnect();
    assert!(action_failure(&mut client).contains("before the server confirmed"));

    let error = merge_failure(&mut client);
    assert!(error.contains("nothing was changed"), "it never left: {error}");
}

#[test]
fn what_a_merge_did_comes_from_the_pull_request_it_returns() {
    let answers = [
        (json!({ "state": "merged" }), MergeOutcome::Merged),
        (json!({ "state": "open", "autoMergeEnabled": true }), MergeOutcome::AutoMerge),
        (
            json!({ "state": "open", "mergeQueue": { "state": "queued", "position": 2 } }),
            MergeOutcome::Queued(Some(2)),
        ),
        (Value::Null, MergeOutcome::Requested),
    ];
    let served = answers.clone();
    let mut client = Client::serve(move |_, _, earlier| Answer::Succeed(served[earlier].0.clone()));
    for (_, expected) in answers {
        client.send(merge());
        let (outcome, message) = client.wait(|ev| match ev {
            ClientEvent::PullRequestActionDone { merge, message, .. } => {
                Some((*merge, message.clone()))
            }
            _ => None,
        });
        assert_eq!(message, expected.notice(7));
        assert_eq!(outcome, Some(expected));
    }
}

#[test]
fn only_a_refresh_skips_the_servers_cache() {
    let client = Client::serve(|_, _, _| Answer::Silence);
    client.send(load_detail(false));
    client.send(load_detail(true));
    let sent = client.wait_for_rpcs(4);
    let allowed = |method: &str| {
        sent.iter()
            .filter(|(m, _)| m == method)
            .map(|(_, payload)| payload["allowStale"].as_bool())
            .collect::<Vec<_>>()
    };
    assert_eq!(allowed("pullRequests.detail"), [Some(true), Some(false)]);
    assert_eq!(allowed("pullRequests.activity"), [Some(true), Some(false)]);
}

#[test]
fn loads_that_lose_their_connection_end() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        4 => Answer::HangUp,
        _ => Answer::Silence,
    });
    for load in load_lists() {
        client.send(load);
    }
    client.send(load_detail(false));
    client.wait_for_rpcs(4);
    client.send(load_usage());
    let mut ended = [false; 5];
    while ended.contains(&false) {
        let which = client.wait(|ev| match ev {
            ClientEvent::PullRequestsFailed { refresh_epoch: 4, .. } => Some(0),
            ClientEvent::IssuesFailed { refresh_epoch: 5, .. } => Some(1),
            ClientEvent::PullRequestDetailFailed { key, .. } if key == KEY => Some(2),
            ClientEvent::PullRequestActivityFailed { key, .. } if key == KEY => Some(3),
            ClientEvent::UsageSummaryFailed { .. } => Some(4),
            _ => None,
        });
        ended[which] = true;
    }
}

fn load_issue(host: &str, fresh: bool) -> ClientCommand {
    ClientCommand::LoadIssueDetail {
        key: "proj|github|github.com|acme/shop|7".to_owned(),
        generation: 1,
        project_id: "proj".to_owned(),
        tracker: "github".to_owned(),
        host: host.to_owned(),
        scope: "acme/shop".to_owned(),
        issue_key: "7".to_owned(),
        fresh,
    }
}

#[test]
fn an_issue_loads_in_full_or_ends_with_its_connection() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Succeed(json!({
            "projectId": "proj",
            "projectTitle": "Shop",
            "tracker": "github",
            "scope": "acme/shop",
            "key": "7",
            "displayKey": "#7",
            "title": "The cart empties itself",
            "url": "https://github.com/acme/shop/issues/7",
            "state": { "category": "open", "name": "Open" },
            "author": { "login": "octocat" },
            "assignees": [{ "login": "hubot", "name": "Hubot" }],
            "labels": [{ "name": "bug" }],
            "commentCount": 1,
            "createdAt": "2026-12-20T09:00:00.000Z",
            "updatedAt": "2026-12-21T09:00:00.000Z",
            "closedAt": null,
            "body": "It **does**.",
            "comments": [{
                "id": "c1",
                "author": null,
                "body": "Seen it.",
                "createdAt": "2026-12-21T09:00:00.000Z"
            }],
            "linkedPullRequests": [{
                "repository": "acme/shop",
                "number": 12,
                "title": "Keep the cart",
                "url": "https://github.com/acme/shop/pull/12",
                "state": "open"
            }]
        })),
        1 => Answer::Fail(json!({ "message": "The tracker is down" })),
        _ => Answer::HangUp,
    });
    client.send(load_issue("", false));
    let detail = client.wait(|ev| match ev {
        ClientEvent::IssueDetailLoaded { key, detail, .. } => {
            assert_eq!(key, "proj|github|github.com|acme/shop|7");
            Some(detail.clone())
        }
        _ => None,
    });
    assert_eq!((detail.summary.title.as_str(), detail.body.as_str()), ("The cart empties itself", "It **does**."));
    assert_eq!((detail.assignees.len(), detail.comments.len()), (1, 1));
    assert_eq!(detail.linked_pull_requests[0].number, 12);
    assert!(!detail.comments_unavailable);

    let mut errors = Vec::new();
    for _ in 0..2 {
        client.send(load_issue("github.com", true));
        errors.push(client.wait(|ev| match ev {
            ClientEvent::IssueDetailFailed { error, .. } => Some(error.clone()),
            _ => None,
        }));
    }
    assert!(errors[0].contains("The tracker is down"), "{errors:?}");
    assert!(errors[1].contains("before the issue loaded"), "{errors:?}");

    let sent = client.rpcs();
    assert!(sent.iter().take(3).all(|(method, _)| method == "issues.detail"), "{sent:?}");
    assert_eq!(
        sent[0].1,
        json!({ "projectId": "proj", "tracker": "github", "scope": "acme/shop", "key": "7" }),
        "no host rather than an empty one, which the server refuses"
    );
    assert_eq!((&sent[1].1["host"], &sent[1].1["refresh"]), (&json!("github.com"), &json!(true)));
}

#[test]
fn usage_the_server_refuses_ends_with_its_reason() {
    let mut client = Client::serve(|_, _, _| Answer::fail_msg("No sessions folder"));
    client.send(load_usage());
    let error = client.wait(|ev| match ev {
        ClientEvent::UsageSummaryFailed { bounds, error } => {
            assert_eq!(bounds.as_ref(), &UsageWindowBounds::default());
            Some(error.clone())
        }
        _ => None,
    });
    assert!(error.contains("No sessions folder"), "{error}");
}

#[test]
fn an_answer_carries_its_reason_and_hears_how_it_went() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Succeed(Value::Null),
        1 => Answer::fail_msg("Already answered"),
        _ => Answer::HangUp,
    });
    let mut results = Vec::new();
    for reason in [Some("Too risky"), None, None] {
        client.send(answer(reason));
        results.push(client.wait(|ev| match ev {
            ClientEvent::WorkflowQuestionAnswered { run_id, name, result } => {
                assert_eq!((run_id.as_str(), name.as_str()), ("run-1", "deploy"));
                Some(result.clone())
            }
            _ => None,
        }));
    }
    assert_eq!(results[0], Ok(()));
    assert!(results[1].as_ref().is_err_and(|e| e.contains("Already answered")));
    assert!(results[2].as_ref().is_err_and(|e| e.contains("before the server confirmed")));

    let sent = client.rpcs();
    assert_eq!(sent[0].1["reason"], "Too risky");
    assert_eq!(sent[0].1["choice"], "Reject");
    assert!(sent[1].1.get("reason").is_none(), "no field where there is no reason");
}

#[test]
fn a_new_task_hears_how_it_went() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::fail_msg("The model is gone"),
        _ => Answer::HangUp,
    });
    let result = |client: &mut Client| {
        client.send(new_task());
        client.wait(|ev| match ev {
            ClientEvent::ScheduledTaskSaved(result) => Some(result.clone()),
            _ => None,
        })
    };
    assert!(result(&mut client).is_err_and(|e| e.contains("The model is gone")));
    assert!(result(&mut client).is_err_and(|e| e.contains("Check the list")));
    let sent = client.rpcs();
    assert!(sent[0].1.to_string().contains("5400000"), "90 minutes: {}", sent[0].1);
    assert!(sent[0].1.get("id").is_none() && sent[0].1.get("requireExisting").is_none(), "{}", sent[0].1);
}

#[test]
fn a_changed_task_names_the_one_it_changes_and_makes_no_other() {
    let mut client = Client::serve(|_, _, _| Answer::Succeed(Value::Null));
    client.send(ClientCommand::SaveScheduledTask(Box::new(task(Some("task-1")))));
    let result = client.wait(|ev| match ev {
        ClientEvent::ScheduledTaskSaved(result) => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    let (method, sent) = client.rpcs()[0].clone();
    assert!(method.ends_with("scheduledTasks.upsert"), "{method}");
    assert_eq!(sent["id"], "task-1");
    assert_eq!(sent["requireExisting"], true, "a deleted one stays deleted");
    assert_eq!(sent["enabled"], false);
    assert_eq!(sent["projectId"], "proj");
    assert_eq!(
        sent["schedule"],
        json!({ "type": "fixed_time", "timeOfDay": "09:05", "weekdays": [1, 3] })
    );
    assert_eq!(sent["workspaceStrategy"], json!({ "type": "worktree", "baseRef": "main" }));
    assert_eq!(sent["modelSelection"], json!({ "instanceId": "codex", "model": "gpt-6" }));
    assert_eq!(sent["runtimeMode"], "approval-required");
}

#[test]
fn a_task_that_is_started_hears_how_it_went() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Succeed(Value::Null),
        1 => Answer::Fail(json!({ "message": "It is running already" })),
        _ => Answer::HangUp,
    });
    let start = |client: &mut Client| {
        client.send(ClientCommand::RunScheduledTaskNow("task-1".to_owned()));
        client.wait(|ev| match ev {
            ClientEvent::ScheduledTaskStarted { id, result } if id == "task-1" => {
                Some(result.clone())
            }
            _ => None,
        })
    };
    assert!(start(&mut client).is_ok());
    assert!(start(&mut client).is_err_and(|e| e.contains("It is running already")));
    assert!(start(&mut client).is_err_and(|e| e.contains("before the server confirmed")));
    client.wait_ws_live();
    assert_eq!(client.wait_for_rpcs(3).len(), 3, "starting it again is up to the user");
    client.send(ClientCommand::Disconnect);
    assert!(start(&mut client).is_err_and(|e| e.contains("wasn’t started")));
}

#[test]
fn orphaned_non_outbox_rpcs_fail_and_drain_on_ws_drop() {
    let mut client = Client::serve(|_, _, _| Answer::HangUp);
    let payload: std::sync::Arc<[u8]> = std::sync::Arc::from(vec![0x89u8; 64]);
    client.send(ClientCommand::UploadAttachment {
        local_id: "att-1".to_owned(),
        kind: "image".to_owned(),
        name: "shot.png".to_owned(),
        mime_type: "image/png".to_owned(),
        bytes: payload,
    });
    let err = client.wait(|ev| match ev {
        ClientEvent::AttachmentUploadFailed { local_id, error } if local_id == "att-1" => {
            Some(error.clone())
        }
        _ => None,
    });
    assert!(err.contains("connection dropped"), "{err}");

    client.wait_ws_live();
    client.send(ClientCommand::FetchAssetHtml {
        attachment_id: "html-1".to_owned(),
        file_name: "chart.html".to_owned(),
    });
    let html_err = client.wait(|ev| match ev {
        ClientEvent::AssetHtmlFailed { attachment_id, error } if attachment_id == "html-1" => {
            Some(error.clone())
        }
        _ => None,
    });
    assert!(html_err.contains("connection dropped"), "{html_err}");
}

#[test]
fn duplicate_in_flight_github_reads_are_coalesced_and_fanned_out() {
    use std::sync::{Arc, Mutex};
    let seen_methods: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_cb = Arc::clone(&seen_methods);
    let mut client = Client::serve(move |method, payload, _| {
        seen_cb.lock().unwrap().push((method.to_owned(), payload.clone()));
        match method {
            "pullRequests.list" => Answer::Succeed(json!({ "entries": [], "viewers": {} })),
            "issues.list" => Answer::Succeed(json!({ "entries": [] })),
            "pullRequests.detail" => Answer::Succeed(json!({
                "projectId": "proj",
                "repository": "acme/shop",
                "number": 7,
                "title": "Coalesced PR",
                "url": "https://github.com/acme/shop/pull/7",
                "state": "open",
            })),
            "pullRequests.activity" => Answer::Succeed(json!({ "comments": [], "commits": [] })),
            _ => Answer::Silence,
        }
    });

    // Two concurrent PR list reads with unsorted duplicate project_ids must share one RPC and fan
    // out results to both epochs.
    let make_pr_list = |epoch: u64, project_ids: Vec<&str>| ClientCommand::LoadPullRequests {
        state: "open".to_owned(),
        project_id: None,
        project_ids: project_ids.into_iter().map(str::to_owned).collect(),
        limit: 99,
        cursors: std::collections::HashMap::new(),
        page: 0,
        merge: true,
        refresh_epoch: epoch,
    };
    client.send(make_pr_list(11, vec!["p2", "p1", "p2"]));
    client.send(make_pr_list(12, vec!["p1", "p2"]));
    let mut got_pr_epochs = Vec::new();
    while got_pr_epochs.len() < 2 {
        let ep = client.wait(|ev| match ev {
            ClientEvent::PullRequestsLoaded { refresh_epoch, .. }
                if *refresh_epoch == 11 || *refresh_epoch == 12 =>
            {
                Some(*refresh_epoch)
            }
            _ => None,
        });
        got_pr_epochs.push(ep);
    }
    got_pr_epochs.sort();
    assert_eq!(got_pr_epochs, [11, 12]);

    // Issues list with unsorted/duplicated excludeProjectIds must canonicalize on the wire.
    client.send(ClientCommand::LoadIssues {
        state: "open".to_owned(),
        project_id: None,
        exclude_project_ids: vec!["p-b".to_owned(), "p-a".to_owned(), "p-b".to_owned()],
        limit: 99,
        merge: true,
        refresh_epoch: 21,
    });
    client.wait(|ev| match ev {
        ClientEvent::IssuesLoaded { refresh_epoch: 21, .. } => Some(()),
        _ => None,
    });
    let recorded = seen_methods.lock().unwrap().clone();
    let issue_payload = recorded
        .iter()
        .find(|(m, _)| m == "issues.list")
        .map(|(_, p)| p)
        .expect("issues.list sent");
    assert_eq!(issue_payload["excludeProjectIds"], json!(["p-a", "p-b"]));
    let pr_list_calls: Vec<&Value> = recorded
        .iter()
        .filter(|(m, _)| m == "pullRequests.list")
        .map(|(_, p)| p)
        .collect();
    assert!(
        !pr_list_calls.is_empty() && pr_list_calls.len() <= 2,
        "canonicalized projectIds should coalesce when concurrent"
    );
    assert_eq!(pr_list_calls[0]["projectIds"], json!(["p1", "p2"]));
}

#[test]
fn coalesced_in_flight_reads_all_fail_when_socket_drops() {
    let mut client = Client::serve(|_, _, earlier| match earlier {
        0 => Answer::Silence,
        _ => Answer::HangUp,
    });
    let pr_cmd = |epoch: u64| ClientCommand::LoadPullRequests {
        state: "open".to_owned(),
        project_id: None,
        project_ids: vec!["p1".to_owned()],
        limit: 99,
        cursors: std::collections::HashMap::new(),
        page: 0,
        merge: true,
        refresh_epoch: epoch,
    };
    client.send(pr_cmd(31));
    client.send(pr_cmd(32));
    client.wait_for_rpcs(1);
    // Trigger HangUp on a distinct read so the WS drops while epochs 31 & 32 are both waiting.
    client.send(load_usage());
    let mut failed = Vec::new();
    while failed.len() < 2 {
        let ep = client.wait(|ev| match ev {
            ClientEvent::PullRequestsFailed { refresh_epoch, .. }
                if *refresh_epoch == 31 || *refresh_epoch == 32 =>
            {
                Some(*refresh_epoch)
            }
            _ => None,
        });
        failed.push(ep);
    }
    failed.sort();
    assert_eq!(failed, [31, 32], "both primary and coalesced waiters must fail on disconnect");
}

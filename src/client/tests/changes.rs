#![forbid(unsafe_code)]

//! Commits, pushes and reviews: what goes to the server, and what it says it did.

use super::delivery::{Answer, Client};
use super::*;
use crate::protocol::{ReviewComment, ReviewPosition, ReviewVerdict};

fn commit(expected_branch: Option<&str>, new_branch: bool, files: Option<&[&str]>) -> ClientCommand {
    ClientCommand::RunGitStackedAction {
        cwd: "/work/a".to_owned(),
        action: "commit_push".to_owned(),
        commit_message: Some("Fix it".to_owned()),
        thread_id: Some("thr-1".to_owned()),
        project_id: Some("prj-1".to_owned()),
        expected_branch: expected_branch.map(str::to_owned),
        new_branch,
        files: files.map(|files| files.iter().map(|f| (*f).to_owned()).collect()),
    }
}

fn finished(client: &mut Client) -> Result<String, String> {
    client.wait(|ev| match ev {
        ClientEvent::VcsActionFinished { cwd, result } if cwd == "/work/a" => Some(result.clone()),
        _ => None,
    })
}

#[test]
fn a_commit_names_its_branch_and_files_and_says_what_it_did() {
    let mut client = Client::serve(|method, payload, _| {
        if !method.ends_with("git.runStackedAction") {
            return Answer::Silence;
        }
        let new_branch = payload["featureBranch"] == true;
        let branch = if new_branch {
            json!({ "status": "created", "name": "fix-it" })
        } else {
            json!({ "status": "skipped_not_requested" })
        };
        Answer::StreamThen(
            json!([
                { "kind": "phase_started", "phase": "commit", "label": "Committing..." },
                {
                    "kind": "action_finished",
                    "result": { "branch": branch, "toast": { "title": "Committed a1b2c3d" } },
                },
            ]),
            Ok(()),
        )
    });
    client.send(commit(Some("main"), false, Some(&["a.rs", "b/c.rs"])));
    assert_eq!(finished(&mut client), Ok("Committed a1b2c3d".to_owned()));
    client.send(commit(None, true, None));
    assert_eq!(finished(&mut client), Ok("Committed a1b2c3d on the new branch fix-it".to_owned()));

    let sent: Vec<Value> = client
        .rpcs()
        .into_iter()
        .filter(|(method, _)| method.ends_with("git.runStackedAction"))
        .map(|(_, payload)| payload)
        .collect();
    assert_eq!(sent[0]["expectedBranch"], "main");
    assert_eq!(sent[0]["filePaths"], json!(["a.rs", "b/c.rs"]));
    assert_eq!(sent[0]["commitMessage"], "Fix it");
    assert!(sent[0].get("featureBranch").is_none());
    assert_eq!(sent[1]["featureBranch"], true);
    assert!(sent[1].get("expectedBranch").is_none(), "nothing was checked out");
    assert!(sent[1].get("filePaths").is_none(), "all of them");
}

#[test]
fn a_push_that_fails_on_a_new_branch_says_where_that_leaves_the_user() {
    let mut client = Client::serve(|method, _, _| {
        if !method.ends_with("git.runStackedAction") {
            return Answer::Silence;
        }
        Answer::StreamThen(
            json!([{ "kind": "action_failed", "message": "no", "createdBranch": "fix-it" }]),
            Err(json!({ "message": "The remote refused the push." })),
        )
    });
    client.send(commit(Some("main"), true, None));
    let error = finished(&mut client).unwrap_err();
    assert!(error.contains("The remote refused the push."), "{error}");
    assert!(error.contains("You are on the new branch fix-it now."), "{error}");
}

#[test]
fn a_review_takes_its_comments_along_and_says_when_it_was_refused() {
    let mut client = Client::serve(|method, payload, _| {
        match (method.ends_with("pullRequests.submitReview"), payload["verdict"].as_str()) {
            (false, _) => Answer::Silence,
            (true, Some("comment")) => Answer::fail_msg("The pull request has new commits."),
            (true, _) => Answer::Succeed(json!({})),
        }
    });
    let review = |verdict| ClientCommand::SubmitPullRequestReview {
        project_id: "prj-1".to_owned(),
        host: Some("github.com".to_owned()),
        repository: "acme/r3".to_owned(),
        number: 7,
        verdict,
        body: "Nearly".to_owned(),
        comments: vec![ReviewComment {
            path: "a.rs".to_owned(),
            old_path: None,
            position: ReviewPosition::Added { new_line: 3 },
            start_position: None,
            body: "Why?".to_owned(),
        }],
        expected_head_sha: Some("abc".to_owned()),
    };
    let mut answer = |verdict| {
        client.send(review(verdict));
        client.wait(|ev| match ev {
            ClientEvent::PullRequestActionDone { message, .. } => Some(Ok(message.clone())),
            ClientEvent::PullRequestActionFailed { error, .. } => Some(Err(error.clone())),
            _ => None,
        })
    };
    assert_eq!(answer(ReviewVerdict::RequestChanges), Ok("Requested changes on PR #7".to_owned()));
    let refused = answer(ReviewVerdict::Comment).unwrap_err();
    assert!(refused.contains("The pull request has new commits."), "{refused}");

    let (_, sent) = client
        .rpcs()
        .into_iter()
        .find(|(method, _)| method.ends_with("pullRequests.submitReview"))
        .expect("a review");
    assert_eq!(sent["verdict"], "request-changes");
    assert_eq!(sent["body"], "Nearly");
    assert_eq!(sent["expectedHeadSha"], "abc");
    let position = json!({ "kind": "added", "newLine": 3 });
    assert_eq!(sent["comments"], json!([{ "path": "a.rs", "position": position, "body": "Why?" }]));
}

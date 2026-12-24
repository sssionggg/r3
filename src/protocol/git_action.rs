#![forbid(unsafe_code)]

//! What the server says while it commits, pushes, and opens a pull request.

use serde_json::Value;

/// The end of a Git action, as its progress tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitActionEnd {
    /// It worked, and this is what it did.
    Done(String),
    /// It failed after it made this branch, which is checked out now.
    FailedOnNewBranch(String),
}

impl GitActionEnd {
    /// `None` for the steps on the way there.
    pub fn from_wire(event: &Value) -> Option<Self> {
        let said = |value: &Value| {
            value.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        };
        match event.get("kind")?.as_str()? {
            "action_finished" => {
                let result = event.get("result")?;
                let title = said(result.pointer("/toast/title")?)?;
                let new_branch = result
                    .get("branch")
                    .filter(|b| b.get("status").and_then(Value::as_str) == Some("created"))
                    .and_then(|b| said(b.get("name")?))
                    .filter(|name| !title.contains(name.as_str()));
                Some(Self::Done(match new_branch {
                    Some(name) => format!("{title} on the new branch {name}"),
                    None => title,
                }))
            }
            "action_failed" => said(event.get("createdBranch")?).map(Self::FailedOnNewBranch),
            _ => None,
        }
    }
}

/// What to say when `action` worked and the server didn't say what it did.
pub fn git_action_done(action: &str) -> &'static str {
    match action {
        "commit" => "Committed your changes",
        "commit_push" => "Committed and pushed your changes",
        "commit_push_pr" => "Pushed your changes and opened a pull request",
        _ => "The Git action finished",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_end_of_a_git_action_says_what_it_did() {
        let done = |result: Value| {
            GitActionEnd::from_wire(&json!({ "kind": "action_finished", "result": result }))
        };
        assert_eq!(
            done(json!({
                "branch": { "status": "skipped_not_requested" },
                "toast": { "title": "Committed a1b2c3d", "cta": { "kind": "none" } },
            })),
            Some(GitActionEnd::Done("Committed a1b2c3d".to_owned())),
        );
        let made = json!({ "status": "created", "name": "fix-login" });
        assert_eq!(
            done(json!({ "branch": made.clone(), "toast": { "title": "Committed a1b2c3d" } })),
            Some(GitActionEnd::Done("Committed a1b2c3d on the new branch fix-login".to_owned())),
        );
        assert_eq!(
            done(json!({ "branch": made, "toast": { "title": "Pushed a1b2c3d to fix-login" } })),
            Some(GitActionEnd::Done("Pushed a1b2c3d to fix-login".to_owned())),
        );
        assert_eq!(done(json!({})), None);
    }

    #[test]
    fn a_failure_tells_about_the_branch_it_left_behind() {
        let failed = json!({
            "kind": "action_failed", "phase": "push", "message": "no", "createdBranch": "fix-login",
        });
        assert_eq!(
            GitActionEnd::from_wire(&failed),
            Some(GitActionEnd::FailedOnNewBranch("fix-login".to_owned())),
        );
        assert_eq!(GitActionEnd::from_wire(&json!({ "kind": "action_failed" })), None);
        assert_eq!(GitActionEnd::from_wire(&json!({ "kind": "phase_started" })), None);
    }
}

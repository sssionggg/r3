#![forbid(unsafe_code)]

//! What a server says by itself about repositories and pull requests, as they change.

use serde::Deserialize;
use serde_json::Value;

use super::{PullRequestCheck, VcsBranchChanges, VcsPrSummary, VcsStatus, VcsWorkingTree};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VcsLocalStatus {
    #[serde(default)]
    is_repo: bool,
    #[serde(default)]
    ref_name: Option<String>,
    #[serde(default)]
    is_default_ref: Option<bool>,
    #[serde(default)]
    has_working_tree_changes: bool,
    #[serde(default)]
    working_tree: VcsWorkingTree,
    #[serde(default)]
    branch_changes: Option<VcsBranchChanges>,
    #[serde(default)]
    ahead_count: Option<usize>,
    #[serde(default)]
    behind_count: Option<usize>,
    #[serde(default)]
    ahead_of_default_count: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VcsRemoteStatus {
    #[serde(default)]
    has_upstream: Option<bool>,
    #[serde(default)]
    ahead_count: Option<usize>,
    #[serde(default)]
    behind_count: Option<usize>,
    #[serde(default)]
    ahead_of_default_count: Option<usize>,
    #[serde(default)]
    branch_changes: Option<VcsBranchChanges>,
    #[serde(default)]
    pr: Option<VcsPrSummary>,
    #[serde(default)]
    refs_revision: Option<u64>,
}

/// The Git status of a folder that is being watched. The server sends what it reads in the folder
/// and what it reads from the remote apart from each other.
#[derive(Debug, Default)]
pub struct VcsStatusFeed {
    local: Option<VcsLocalStatus>,
    remote: Option<VcsRemoteStatus>,
    refs_revision: Option<u64>,
}

#[derive(Debug)]
pub struct VcsStatusUpdate {
    pub status: VcsStatus,
    /// The list of branches may no longer be right.
    pub refs_moved: bool,
}

fn parse_part<T: serde::de::DeserializeOwned>(event: &Value, name: &str) -> Option<T> {
    let val = event.get(name)?;
    if val.is_null() {
        return None;
    }
    T::deserialize(val).ok()
}

impl VcsStatusFeed {
    /// Takes in one update from the server, and returns the status if it says anything new.
    pub fn apply(&mut self, event: &Value) -> Option<VcsStatusUpdate> {
        let (local, remote) = match event.get("_tag")?.as_str()? {
            "snapshot" => {
                let local: Option<VcsLocalStatus> = parse_part(event, "local");
                let remote: Option<VcsRemoteStatus> = parse_part(event, "remote");
                // Not read yet, which doesn't make what is known about this branch wrong.
                let not_yet = remote.is_none()
                    && local.as_ref().and_then(|l| l.ref_name.as_deref())
                        == self.local.as_ref().and_then(|l| l.ref_name.as_deref());
                (local, if not_yet { self.remote.clone() } else { remote })
            }
            "localUpdated" => (parse_part(event, "local"), self.remote.clone()),
            "remoteUpdated" => (self.local.clone(), parse_part(event, "remote")),
            _ => return None,
        };
        let local = local?;
        if self.local.as_ref() == Some(&local) && self.remote == remote {
            return None;
        }
        let revision = remote.as_ref().and_then(|r| r.refs_revision);
        let refs_moved = self
            .local
            .as_ref()
            .is_some_and(|prev| prev.ref_name != local.ref_name)
            || (revision.is_some() && self.refs_revision.is_some() && revision != self.refs_revision);
        self.refs_revision = revision.or(self.refs_revision);
        self.local = Some(local);
        self.remote = remote;
        let status = self.status()?;
        Some(VcsStatusUpdate { status, refs_moved })
    }

    pub fn status(&self) -> Option<VcsStatus> {
        let local = self.local.as_ref()?;
        let remote = self.remote.as_ref();
        Some(VcsStatus {
            is_repo: local.is_repo,
            ref_name: local.ref_name.clone(),
            is_default_ref: local.is_default_ref,
            has_working_tree_changes: local.has_working_tree_changes,
            working_tree: local.working_tree.clone(),
            branch_changes: remote
                .and_then(|r| r.branch_changes.clone())
                .or_else(|| local.branch_changes.clone()),
            ahead_count: remote
                .and_then(|r| r.ahead_count)
                .or(local.ahead_count)
                .unwrap_or(0),
            behind_count: remote
                .and_then(|r| r.behind_count)
                .or(local.behind_count)
                .unwrap_or(0),
            ahead_of_default_count: remote
                .and_then(|r| r.ahead_of_default_count)
                .or(local.ahead_of_default_count)
                .unwrap_or(0),
            pr: remote.and_then(|r| r.pr.clone()),
        })
    }
}

/// Something about pull requests changed: an agent pushed, someone merged one here.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRefresh {
    pub revision: u64,
    /// Another one for each start of the server.
    #[serde(default)]
    pub stream_id: Option<String>,
    /// Which pull requests. Without it, any.
    #[serde(default)]
    pub scope: Option<PullRequestRefreshScope>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRefreshScope {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_ids: Option<Vec<String>>,
    #[serde(default)]
    pub repositories: Option<Vec<RefreshedRepository>>,
    #[serde(default)]
    pub reference: Option<RefreshedRepository>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshedRepository {
    #[serde(default)]
    pub host: Option<String>,
    pub repository: String,
    /// Set when it is about one pull request.
    #[serde(default)]
    pub number: Option<u64>,
}

impl RefreshedRepository {
    fn is(&self, host: Option<&str>, repository: &str) -> bool {
        self.repository.eq_ignore_ascii_case(repository)
            && match (self.host.as_deref(), host.filter(|h| !h.trim().is_empty())) {
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => true,
            }
    }
}

impl PullRequestRefresh {
    /// Older servers only count.
    pub fn from_wire(value: &Value) -> Option<Self> {
        match value.as_u64() {
            Some(revision) => Some(Self { revision, ..Self::default() }),
            None => Self::deserialize(value).ok(),
        }
    }

    /// What there is to read again, given the last one heard. The server repeats its last one to
    /// whoever starts listening. After a gap, or a restart of the server, it can be anything.
    pub fn since(&self, last: Option<&Self>) -> Option<Self> {
        match last {
            Some(last) if last == self => None,
            Some(last) if last.stream_id == self.stream_id && last.revision + 1 == self.revision => {
                Some(self.clone())
            }
            Some(_) => Some(Self { revision: self.revision, ..Self::default() }),
            // It happened before anything was read.
            None => (self.revision == 1).then(|| self.clone()),
        }
    }

    pub fn concerns(
        &self,
        project_id: &str,
        host: Option<&str>,
        repository: &str,
        number: u64,
    ) -> bool {
        let Some(scope) = &self.scope else {
            return true;
        };
        let in_repositories =
            scope.repositories.iter().flatten().any(|r| r.is(host, repository));
        if let Some(one) = &scope.reference {
            return one.number.is_none_or(|n| n == number)
                && (one.is(host, repository) || in_repositories);
        }
        in_repositories
            || match (&scope.project_ids, &scope.project_id) {
                (Some(ids), _) => ids.iter().any(|id| id == project_id),
                (None, Some(id)) => id == project_id,
                (None, None) => scope.repositories.is_none(),
            }
    }

    /// A run that pushed nothing leaves the lists as they were.
    pub fn changes_lists(&self) -> bool {
        self.reason.as_deref() != Some("turn")
    }
}

/// The checks of a pull request, read by themselves while they run.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestChecks {
    /// When the host said so, in milliseconds.
    #[serde(default)]
    pub observed_at: Option<f64>,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub checks: Vec<PullRequestCheck>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn local(branch: &str, files: usize) -> Value {
        json!({
            "isRepo": true, "refName": branch, "hasWorkingTreeChanges": files > 0,
            "workingTree": {
                "files": (0..files).map(|n| json!({ "path": format!("{n}.rs") })).collect::<Vec<_>>(),
                "insertions": files, "deletions": 0,
            },
        })
    }

    fn remote(ahead: usize, revision: u64) -> Value {
        json!({ "hasUpstream": true, "aheadCount": ahead, "behindCount": 0, "pr": null,
            "refsRevision": revision })
    }

    #[test]
    fn a_status_comes_in_two_parts() {
        let mut feed = VcsStatusFeed::default();
        let event = json!({ "_tag": "snapshot", "local": local("main", 0), "remote": null });
        let first = feed.apply(&event).unwrap();
        assert_eq!(first.status.ref_name.as_deref(), Some("main"));
        assert!(!first.refs_moved);

        let event = json!({ "_tag": "remoteUpdated", "remote": remote(2, 1) });
        let read = feed.apply(&event).unwrap();
        assert_eq!(read.status.ahead_count, 2);
        assert!(!read.refs_moved, "the first count says nothing");
        assert!(feed.apply(&event).is_none(), "nothing new");

        let event = json!({ "_tag": "localUpdated", "local": local("main", 3) });
        let edited = feed.apply(&event).unwrap().status;
        assert_eq!((edited.working_tree.files.len(), edited.ahead_count), (3, 2));

        // The connection was lost, and the server has yet to read the remote.
        let event = json!({ "_tag": "snapshot", "local": local("main", 1), "remote": null });
        assert_eq!(feed.apply(&event).unwrap().status.ahead_count, 2);

        let event = json!({ "_tag": "remoteUpdated", "remote": remote(2, 2) });
        assert!(feed.apply(&event).unwrap().refs_moved);
        assert!(feed.apply(&json!({ "_tag": "remoteUpdated", "remote": null })).is_some());
        let event = json!({ "_tag": "localUpdated", "local": local("topic", 0) });
        let switched = feed.apply(&event).unwrap();
        assert!(switched.refs_moved);
        assert_eq!(switched.status.ahead_count, 0);
        assert!(feed.apply(&json!({ "_tag": "somethingNew" })).is_none());
    }

    fn refresh(value: Value) -> PullRequestRefresh {
        PullRequestRefresh::from_wire(&value).unwrap()
    }

    #[test]
    fn only_refreshes_that_were_not_heard_count() {
        let first = refresh(json!({ "revision": 7, "streamId": "a", "reason": "turn" }));
        assert_eq!(first.since(None), None, "from before this connection");
        assert_eq!(first.since(Some(&first)), None, "said again after a lost connection");
        let next = refresh(json!({ "revision": 8, "streamId": "a", "reason": "turn" }));
        assert_eq!(next.since(Some(&first)), Some(next.clone()));
        assert!(!next.changes_lists());
        let later = refresh(json!({ "revision": 10, "streamId": "a", "reason": "turn" }));
        assert!(later.since(Some(&next)).unwrap().changes_lists(), "one in between was missed");
        let restarted = refresh(json!({ "revision": 9, "streamId": "b", "reason": "turn" }));
        assert!(restarted.since(Some(&next)).unwrap().changes_lists());
        assert_eq!(refresh(json!(3)).revision, 3);
    }

    #[test]
    fn a_refresh_says_which_pull_requests_it_is_about() {
        let concerns = |scope: Value, host: Option<&str>, number: u64| {
            refresh(json!({ "revision": 1, "scope": scope }))
                .concerns("p1", host, "acme/web", number)
        };
        let one = json!({ "reference": { "projectId": "p2", "repository": "Acme/Web", "number": 4 } });
        assert!(concerns(one.clone(), None, 4) && !concerns(one, None, 5));
        let repo = json!({ "projectIds": ["p2"], "repositories": [
            { "host": "github.com", "repository": "acme/web" },
        ] });
        assert!(concerns(repo.clone(), Some("GitHub.com"), 4) && concerns(repo.clone(), None, 4));
        assert!(!concerns(repo, Some("git.acme.dev"), 4));
        assert!(concerns(json!({ "projectId": "p1" }), None, 4));
        assert!(!concerns(json!({ "projectId": "p2" }), None, 4));
        assert!(concerns(json!({}), None, 4));
        assert!(refresh(json!(1)).concerns("p1", None, "acme/web", 4));
    }
}

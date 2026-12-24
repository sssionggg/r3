#![forbid(unsafe_code)]

//! Which of a thread's changes a diff shows.

use serde::Deserialize;
use serde_json::Value;

/// Ends a patch that the server cut off at its size limit.
const CUT_SHORT: &str = "\n[truncated]";

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum DiffScope {
    /// Everything on the thread's branch, committed or not.
    #[default]
    All,
    /// What isn't committed yet.
    Uncommitted,
    /// One commit, by its full id.
    Commit(String),
    /// What the agent changed in one turn.
    Turn(u32),
}

impl DiffScope {
    /// What the comments on its lines say they are about.
    pub fn title(&self) -> String {
        match self {
            Self::All => "Changes".to_owned(),
            Self::Uncommitted => "Uncommitted".to_owned(),
            Self::Commit(sha) => format!("Commit {}", short_sha(sha)),
            Self::Turn(n) => format!("Turn {n}"),
        }
    }

    /// The patch for it in the answer of `review.getDiffPreview`. A server that doesn't know
    /// single commits answers with other changes, which must not pass for the commit's.
    pub fn patch_in(&self, preview: &Value) -> Option<String> {
        let kind = match self {
            Self::Uncommitted => "working-tree",
            Self::Commit(_) => "commit",
            Self::All | Self::Turn(_) => return None,
        };
        let source = preview
            .get("sources")?
            .as_array()?
            .iter()
            .find(|s| s.get("kind").and_then(Value::as_str) == Some(kind))?;
        if let Self::Commit(sha) = self
            && source.get("headRef").and_then(Value::as_str).is_some_and(|head| head != sha)
        {
            return None;
        }
        Some(source.get("diff")?.as_str()?.to_owned())
    }
}

/// The start of a commit's id, as it is written everywhere.
pub fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

/// Whether the server left the end of `patch` out because it was too long.
pub fn is_cut_short(patch: &str) -> bool {
    patch.trim_end().ends_with(CUT_SHORT)
}

/// `patch` without the words that say it was cut off, which are no part of a file.
pub fn patch_lines(patch: &str) -> &str {
    match patch.trim_end().strip_suffix(CUT_SHORT) {
        // The server leaves an empty line before them.
        Some(kept) => kept.strip_suffix('\n').unwrap_or(kept),
        None => patch,
    }
}

/// A commit that is on a branch but not on the one it started from.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchCommit {
    pub sha: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub committed_at: String,
}

/// The commits of a branch, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct BranchCommits {
    pub commits: Vec<BranchCommit>,
    /// There are older ones that the server left out.
    #[serde(default)]
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_scope_only_takes_the_changes_it_names() {
        let both = json!({ "sources": [
            { "kind": "working-tree", "diff": "dirty" },
            { "kind": "branch-range", "diff": "branch" },
        ]});
        let commit = DiffScope::Commit("a".repeat(40));
        assert_eq!(DiffScope::Uncommitted.patch_in(&both).as_deref(), Some("dirty"));
        assert_eq!(commit.patch_in(&both), None, "an older server ignores the commit");
        let one = |head: &str| {
            json!({ "sources": [{ "kind": "commit", "headRef": head, "diff": "one" }] })
        };
        assert_eq!(commit.patch_in(&one(&"a".repeat(40))).as_deref(), Some("one"));
        assert_eq!(commit.patch_in(&one(&"b".repeat(40))), None);
    }

    #[test]
    fn a_patch_that_was_cut_off_is_told_from_one_that_says_so() {
        assert!(is_cut_short("@@ -1 +1 @@\n+a\n\n[truncated]"));
        assert!(!is_cut_short("@@ -1 +1 @@\n+[truncated]\n"));
    }
}

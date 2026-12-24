#![forbid(unsafe_code)]

//! A review of a pull request: its verdict, and the comments on lines of the diff.

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
}

impl ReviewVerdict {
    pub const ALL: [Self; 3] = [Self::Comment, Self::Approve, Self::RequestChanges];

    pub fn wire(self) -> &'static str {
        match self {
            Self::Comment => "comment",
            Self::Approve => "approve",
            Self::RequestChanges => "request-changes",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Comment => "Comment",
            Self::Approve => "Approve",
            Self::RequestChanges => "Request changes",
        }
    }
}

/// The side of the diff a line both versions have was picked on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewSide {
    Left,
    Right,
}

/// A line of the diff, by its numbers in the two versions of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum ReviewPosition {
    Added { new_line: u32 },
    Deleted { old_line: u32 },
    Context { old_line: u32, new_line: u32, side: ReviewSide },
}

impl ReviewPosition {
    /// Its number in the version it was picked in.
    pub fn line(self) -> u32 {
        match self {
            Self::Added { new_line } | Self::Context { new_line, side: ReviewSide::Right, .. } => {
                new_line
            }
            Self::Deleted { old_line } | Self::Context { old_line, side: ReviewSide::Left, .. } => {
                old_line
            }
        }
    }
}

/// A comment to post with a review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewComment {
    pub path: String,
    /// What a renamed file was called before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub position: ReviewPosition,
    /// The first line of a comment on several, which end at `position`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_position: Option<ReviewPosition>,
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn comments_are_written_the_way_the_server_reads_them() {
        let comment = ReviewComment {
            path: "a.rs".to_owned(),
            old_path: None,
            position: ReviewPosition::Added { new_line: 7 },
            start_position: Some(ReviewPosition::Context {
                old_line: 4,
                new_line: 5,
                side: ReviewSide::Right,
            }),
            body: "Why?".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(comment).unwrap(),
            json!({
                "path": "a.rs",
                "position": { "kind": "added", "newLine": 7 },
                "startPosition": { "kind": "context", "oldLine": 4, "newLine": 5, "side": "right" },
                "body": "Why?",
            }),
        );
        let gone = ReviewPosition::Deleted { old_line: 3 };
        assert_eq!(serde_json::to_value(gone).unwrap(), json!({ "kind": "deleted", "oldLine": 3 }));
    }
}

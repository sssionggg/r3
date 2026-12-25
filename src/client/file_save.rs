#![forbid(unsafe_code)]

//! Saves of workspace files, which must not replace text the user has not seen.
//!
//! The server refuses such a write by the `ifRevisions` it carries, but one older than r3's copy of
//! the contract ignores that field. So the file is read first, and written only if it still has a
//! text the save may replace.

use serde_json::{Value, json};

use crate::protocol::{ProjectFileReadResult, file_content_revision};

use super::{FileSave, PendingRpc};

/// An RPC for `Session::send_confirmed`.
type Request = ((&'static str, &'static str), Value, PendingRpc);

/// What starts a save: reading the file, or writing it when the user chose to replace it.
pub(super) fn start_request(save: FileSave) -> Request {
    if save.replaces.is_none() {
        return write_request(save);
    }
    let payload = json!({
        "cwd": save.cwd,
        "relativePath": save.relative_path,
        "allowMissing": true,
    });
    (("fcheck", "projects.readFile"), payload, PendingRpc::CheckProjectFile(save))
}

pub(super) fn write_request(save: FileSave) -> Request {
    let mut payload = json!({
        "cwd": save.cwd,
        "relativePath": save.relative_path,
        "contents": save.contents.as_ref(),
    });
    if let Some(revisions) = &save.replaces {
        payload["ifRevisions"] = json!(revisions);
    }
    (("fwrite", "projects.writeFile"), payload, PendingRpc::WriteProjectFile(save))
}

/// Whether the file as read has a text that `save` may replace.
pub(super) fn may_replace(save: &FileSave, disk: &ProjectFileReadResult) -> bool {
    let Some(revisions) = &save.replaces else {
        return true;
    };
    disk.exists
        && !disk.truncated
        && (disk.contents.as_str() == save.contents.as_ref()
            || revisions.contains(&file_content_revision(&disk.contents)))
}

/// Whether the server refused the write because the file has other text by now.
pub(super) fn is_changed_on_disk(exit: &Value) -> bool {
    let cause = &exit["cause"];
    cause
        .as_array()
        .or_else(|| cause["reasons"].as_array())
        .is_some_and(|reasons| {
            reasons.iter().any(|r| r["error"]["failure"] == "changed_on_disk")
        })
}

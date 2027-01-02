#![forbid(unsafe_code)]

//! Unsent messages on disk, by server, so that quitting r3 or a crash costs none of them.
//!
//! `drafts.json` holds the text and names the attached files. Their contents are kept beside it,
//! as the server throws away an upload that isn't sent within a day.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::protocol::{AssistantCitation, LineNote, ModelSelection, ResolvedThreadPr, ThreadShell};
use crate::storage::write_private_atomic;

/// The server keeps an upload for a day. One that is nearly that old goes up again.
const UPLOAD_KEPT_MS: i64 = 23 * 60 * 60 * 1000;
/// A file that was just attached is in no saved draft yet.
const UNCLAIMED_FILE_KEPT: Duration = Duration::from_secs(60);

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct SavedAttachment {
    pub local_id: String,
    pub kind: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    /// What the server calls it, and when it got it (ms).
    pub uploaded: Option<(String, i64)>,
}

impl SavedAttachment {
    /// The server's name for it, while the server still has it.
    pub fn on_server(&self, now_ms: i64) -> Option<&str> {
        let (id, at) = self.uploaded.as_ref()?;
        (now_ms - at < UPLOAD_KEPT_MS).then_some(id.as_str())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct SavedDraft {
    pub markdown: String,
    pub attachments: Vec<SavedAttachment>,
    pub context_threads: Vec<(String, String, String)>,
    pub line_notes: Vec<LineNote>,
    pub fanout_models: Vec<ModelSelection>,
    pub citations: Vec<AssistantCitation>,
}

impl SavedDraft {
    pub fn is_empty(&self) -> bool {
        self.markdown.trim().is_empty()
            && self.attachments.is_empty()
            && self.context_threads.is_empty()
            && self.line_notes.is_empty()
            && self.fanout_models.is_empty()
            && self.citations.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct SavedStash {
    pub id: String,
    pub preview: String,
    pub draft: SavedDraft,
}

/// A thread that exists only here, as its first message is not sent yet.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SavedNewThread {
    pub thread: ThreadShell,
    pub use_worktree: Option<bool>,
    pub base_ref: Option<String>,
    pub pull_request: Option<ResolvedThreadPr>,
}

/// Everything unsent on one server.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ServerDrafts {
    pub composers: BTreeMap<String, SavedDraft>,
    pub popouts: BTreeMap<String, SavedDraft>,
    pub side_chats: BTreeMap<String, SavedDraft>,
    pub stashes: Vec<SavedStash>,
    pub new_threads: Vec<SavedNewThread>,
}

impl ServerDrafts {
    pub fn is_empty(&self) -> bool {
        self.composers.is_empty()
            && self.popouts.is_empty()
            && self.side_chats.is_empty()
            && self.stashes.is_empty()
            && self.new_threads.is_empty()
    }

    fn drafts(&self) -> impl Iterator<Item = &SavedDraft> {
        self.composers
            .values()
            .chain(self.popouts.values())
            .chain(self.side_chats.values())
            .chain(self.stashes.iter().map(|stash| &stash.draft))
    }
}

/// Work for the thread that writes, as syncing to disk would hold up typing.
enum Job {
    /// The drafts, the attached files they name, and any explicitly forgotten file IDs to delete
    /// immediately (bypassing the 60s orphan grace window).
    Drafts {
        dir: PathBuf,
        json: Vec<u8>,
        claimed: HashSet<String>,
        delete_files: HashSet<String>,
    },
    File { path: PathBuf, bytes: Arc<[u8]> },
}

#[derive(Debug, Default)]
struct Failures {
    drafts: AtomicBool,
    files: AtomicBool,
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// The folder the drafts are in, or nowhere when nothing is to be kept.
#[derive(Debug, Default)]
pub struct DraftFiles {
    dir: Option<PathBuf>,
    servers: BTreeMap<String, ServerDrafts>,
    written_hash: Option<[u8; 32]>,
    failures: Arc<Failures>,
    writer: Option<(mpsc::Sender<Job>, JoinHandle<()>)>,
}

impl DraftFiles {
    pub fn open(dir: PathBuf) -> Self {
        let path = dir.join("drafts.json");
        let bytes = fs::read(&path).unwrap_or_default();
        let written_hash = (!bytes.is_empty()).then(|| sha256_bytes(&bytes));
        let servers = match serde_json::from_slice(&bytes) {
            Ok(servers) => servers,
            Err(_) => {
                // Not something to write over: the user may still get their words out of it.
                if !bytes.is_empty() {
                    let _ = fs::rename(&path, dir.join("drafts-unreadable.json"));
                }
                BTreeMap::new()
            }
        };
        Self { dir: Some(dir), servers, written_hash, ..Self::default() }
    }

    /// Whether what is unsent survives r3.
    pub fn keeps(&self) -> bool {
        self.dir.is_some()
            && !self.failures.drafts.load(Ordering::Relaxed)
            && !self.failures.files.load(Ordering::Relaxed)
    }

    pub fn of(&self, server: &str) -> ServerDrafts {
        self.servers.get(server).cloned().unwrap_or_default()
    }

    pub fn save(&mut self, server: &str, drafts: ServerDrafts) {
        if drafts.is_empty() {
            self.servers.remove(server);
        } else {
            self.servers.insert(server.to_owned(), drafts);
        }
        self.write(HashSet::new());
    }

    pub fn forget_matching(&mut self, mut predicate: impl FnMut(&str) -> bool) {
        let mut removed_ids = HashSet::new();
        let before = self.servers.len();
        self.servers.retain(|key, drafts| {
            if predicate(key) {
                for att in drafts.drafts().flat_map(|d| &d.attachments) {
                    removed_ids.insert(att.local_id.clone());
                }
                false
            } else {
                true
            }
        });
        if self.servers.len() != before {
            self.write(removed_ids);
        }
    }

    fn write(&mut self, mut delete_files: HashSet<String>) {
        let Some(dir) = self.dir.clone() else { return };
        let Ok(json) = serde_json::to_vec_pretty(&self.servers) else {
            self.failures.drafts.store(true, Ordering::Relaxed);
            return;
        };
        let nothing_yet =
            self.servers.is_empty() && self.written_hash.is_none() && delete_files.is_empty();
        let hash = sha256_bytes(&json);
        let unchanged = self.written_hash == Some(hash)
            && !self.failures.drafts.load(Ordering::Relaxed)
            && delete_files.is_empty();
        if nothing_yet || unchanged {
            return;
        }
        self.written_hash = Some(hash);
        let claimed: HashSet<String> = self
            .servers
            .values()
            .flat_map(ServerDrafts::drafts)
            .flat_map(|draft| &draft.attachments)
            .map(|file| file.local_id.clone())
            .collect();
        delete_files.retain(|id| !claimed.contains(id));
        self.hand_over(Job::Drafts { dir, json, claimed, delete_files });
    }

    /// Jobs are done in order, so an older draft never lands on a newer one.
    /// Bursts of queued `Drafts` writes coalesce to the newest snapshot while every `File`
    /// write still lands before the `Drafts` snapshot that claims it.
    fn hand_over(&mut self, job: Job) {
        let failures = &self.failures;
        let (jobs, _) = self.writer.get_or_insert_with(|| {
            let (jobs, waiting) = mpsc::channel::<Job>();
            let failures = Arc::clone(failures);
            let handle = std::thread::spawn(move || {
                while let Ok(job) = waiting.recv() {
                    match job {
                        Job::File { .. } => job.run(&failures),
                        mut latest @ Job::Drafts { .. } => {
                            while let Ok(next) = waiting.try_recv() {
                                match next {
                                    Job::File { .. } => next.run(&failures),
                                    Job::Drafts {
                                        dir,
                                        json,
                                        claimed,
                                        mut delete_files,
                                    } => {
                                        if let Job::Drafts {
                                            delete_files: prev_del,
                                            ..
                                        } = latest
                                        {
                                            delete_files.extend(prev_del);
                                        }
                                        delete_files.retain(|id| !claimed.contains(id));
                                        latest = Job::Drafts {
                                            dir,
                                            json,
                                            claimed,
                                            delete_files,
                                        };
                                    }
                                }
                            }
                            latest.run(&failures);
                        }
                    }
                }
            });
            (jobs, handle)
        });
        let _ = jobs.send(job);
    }

    fn file(&self, local_id: &str) -> Option<PathBuf> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        if local_id.is_empty() || !local_id.chars().all(plain) {
            return None;
        }
        Some(self.dir.as_ref()?.join("files").join(local_id))
    }

    /// Keeps the contents of an attached file.
    pub fn keep_file(&mut self, local_id: &str, bytes: Arc<[u8]>) {
        if let Some(path) = self.file(local_id) {
            self.hand_over(Job::File { path, bytes });
        }
    }

    pub fn read_file(&self, local_id: &str) -> Option<Vec<u8>> {
        fs::read(self.file(local_id)?).ok().filter(|bytes| !bytes.is_empty())
    }

    /// Waits until everything is written. r3 is about to quit.
    pub fn finish(&mut self) {
        if let Some((jobs, writer)) = self.writer.take() {
            drop(jobs);
            let _ = writer.join();
        }
    }
}

impl Job {
    fn run(self, failures: &Failures) {
        match self {
            Self::Drafts { dir, json, claimed, delete_files } => {
                let written = write_private_atomic(&dir.join("drafts.json"), &json).is_ok();
                failures.drafts.store(!written, Ordering::Relaxed);
                if written {
                    let files_dir = dir.join("files");
                    for id in &delete_files {
                        if !claimed.contains(id)
                            && !id.is_empty()
                            && id
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                        {
                            let _ = fs::remove_file(files_dir.join(id));
                        }
                    }
                    drop_unclaimed_files(&files_dir, &claimed);
                }
            }
            Self::File { path, bytes } => {
                if write_private_atomic(&path, &bytes).is_err() {
                    failures.files.store(true, Ordering::Relaxed);
                }
            }
        }
    }
}

fn drop_unclaimed_files(dir: &Path, claimed: &HashSet<String>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let claimed = entry.file_name().to_str().is_some_and(|name| claimed.contains(name));
        let settled = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().is_ok_and(|age| age > UNCLAIMED_FILE_KEPT));
        if !claimed && settled {
            let _ = fs::remove_file(entry.path());
        }
    }
}

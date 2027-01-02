#![forbid(unsafe_code)]

//! What the thread list needs to know about threads other than the one a row is for, gathered in
//! one pass over them: side chats by parent, children waiting on the user, and project titles.
//! Working any of it out row by row makes a rebuild cost the square of the number of threads.

use std::cmp::Reverse;
use std::collections::HashMap;

use super::types::contains_ignore_ascii_case;
use super::{AppState, ThreadFilter};
use crate::protocol::{ProjectShell, ThreadShell};

/// How far up a chain of child threads to look for the one in the list. Real ones are two or three
/// deep; a loop in bad data would never end.
const MAX_LINEAGE_DEPTH: usize = 16;

/// Owned, so list rows drawn later as they scroll into view can share it.
#[derive(Debug, Default)]
pub struct SidebarIndex {
    place: HashMap<String, usize>,
    archived_place: HashMap<String, usize>,
    side_chats: HashMap<String, Vec<String>>,
    asks: HashMap<String, String>,
    project_titles: HashMap<String, String>,
}

impl SidebarIndex {
    pub fn project_title(&self, project_id: &str) -> Option<&str> {
        self.project_titles.get(project_id).map(String::as_str)
    }

    pub fn thread<'a>(&self, s: &'a AppState, id: &str) -> Option<&'a ThreadShell> {
        self.place
            .get(id)
            .and_then(|i| s.threads.get(*i))
            .filter(|t| t.id == id)
            // The threads can have moved since the index was built.
            .or_else(|| s.threads.iter().find(|t| t.id == id))
    }

    pub fn archived_thread<'a>(&self, s: &'a AppState, id: &str) -> Option<&'a ThreadShell> {
        self.archived_place
            .get(id)
            .and_then(|i| s.archived_threads.get(*i))
            .filter(|t| t.id == id)
            .or_else(|| s.archived_threads.iter().find(|t| t.id == id))
    }

    #[inline]
    pub fn has_any_side_chats(&self) -> bool {
        !self.side_chats.is_empty()
    }

    #[inline]
    pub fn has_side_chats(&self, parent_id: &str) -> bool {
        self.side_chats.get(parent_id).is_some_and(|v| !v.is_empty())
    }

    /// The side chats under a thread, in the order [`AppState::thread_side_chats`] gives.
    pub fn side_chats<'a>(&self, s: &'a AppState, parent_id: &str) -> Vec<&'a ThreadShell> {
        let Some(ids) = self.side_chats.get(parent_id) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(t) = self.thread(s, id) {
                out.push(t);
            }
        }
        out
    }

    /// The subagent or side chat of a listed thread that is waiting on the user.
    pub fn child_ask<'a>(&self, s: &'a AppState, thread_id: &str) -> Option<&'a ThreadShell> {
        self.thread(s, self.asks.get(thread_id)?)
    }
}

/// The classic list's project folders, in order, and the threads no folder holds.
pub struct SidebarFolders<'a> {
    pub folders: Vec<(&'a ProjectShell, Vec<&'a ThreadShell>)>,
    pub other: Vec<&'a ThreadShell>,
}

pub(super) fn side_chats_among(threads: &[ThreadShell]) -> HashMap<&str, Vec<&ThreadShell>> {
    let mut out: HashMap<&str, Vec<&ThreadShell>> = HashMap::new();
    for thread in threads.iter().filter(|t| t.deleted_at.is_none() && t.is_side_chat()) {
        if let Some(parent) = thread.parent_thread_id() {
            out.entry(parent).or_default().push(thread);
        }
    }
    out
}

/// The child waiting on the user for each listed thread that has one. Subagents and side chats
/// are not in the list, so the thread they run under has to say it for them.
pub(super) fn child_asks_among(threads: &[ThreadShell]) -> HashMap<&str, &ThreadShell> {
    let mut waiting: Vec<&ThreadShell> = threads
        .iter()
        .filter(|t| {
            t.is_waiting_on_user()
                && t.is_nested_child()
                && !t.is_archived()
                && t.deleted_at.is_none()
        })
        .collect();
    let mut out = HashMap::new();
    if waiting.is_empty() {
        return out;
    }
    // A request comes before a task you were asked to look at.
    waiting.sort_by_key(|t| (t.pending_runtime_request.is_none(), t.id.as_str()));
    let by_id: HashMap<&str, &ThreadShell> = threads.iter().map(|t| (t.id.as_str(), t)).collect();
    for child in waiting {
        let mut at = child;
        for _ in 0..MAX_LINEAGE_DEPTH {
            let above = |id: Option<&str>| id.and_then(|id| by_id.get(id)).copied();
            let root = at.lineage.as_ref().and_then(|l| l.root_thread_id.as_deref());
            let Some(parent) = above(at.parent_thread_id()).or_else(|| above(root)) else {
                break;
            };
            if parent.is_listed() {
                out.entry(parent.id.as_str()).or_insert(child);
                break;
            }
            at = parent;
        }
    }
    out
}

impl AppState {
    pub fn sidebar_index(&self) -> SidebarIndex {
        let own = |id: &str| id.to_owned();
        SidebarIndex {
            place: self.threads.iter().enumerate().map(|(i, t)| (own(&t.id), i)).collect(),
            archived_place: self
                .archived_threads
                .iter()
                .enumerate()
                .map(|(i, t)| (own(&t.id), i))
                .collect(),
            side_chats: self
                .side_chats_by_parent()
                .into_iter()
                .map(|(parent, mut chats)| {
                    self.rank_side_chats(&mut chats);
                    (own(parent), chats.iter().map(|t| own(&t.id)).collect())
                })
                .collect(),
            asks: self
                .child_asks()
                .into_iter()
                .map(|(parent, child)| (own(parent), own(&child.id)))
                .collect(),
            project_titles: self
                .projects
                .iter()
                .map(|p| (own(&p.id), own(&p.title)))
                .collect(),
        }
    }

    pub(super) fn side_chats_by_parent(&self) -> HashMap<&str, Vec<&ThreadShell>> {
        side_chats_among(&self.threads)
    }

    /// Puts what needs you first, then what finished, then what is running.
    pub(super) fn rank_side_chats(&self, chats: &mut [&ThreadShell]) {
        chats.sort_by_cached_key(|t| {
            let rank = if t.needs_attention() {
                0
            } else if self.is_side_chat_done_unseen(t) {
                1
            } else if t.is_busy() {
                2
            } else {
                3
            };
            (rank, Reverse(t.inbox_sort_timestamp().to_owned()), t.id.clone())
        });
    }

    pub fn child_asks(&self) -> HashMap<&str, &ThreadShell> {
        child_asks_among(&self.threads)
    }

    pub fn child_ask_for(&self, thread_id: &str) -> Option<&ThreadShell> {
        self.ensure_child_asks_cache();
        let idx = {
            let cache = self.entity_cache.borrow();
            if cache.child_asks.is_empty() {
                return None;
            }
            cache.child_asks.get(thread_id).copied()
        }?;
        self.threads.get(idx)
    }

    /// When a thread last did something worth reading: its own time, the time r3 saw it finish, or
    /// the latest of its side chats to finish or need you. Never the time of a running side chat,
    /// which would move the row as text streams in.
    pub(super) fn inbox_time<'a>(
        &'a self,
        thread: &'a ThreadShell,
        side_chats: &HashMap<&str, Vec<&'a ThreadShell>>,
    ) -> &'a str {
        let observed = |id: &str| self.observed_completed_at.get(id).map(String::as_str);
        let mut best = observed(&thread.id)
            .into_iter()
            .fold(thread.inbox_sort_timestamp(), |a, b| a.max(b));
        let at_rest = side_chats
            .get(thread.id.as_str())
            .into_iter()
            .flatten()
            .filter(|side| !side.is_archived() && !side.is_busy());
        for side in at_rest {
            let own = side.latest_run_completed_at.as_deref().filter(|at| !at.is_empty()).or_else(
                || {
                    (side.needs_attention() || self.thread_completed_unseen.contains(&side.id))
                        .then_some(side.inbox_sort_timestamp())
                },
            );
            best = own.into_iter().chain(observed(&side.id)).fold(best, |a, b| a.max(b));
        }
        best
    }

    /// The classic list: every project's threads that pass the filter and the search.
    pub fn sidebar_folders(&self) -> SidebarFolders<'_> {
        let query = self.search.text.trim().to_ascii_lowercase();
        let archived = self.thread_filter == ThreadFilter::Archived;
        let source = if archived { &self.archived_threads } else { &self.threads };
        let side_chats = self.side_chats_by_parent();

        type Row<'a> = (&'a str, &'a ThreadShell);
        let mut folders: Vec<(&ProjectShell, Vec<Row<'_>>)> = self
            .projects
            .iter()
            .filter(|p| p.archived_at.is_none())
            .map(|p| (p, Vec::new()))
            .collect();
        let folder_of: HashMap<&str, usize> =
            folders.iter().enumerate().map(|(i, (p, _))| (p.id.as_str(), i)).collect();
        let mut other: Vec<Row<'_>> = Vec::new();

        for thread in source {
            let shown = thread.is_listed()
                && self.thread_visible_in_sidebar(&thread.id)
                && match self.thread_filter {
                    ThreadFilter::Active => !thread.is_archived() && !thread.is_settled(),
                    ThreadFilter::Settled => !thread.is_archived() && thread.is_settled(),
                    ThreadFilter::Archived => true,
                };
            if !shown {
                continue;
            }
            let folder = folder_of.get(thread.project_id.as_str()).copied();
            let active_prs = thread.active_pull_requests();
            let matches_term = |term: &str| {
                folder.is_some_and(|i| contains_ignore_ascii_case(&folders[i].0.title, term))
                    || contains_ignore_ascii_case(&thread.title, term)
                    || thread
                        .branch
                        .as_deref()
                        .is_some_and(|b| contains_ignore_ascii_case(b, term))
                    || contains_ignore_ascii_case(&thread.model_selection.model, term)
                    || active_prs.iter().any(|pr| {
                        let hash_num = format!("#{}", pr.number);
                        contains_ignore_ascii_case(&hash_num, term)
                            || contains_ignore_ascii_case(&pr.repository, term)
                            || pr
                                .title
                                .as_deref()
                                .is_some_and(|title| contains_ignore_ascii_case(title, term))
                    })
            };
            let matches = if query.is_empty() {
                true
            } else if query.contains(char::is_whitespace) {
                query.split_whitespace().all(matches_term)
            } else {
                matches_term(&query)
            };
            if !matches {
                continue;
            }
            let row = (self.inbox_time(thread, &side_chats), thread);
            match folder {
                Some(i) => folders[i].1.push(row),
                None => other.push(row),
            }
        }

        let newest_first = |rows: &mut Vec<Row<'_>>| {
            rows.sort_by(|(a_at, a), (b_at, b)| {
                (b.is_pinned(), b_at, &b.updated_at).cmp(&(a.is_pinned(), a_at, &a.updated_at))
            });
        };
        for (_, rows) in &mut folders {
            newest_first(rows);
        }
        newest_first(&mut other);
        folders.sort_by_cached_key(|(project, rows)| {
            let latest =
                rows.iter().map(|(at, _)| *at).max().unwrap_or(project.updated_at.as_str());
            Reverse((
                project.pinned_at.is_some(),
                !rows.is_empty(),
                latest.to_owned(),
                Reverse(project.id.clone()),
            ))
        });

        fn threads<'a>(rows: Vec<(&'a str, &'a ThreadShell)>) -> Vec<&'a ThreadShell> {
            rows.into_iter().map(|(_, t)| t).collect()
        }
        SidebarFolders {
            folders: folders.into_iter().map(|(p, rows)| (p, threads(rows))).collect(),
            other: threads(other),
        }
    }
}

#![forbid(unsafe_code)]

//! Picking what a new worktree starts from: a branch, or the head of a pull request. The draft
//! hero and Hub's New Work popup both offer it, for a project on different environments.

use std::collections::HashSet;

use rune::TextEdit;

use crate::protocol::{PullRequestEntry, ThreadShell, VcsRef};

/// The open menu, what is typed in it, and the highlighted row.
#[derive(Default)]
pub struct BasePicker {
    pub open: bool,
    pub search: TextEdit,
    pub cursor: usize,
}

impl BasePicker {
    /// Closes the menu and forgets what was typed in it.
    pub fn close(&mut self) {
        self.open = false;
        self.clear_search();
    }

    pub fn clear_search(&mut self) {
        self.search = TextEdit::new("");
        self.cursor = 0;
    }

    /// Opens the menu with an empty search that has the keyboard, or closes it. Whether it is
    /// open now.
    pub(super) fn toggle(&mut self) -> bool {
        self.open = !self.open;
        self.clear_search();
        self.search.focused = self.open;
        self.open
    }

    /// The branches among `candidates` that the search finds, or the first few without one.
    pub fn matching_branches(&self, candidates: Vec<String>) -> Vec<String> {
        let query = self.search.text.trim().to_ascii_lowercase();
        let shown = if query.is_empty() { 16 } else { usize::MAX };
        candidates
            .into_iter()
            .filter(|branch| branch.to_ascii_lowercase().contains(&query))
            .take(shown)
            .collect()
    }

    /// Whether the search is a pull request's number: `3892`, `#3892` or `pr 3892`.
    pub fn searches_pr_number(&self) -> bool {
        is_number(pr_number_query(&self.search.text.trim().to_ascii_lowercase()))
    }
}

/// A pull request whose head a worktree can start from.
pub struct BasePr {
    pub number: u64,
    pub title: String,
    pub head_branch: String,
    /// The Git ref that has the head's commits.
    pub base_ref: String,
    pub state: String,
    pub is_draft: bool,
}

impl BasePr {
    fn is_open(&self) -> bool {
        self.state.eq_ignore_ascii_case("open")
    }
}

/// How many pull requests the menu lists, and in which order.
pub(super) struct BasePrList {
    pub unsearched: usize,
    pub searched: usize,
    /// Lists open ones before others that match as well.
    pub open_first: bool,
}

/// What is left of a lowercase search without the `pr` or `#` before a number.
fn pr_number_query(query: &str) -> &str {
    query.strip_prefix("pr").unwrap_or(query).trim().trim_start_matches('#').trim()
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The best Git ref for a pull request's head: one that `refs` has, here or on `origin`, otherwise
/// the branch's own name.
pub(super) fn head_base_ref(refs: &[VcsRef], head_branch: &str) -> String {
    let head = head_branch.trim();
    let remote = format!("origin/{head}");
    let has = |name: &str| refs.iter().any(|r| r.name == name);
    if !has(head) && has(&remote) { remote } else { head.to_owned() }
}

/// The branches to offer: the current one, the default, the others in `refs`, and what the
/// project's pull requests merge into.
pub(super) fn base_ref_candidates<'a>(
    current: &'a str,
    refs: &'a [VcsRef],
    pr_bases: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    let defaults = refs.iter().filter(|r| r.is_default);
    let names = defaults.chain(refs).map(|r| r.name.as_str());
    let mut out: Vec<String> = Vec::new();
    for name in std::iter::once(current).chain(names).chain(pr_bases).chain(["main"]) {
        let name = name.trim();
        if !name.is_empty() && !out.iter().any(|seen| seen == name) {
            out.push(name.to_owned());
        }
    }
    out
}

/// The pull requests whose number, title or head branch matches `query`, best first: from the list
/// of pull requests, then those only linked to one of the project's threads.
pub(super) fn base_pr_matches<'a>(
    query: &str,
    refs: &[VcsRef],
    entries: impl Iterator<Item = &'a PullRequestEntry>,
    threads: impl Iterator<Item = &'a ThreadShell>,
    list: &BasePrList,
) -> Vec<BasePr> {
    let query = query.trim().to_ascii_lowercase();
    let number_query = pr_number_query(&query);
    let by_number = is_number(number_query);
    let rank = |pr: &BasePr| -> Option<u8> {
        if query.is_empty() {
            return pr.is_open().then_some(if pr.is_draft { 2 } else { 1 });
        }
        let number = pr.number.to_string();
        if by_number && number == number_query {
            Some(0)
        } else if by_number && number.starts_with(number_query) {
            Some(1)
        } else if by_number && number.contains(number_query) {
            Some(2)
        } else {
            let found = pr.head_branch.to_ascii_lowercase().contains(&query)
                || pr.title.to_ascii_lowercase().contains(&query)
                || format!("#{number}").contains(&query);
            found.then_some(3)
        }
    };

    let listed = entries.map(|pr| BasePr {
        number: pr.number,
        title: pr.title.trim().to_owned(),
        head_branch: pr.head_branch.trim().to_owned(),
        base_ref: head_base_ref(refs, &pr.head_branch),
        state: pr.state.clone(),
        is_draft: pr.is_draft,
    });
    let linked = threads.flat_map(ThreadShell::active_pull_requests).filter_map(|pr| {
        let head = pr.head_branch.as_deref()?;
        Some(BasePr {
            number: pr.number,
            title: pr.title.as_deref().unwrap_or("").trim().to_owned(),
            head_branch: head.trim().to_owned(),
            base_ref: head_base_ref(refs, head),
            state: pr.state.as_deref().unwrap_or("open").to_owned(),
            is_draft: pr.is_draft,
        })
    });

    let mut seen = HashSet::new();
    let mut matches: Vec<(u8, BasePr)> = listed
        .chain(linked)
        .filter(|pr| pr.number != 0 && !pr.head_branch.is_empty() && seen.insert(pr.number))
        .filter_map(|pr| Some((rank(&pr)?, pr)))
        .collect();
    matches.sort_by_key(|(rank, pr)| {
        (*rank, list.open_first && !pr.is_open(), std::cmp::Reverse(pr.number))
    });
    matches.truncate(if query.is_empty() { list.unsearched } else { list.searched });
    matches.into_iter().map(|(_, pr)| pr).collect()
}

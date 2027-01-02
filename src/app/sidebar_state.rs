#![forbid(unsafe_code)]

use super::types::contains_ignore_ascii_case;
use super::*;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{Key, TextEdit, Tx};
use uuid::Uuid;

use crate::client::ClientCommand;
use crate::protocol::{
    ThreadChange, ThreadSearchMatch, ThreadShell, TimelineItem, epoch_secs_now,
    iso8601_utc_from_epoch_secs, now_iso8601_utc, parse_iso8601_utc_ms, tomorrow_9am_iso8601_utc,
};

const MAX_GROUP_UNDO_STEPS: usize = 50;
pub const NEW_GROUP_INPUT_KEY: &str = "new-group-input";
pub const MAX_THREAD_GROUP_NAME_CHARS: usize = 80;

/// The name being typed for a new sidebar group, while its dialog is open.
pub struct NewGroupDialog {
    pub thread_id: String,
    pub input: TextEdit,
}

/// What submitting the New Group dialog would do for the current typed name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewGroupResolution {
    Empty,
    TooLong,
    AlreadyMember(crate::protocol::ThreadGroup),
    JoinExisting(crate::protocol::ThreadGroup),
    CreateNew(String),
}

fn push_capped<T>(stack: &mut Vec<T>, item: T, max_len: usize) {
    stack.push(item);
    if stack.len() > max_len {
        let overflow = stack.len() - max_len;
        stack.drain(0..overflow);
    }
}

fn resolve_section_insert_index(
    units: &[(SidebarReorderUnit, Vec<String>)],
    target: &SidebarDropTarget,
) -> Option<usize> {
    match target {
        SidebarDropTarget::SectionBoundary { at_start: true, .. } => Some(0),
        SidebarDropTarget::SectionBoundary {
            at_start: false, ..
        } => Some(units.len()),
        SidebarDropTarget::SectionSlot { unit, edge, .. } => {
            let pos = units.iter().position(|(u, _)| u == unit)?;
            Some(match edge {
                SidebarDropEdge::Before => pos,
                SidebarDropEdge::After => pos + 1,
            })
        }
        _ => None,
    }
}

/// Allocates fractional order keys for the unit at `slot_idx` strictly between its neighbors,
/// falling back to evenly spreading every thread in `all_section_ids`.
/// Returns `(assignments, rewrote_section)`.
fn allocate_unit_keys_or_spread(
    units: &[(SidebarReorderUnit, Vec<String>)],
    slot_idx: usize,
    all_section_ids: &[String],
    keys_by_id: &HashMap<String, Option<String>>,
    top_key: Option<&str>,
) -> (Vec<(String, String)>, bool) {
    let target_ids = &units[slot_idx].1;
    let before_unit = slot_idx.checked_sub(1).and_then(|i| units.get(i));
    let after_unit = units.get(slot_idx + 1);
    let unit_key = |u: Option<&(SidebarReorderUnit, Vec<String>)>| {
        u.and_then(|(_, m)| m.first())
            .and_then(|id| keys_by_id.get(id).and_then(Option::as_deref))
    };
    let before_key = unit_key(before_unit);
    let after_key = unit_key(after_unit);
    let before_usable = before_unit.is_none() || before_key.is_some();
    let after_usable = after_unit.is_none() || after_key.is_some();
    let target_set: HashSet<&str> = target_ids.iter().map(String::as_str).collect();
    let taken: HashSet<String> = keys_by_id
        .iter()
        .filter(|(id, _)| !target_set.contains(id.as_str()))
        .filter_map(|(_, k)| k.clone())
        .collect();
    if before_usable
        && after_usable
        && let Some(keys) = super::sidebar_order::order_keys_within(
            before_key,
            after_key,
            &taken,
            target_ids.len(),
            top_key,
        )
    {
        (target_ids.iter().cloned().zip(keys).collect(), false)
    } else {
        let spread = super::sidebar_order::generate_section_spread_keys(
            all_section_ids.len(),
            &HashSet::new(),
            top_key,
        );
        (all_section_ids.iter().cloned().zip(spread).collect(), true)
    }
}

/// The order of the Working shelf.
pub fn latest_working_first(a: &ThreadShell, b: &ThreadShell) -> std::cmp::Ordering {
    b.working_sort_timestamp().cmp(a.working_sort_timestamp()).then_with(|| a.id.cmp(&b.id))
}

/// The order of the Snoozed shelf.
pub fn next_to_wake_first(a: &ThreadShell, b: &ThreadShell) -> std::cmp::Ordering {
    a.snoozed_until
        .as_deref()
        .unwrap_or("")
        .cmp(b.snoozed_until.as_deref().unwrap_or(""))
        .then_with(|| a.id.cmp(&b.id))
}

/// The order of the Settled shelf.
pub fn latest_settled_first(a: &ThreadShell, b: &ThreadShell) -> std::cmp::Ordering {
    b.settled_sort_timestamp().cmp(a.settled_sort_timestamp()).then_with(|| a.id.cmp(&b.id))
}

impl AppState {
    pub fn toggle_boring_sidebar(&mut self) {
        self.boring_sidebar_enabled = !self.boring_sidebar_enabled;
        self.persisted.boring_sidebar_enabled = self.boring_sidebar_enabled;
        self.project_scope_menu_open = false;
        self.save_persisted();
    }

    pub fn toggle_working_shelf_enabled(&mut self) {
        self.working_shelf_enabled = !self.working_shelf_enabled;
        self.persisted.working_shelf_enabled = self.working_shelf_enabled;
        self.save_persisted();
    }

    pub fn toggle_working_shelf(&mut self) {
        self.working_shelf_open = !self.working_shelf_open;
    }

    pub fn toggle_parent_side_chats_expanded(&mut self, parent_id: &str) {
        toggle_set(&mut self.expanded_side_chat_parents, parent_id);
    }

    pub fn toggle_parent_side_chats_collapsed(&mut self, parent_id: &str) {
        if !self.collapsed_side_chat_parents.remove(parent_id) {
            self.collapsed_side_chat_parents.insert(parent_id.to_owned());
            self.expanded_side_chat_parents.remove(parent_id);
        }
    }

    pub fn is_parent_side_chats_collapsed(&self, parent_id: &str) -> bool {
        self.collapsed_side_chat_parents.contains(parent_id)
    }

    pub fn thread_by_id(&self, id: &str) -> Option<&ThreadShell> {
        let slot = {
            let mut cache = self.entity_cache.borrow_mut();
            self.refresh_thread_idx_cache(&mut cache);
            cache
                .thread_idx
                .get(id)
                .copied()
                .map(|i| (false, i))
                .or_else(|| cache.archived_idx.get(id).copied().map(|i| (true, i)))
        }?;
        if slot.0 {
            self.archived_threads.get(slot.1)
        } else {
            self.threads.get(slot.1)
        }
    }

    pub fn thread_by_id_mut(&mut self, id: &str) -> Option<&mut ThreadShell> {
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == id) {
            return Some(t);
        }
        self.archived_threads.iter_mut().find(|t| t.id == id)
    }

    pub fn retry_load_thread(&mut self, thread_id: &str, is_side_chat: bool) {
        self.clear_error_banner();
        if !self.connection.is_live() {
            return;
        }
        if is_side_chat {
            self.subscribe_side_thread(thread_id, true);
        } else {
            self.loading_threads.insert(thread_id.to_owned());
            if self.send_live(ClientCommand::ReloadThread(thread_id.to_owned())) {
                self.thread_sequences.remove(thread_id);
            }
        }
    }

    pub fn set_scoped_project(&mut self, project_id: Option<String>) {
        self.project_scope_menu_open = false;
        if let Some(pid) = project_id.as_deref()
            && let Some(idx) = self.projects.iter().position(|p| p.id == pid)
        {
            self.new_thread_project_idx = idx;
        }
        if self.scoped_project_id != project_id {
            self.scoped_project_id = project_id;
            self.thread_search_last_dispatched.clear();
            self.search_cursor = None;
            self.sync_sidebar_search();
        }
    }

    pub fn toggle_group_collapsed(&mut self, key: &str) {
        toggle_set(&mut self.collapsed_groups, key);
    }

    pub fn toggle_snoozed_shelf(&mut self) {
        self.snoozed_shelf_open = !self.snoozed_shelf_open;
    }

    /// Number of older settled threads still unloaded on the server for the current project scope.
    pub fn unloaded_older_settled_count(&self) -> usize {
        if self.older_settled_exhausted
            && self.older_settled_cursor_scope == self.scoped_project_id
        {
            return 0;
        }
        let Some(summary) = self.older_settled.as_ref() else {
            return 0;
        };
        let total_on_server: usize = summary
            .counts
            .iter()
            .filter(|c| {
                self.scoped_project_id
                    .as_deref()
                    .is_none_or(|scope| scope == c.project_id)
            })
            .map(|c| c.count)
            .sum();
        if total_on_server == 0 {
            return 0;
        }
        let before_ms = parse_iso8601_utc_ms(&summary.before);
        // Match upstream `ProjectionStore.ts:15245-15268`: only manually settled top-level threads
        // (`settledOverride = 'settled'` and non-delegated) belong to the older-settled window.
        let already_loaded = self
            .threads
            .iter()
            .filter(|t| {
                t.is_listed()
                    && !t.is_archived()
                    && t.settled_override.as_deref() == Some("settled")
                    && !t.delegated_from
                    && self
                        .scoped_project_id
                        .as_deref()
                        .is_none_or(|scope| scope == t.project_id)
                    && t.settled_at
                        .as_deref()
                        .and_then(parse_iso8601_utc_ms)
                        .zip(before_ms)
                        .is_some_and(|(settled_ms, cut_ms)| settled_ms < cut_ms)
            })
            .count();
        total_on_server.saturating_sub(already_loaded)
    }

    pub fn load_older_settled_threads(&mut self) {
        if self.older_settled_loading || !self.connection.is_live() {
            return;
        }
        if self.older_settled_cursor_scope != self.scoped_project_id {
            self.older_settled_cursor = None;
            self.older_settled_exhausted = false;
            self.older_settled_error = None;
            self.older_settled_cursor_scope = self.scoped_project_id.clone();
        }
        if self.older_settled_exhausted {
            return;
        }
        let Some(summary) = self.older_settled.as_ref() else {
            return;
        };
        // Explicit paging frontier initialized from `summary.before` (with no thread ID) and
        // advanced only by actual paged responses, matching upstream `olderSettledThreads.ts` so
        // ancient pinned/snoozed/parent rows retained in the shell snapshot never skip history.
        let (cursor_settled_at, cursor_thread_id) = self
            .older_settled_cursor
            .clone()
            .unwrap_or_else(|| (summary.before.clone(), None));
        let project_ids = self.scoped_project_id.clone().map(|p| vec![p]);
        self.older_settled_loading = true;
        self.older_settled_error = None;
        self.send_live(ClientCommand::LoadOlderSettledThreads {
            before_settled_at: cursor_settled_at,
            before_thread_id: cursor_thread_id,
            project_ids,
            limit: 25,
        });
    }

    pub fn toggle_settled_shelf(&mut self) {
        self.settled_shelf_open = !self.settled_shelf_open;
        if self.settled_shelf_open && self.unloaded_older_settled_count() > 0 {
            let loaded_settled = self
                .threads
                .iter()
                .filter(|t| {
                    t.is_listed()
                        && !t.is_archived()
                        && t.is_settled()
                        && self
                            .scoped_project_id
                            .as_deref()
                            .is_none_or(|scope| scope == t.project_id)
                })
                .count();
            if loaded_settled < self.settled_visible_limit {
                self.load_older_settled_threads();
            }
        }
    }

    pub fn show_more_settled(&mut self) {
        self.settled_visible_limit = self.settled_visible_limit.saturating_add(25);
        if self.unloaded_older_settled_count() > 0 || self.older_settled_error.is_some() {
            let loaded_settled = self
                .threads
                .iter()
                .filter(|t| {
                    t.is_listed()
                        && !t.is_archived()
                        && t.is_settled()
                        && self
                            .scoped_project_id
                            .as_deref()
                            .is_none_or(|scope| scope == t.project_id)
                })
                .count();
            if loaded_settled < self.settled_visible_limit || self.older_settled_error.is_some() {
                self.load_older_settled_threads();
            }
        }
    }

    pub fn toggle_archived_shelf(&mut self) {
        self.archived_shelf_open = !self.archived_shelf_open;
        if self.archived_shelf_open {
            self.send_live(ClientCommand::LoadArchivedThreads);
        }
    }

    pub(super) fn thread_matches_query_with_projects(
        &self,
        thread: &ThreadShell,
        query_lower: &str,
        project_titles: &HashMap<&str, &str>,
    ) -> bool {
        if !thread.is_listed() || !self.thread_visible_in_sidebar(&thread.id) {
            return false;
        }
        if let Some(scope_id) = self.scoped_project_id.as_deref()
            && thread.project_id != scope_id
        {
            return false;
        }
        if query_lower.is_empty() {
            return true;
        }
        let project_title = project_titles.get(thread.project_id.as_str()).copied();
        let active_prs = thread.active_pull_requests();
        let matches_term = |term: &str| {
            project_title.is_some_and(|title| contains_ignore_ascii_case(title, term))
                || contains_ignore_ascii_case(&thread.title, term)
                || thread
                    .branch
                    .as_deref()
                    .is_some_and(|b| contains_ignore_ascii_case(b, term))
                || thread
                    .group
                    .as_ref()
                    .is_some_and(|g| contains_ignore_ascii_case(&g.name, term))
                || contains_ignore_ascii_case(&thread.model_selection.model, term)
                || active_prs.iter().any(|pr| {
                    let num_str = pr.number.to_string();
                    let hash_num = format!("#{num_str}");
                    contains_ignore_ascii_case(&hash_num, term)
                        || contains_ignore_ascii_case(&pr.repository, term)
                        || pr
                            .title
                            .as_deref()
                            .is_some_and(|t| contains_ignore_ascii_case(t, term))
                })
        };
        if query_lower.contains(char::is_whitespace) {
            query_lower.split_whitespace().all(matches_term)
        } else {
            matches_term(query_lower)
        }
    }

    /// Single-pass partitioning of all threads into sidebar buckets (Pinned, Active, Working,
    /// Snoozed, Settled, Archived) with pre-indexed project lookup so sidebar renders scan
    /// `self.threads` once instead of six times.
    pub fn partition_lab_threads(&self) -> LabSidebarPartitions<'_> {
        let query_lower = self.search.text.trim().to_ascii_lowercase();
        let project_titles: HashMap<&str, &str> = self
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.title.as_str()))
            .collect();
        let side_chats = self.side_chats_by_parent();
        let asks = self.child_asks();

        let mut pinned = Vec::new();
        let mut active = Vec::new();
        let mut working = Vec::new();
        let mut snoozed = Vec::new();
        let mut settled = Vec::new();

        for t in &self.threads {
            if t.is_archived() || !self.thread_matches_query_with_projects(t, &query_lower, &project_titles) {
                continue;
            }
            if t.is_settled() {
                settled.push(t);
            } else if t.is_snoozed() {
                snoozed.push(t);
            } else if t.is_pinned() {
                pinned.push(t);
            } else if self.is_working_quietly(t) && !asks.contains_key(t.id.as_str()) {
                working.push(t);
            } else {
                active.push((self.inbox_time(t, &side_chats), t));
            }
        }

        Self::sort_pinned_lab_threads(&mut pinned);
        let mut active: Vec<&ThreadShell> = active.into_iter().map(|(_, t)| t).collect();
        let active_places =
            self.sort_active_lab_threads_with_side_chats(&mut active, &side_chats, &asks);
        working.sort_by(|a, b| latest_working_first(a, b));
        snoozed.sort_by(|a, b| next_to_wake_first(a, b));
        settled.sort_by(|a, b| latest_settled_first(a, b));

        let mut archived: Vec<&ThreadShell> = self
            .archived_threads
            .iter()
            .filter(|t| self.thread_matches_query_with_projects(t, &query_lower, &project_titles))
            .collect();
        archived.sort_by(|a, b| {
            b.archived_at
                .as_deref()
                .unwrap_or(b.updated_at.as_str())
                .cmp(a.archived_at.as_deref().unwrap_or(a.updated_at.as_str()))
                .then_with(|| a.id.cmp(&b.id))
        });

        LabSidebarPartitions {
            pinned,
            active,
            active_places,
            working,
            snoozed,
            settled,
            archived,
        }
    }

    pub(super) fn is_in_working_shelf(&self, t: &ThreadShell) -> bool {
        self.is_working_quietly(t) && self.child_ask_for(&t.id).is_none()
    }

    /// Whether a thread is running and asks nothing itself. A child of it still might.
    pub(super) fn is_working_quietly(&self, t: &ThreadShell) -> bool {
        self.working_shelf_enabled
            && !self.boring_sidebar_enabled
            && t.is_working_or_waiting()
            && !t.needs_attention()
    }

    /// Computes the window title matching Electron's `resolveWindowTitle` (`project / thread`)
    /// so macOS Mission Control, App Exposé, Stage Manager, and window previews show project + title.
    pub fn resolved_window_title(&self) -> String {
        match self.active_tab {
            WorkspaceTab::Master => "Hub — r3".to_owned(),
            WorkspaceTab::PullRequests => "Pull requests — r3".to_owned(),
            WorkspaceTab::Automations => "Automations — r3".to_owned(),
            WorkspaceTab::Usage => "Usage — r3".to_owned(),
            WorkspaceTab::Panel => format!("{} — r3", self.panel_page_title()),
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                let Some(thr) = self.active_thread() else {
                    return "r3".to_owned();
                };
                let title = thr.title.trim();
                if title.is_empty() {
                    return "r3".to_owned();
                }
                if let Some(proj) = self
                    .project_for(&thr.project_id)
                    .map(|p| p.title.trim())
                    .filter(|p| !p.is_empty())
                {
                    format!("{proj} / {title}")
                } else {
                    title.to_owned()
                }
            }
        }
    }

    pub fn sync_window_title(&mut self) {
        if self.active_tab != WorkspaceTab::Panel {
            let tg = self.threads.rev();
            let ag = self.archived_threads.rev();
            let pg = self.projects.rev();
            if self.window_title_cache_key.as_ref().is_some_and(
                |(tab, sel, prev_tg, prev_ag, prev_pg)| {
                    *tab == self.active_tab
                        && sel.as_deref() == self.selected_thread.as_deref()
                        && *prev_tg == tg
                        && *prev_ag == ag
                        && *prev_pg == pg
                },
            ) {
                return;
            }
            self.window_title_cache_key =
                Some((self.active_tab, self.selected_thread.clone(), tg, ag, pg));
        } else {
            self.window_title_cache_key = None;
        }
        let unchanged = match self.active_tab {
            WorkspaceTab::Master => self.last_window_title == "Hub — r3",
            WorkspaceTab::PullRequests => self.last_window_title == "Pull requests — r3",
            WorkspaceTab::Automations => self.last_window_title == "Automations — r3",
            WorkspaceTab::Usage => self.last_window_title == "Usage — r3",
            WorkspaceTab::Panel => false,
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files => {
                match self.active_thread() {
                    None => self.last_window_title == "r3",
                    Some(thr) => {
                        let title = thr.title.trim();
                        if title.is_empty() {
                            self.last_window_title == "r3"
                        } else if let Some(proj) = self
                            .project_for(&thr.project_id)
                            .map(|p| p.title.trim())
                            .filter(|p| !p.is_empty())
                        {
                            self.last_window_title
                                .strip_prefix(proj)
                                .and_then(|rest| rest.strip_prefix(" / "))
                                == Some(title)
                        } else {
                            self.last_window_title == title
                        }
                    }
                }
            }
        };
        if unchanged {
            return;
        }
        let next = self.resolved_window_title();
        if next != self.last_window_title {
            self.last_window_title = next.clone();
            crate::webview::set_window_title(&next);
        }
    }

    /// Sorts Pinned threads by fractional `pin_order_key` (keyed ascending first, then keyless by
    /// `pinned_at` descending), keeping each group anchored at its lead member's key so grouped
    /// rows stay contiguous and reorderable as a unit (matching Electron's `sortPinnedThreadsByOrderKey`).
    fn sort_pinned_lab_threads(list: &mut [&ThreadShell]) {
        if list.len() < 2 {
            return;
        }
        let mut group_anchor_key: HashMap<&str, String> = HashMap::new();
        let mut group_anchor_pinned_at: HashMap<&str, &str> = HashMap::new();
        for t in list.iter() {
            if let Some(g) = t.group.as_ref()
                && !g.id.is_empty()
            {
                if let Some(key) = t.pin_order_key.as_deref().filter(|k| !k.is_empty()) {
                    group_anchor_key
                        .entry(g.id.as_str())
                        .and_modify(|cur| {
                            if key < cur.as_str() {
                                *cur = key.to_owned();
                            }
                        })
                        .or_insert_with(|| key.to_owned());
                }
                let pat = t.pinned_at.as_deref().unwrap_or("");
                group_anchor_pinned_at
                    .entry(g.id.as_str())
                    .and_modify(|cur| {
                        if pat > *cur {
                            *cur = pat;
                        }
                    })
                    .or_insert(pat);
            }
        }
        list.sort_by(|a, b| {
            let a_gid = a.group.as_ref().map(|g| g.id.as_str()).filter(|id| !id.is_empty());
            let b_gid = b.group.as_ref().map(|g| g.id.as_str()).filter(|id| !id.is_empty());
            let a_own_key = a.pin_order_key.as_deref().filter(|k| !k.is_empty());
            let b_own_key = b.pin_order_key.as_deref().filter(|k| !k.is_empty());
            let a_place_key = a_gid
                .and_then(|gid| group_anchor_key.get(gid).map(String::as_str))
                .or(a_own_key);
            let b_place_key = b_gid
                .and_then(|gid| group_anchor_key.get(gid).map(String::as_str))
                .or(b_own_key);
            let place_ord = match (a_place_key, b_place_key) {
                (Some(ak), Some(bk)) => ak.cmp(bk),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => {
                    let a_pat = a_gid
                        .and_then(|gid| group_anchor_pinned_at.get(gid).copied())
                        .unwrap_or_else(|| a.pinned_at.as_deref().unwrap_or(""));
                    let b_pat = b_gid
                        .and_then(|gid| group_anchor_pinned_at.get(gid).copied())
                        .unwrap_or_else(|| b.pinned_at.as_deref().unwrap_or(""));
                    b_pat.cmp(a_pat)
                }
            };
            place_ord
                .then_with(|| a_gid.unwrap_or("").cmp(b_gid.unwrap_or("")))
                .then_with(|| match (a_own_key, b_own_key) {
                    (Some(ak), Some(bk)) => ak.cmp(bk),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => b
                        .pinned_at
                        .as_deref()
                        .unwrap_or("")
                        .cmp(a.pinned_at.as_deref().unwrap_or("")),
                })
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    /// Computes a thread's stable inbox sort key matching Electron's `inboxThreadSortKey`
    /// (`threadInbox.ts`): honors explicit `active_order_key` when stamped at or after the thread's
    /// latest return timestamp, otherwise uses `active_order_key_at(returned_ms)`.
    pub(super) fn inbox_thread_sort_key_with_side_chats(
        &self,
        t: &ThreadShell,
        side_chats: &HashMap<&str, Vec<&ThreadShell>>,
    ) -> String {
        const ORDER_CLOCK_SKEW_MS: i64 = 60_000;
        let returned_ms = parse_iso8601_utc_ms(self.inbox_time(t, side_chats)).unwrap_or(0);
        if let Some(order_key) = t.active_order_key.as_deref().filter(|k| !k.is_empty())
            && let Some(ordered_ms) = t.active_order_at.as_deref().and_then(parse_iso8601_utc_ms)
            && returned_ms <= ordered_ms
        {
            let top = super::sidebar_order::active_order_key_at(
                ordered_ms.saturating_add(ORDER_CLOCK_SKEW_MS),
            );
            return if order_key < top.as_str() {
                top
            } else {
                order_key.to_owned()
            };
        }
        super::sidebar_order::active_order_key_at(returned_ms)
    }

    /// Sorts Active inbox threads with Electron-style group-context stability (`threadSort.ts`):
    /// every thread group holds its place across ALL unarchived non-working members (including
    /// settled and snoozed members), so clicking Settle or Snooze on a group's most recent member
    /// never causes the remaining group to teleport down the sidebar — while still honoring
    /// explicit manual reorders stamped after earlier settled/snoozed activity.
    ///
    /// Returns the key each thread holds its place by.
    fn sort_active_lab_threads_with_side_chats(
        &self,
        list: &mut [&ThreadShell],
        side_chats: &HashMap<&str, Vec<&ThreadShell>>,
        asks: &HashMap<&str, &ThreadShell>,
    ) -> Vec<String> {
        let active_ids: HashSet<&str> = list.iter().map(|t| t.id.as_str()).collect();
        let mut latest_group_reorder_ms: HashMap<&str, i64> = HashMap::new();
        for t in list.iter() {
            if let Some(g) = t.group.as_ref()
                && !g.id.is_empty()
                && t.active_order_key.as_deref().is_some_and(|k| !k.is_empty())
                && let Some(ordered_ms) =
                    t.active_order_at.as_deref().and_then(parse_iso8601_utc_ms)
            {
                let returned_ms =
                    parse_iso8601_utc_ms(self.inbox_time(t, side_chats)).unwrap_or(0);
                if returned_ms <= ordered_ms {
                    latest_group_reorder_ms
                        .entry(g.id.as_str())
                        .and_modify(|cur| *cur = (*cur).max(ordered_ms))
                        .or_insert(ordered_ms);
                }
            }
        }
        let mut group_anchor_key: HashMap<&str, String> = HashMap::new();
        for t in &self.threads {
            let in_working = self.is_working_quietly(t) && !asks.contains_key(t.id.as_str());
            if t.is_archived()
                || !t.is_listed()
                || !self.thread_visible_in_sidebar(&t.id)
                || in_working
                || t.is_pinned()
            {
                continue;
            }
            if let Some(g) = t.group.as_ref()
                && !g.id.is_empty()
            {
                if !active_ids.contains(t.id.as_str())
                    && let Some(&reordered_ms) = latest_group_reorder_ms.get(g.id.as_str())
                {
                    let returned_ms =
                        parse_iso8601_utc_ms(self.inbox_time(t, side_chats)).unwrap_or(0);
                    if returned_ms <= reordered_ms {
                        continue;
                    }
                }
                let key = self.inbox_thread_sort_key_with_side_chats(t, side_chats);
                group_anchor_key
                    .entry(g.id.as_str())
                    .and_modify(|cur| {
                        if key < *cur {
                            *cur = key.clone();
                        }
                    })
                    .or_insert(key);
            }
        }
        let thread_keys: HashMap<&str, String> = list
            .iter()
            .map(|t| (t.id.as_str(), self.inbox_thread_sort_key_with_side_chats(t, side_chats)))
            .collect();
        list.sort_by(|a, b| {
            let a_own = thread_keys.get(a.id.as_str()).map(String::as_str).unwrap_or("");
            let b_own = thread_keys.get(b.id.as_str()).map(String::as_str).unwrap_or("");
            let a_gid = a.group.as_ref().map(|g| g.id.as_str()).filter(|id| !id.is_empty());
            let b_gid = b.group.as_ref().map(|g| g.id.as_str()).filter(|id| !id.is_empty());
            let a_place = a_gid
                .and_then(|gid| group_anchor_key.get(gid).map(String::as_str))
                .unwrap_or(a_own);
            let b_place = b_gid
                .and_then(|gid| group_anchor_key.get(gid).map(String::as_str))
                .unwrap_or(b_own);
            a_place
                .cmp(b_place)
                .then_with(|| a_gid.unwrap_or("").cmp(b_gid.unwrap_or("")))
                .then_with(|| a_own.cmp(b_own))
                .then_with(|| a.id.cmp(&b.id))
        });
        list.iter()
            .map(|t| {
                let group = t.group.as_ref().and_then(|g| group_anchor_key.get(g.id.as_str()));
                group.or_else(|| thread_keys.get(t.id.as_str())).cloned().unwrap_or_default()
            })
            .collect()
    }

    /// Inbox threads: done, ready, or needing you.
    /// Uses context-stable inbox sort keys so settling a group member never reshuffles its group.
    #[cfg(any(test, debug_assertions))]
    pub fn lab_active_threads(&self) -> Vec<&ThreadShell> {
        self.partition_lab_threads().active
    }

    /// Threads in the inbox that wait on you, themselves or through a subagent or side chat,
    /// across the focused environment and all other simultaneously connected environments.
    pub fn threads_waiting_on_user(&self) -> usize {
        self.ensure_child_asks_cache();
        let mut active = self.entity_cache.borrow().waiting_on_user_count;
        if let Some(master) = self.master_thread()
            && master.is_in_inbox()
            && (master.is_waiting_on_user()
                || master.has_unseen_permission_denial()
                || self.child_ask_for(&master.id).is_some())
        {
            active = active.saturating_sub(1);
        }
        let elsewhere: usize = self
            .other_servers
            .list()
            .iter()
            .filter(|o| o.reach == super::Reach::Live)
            .map(|o| {
                let other_master = self.persisted.master_threads.get(&o.id).map(String::as_str);
                let asks = super::sidebar_index::child_asks_among(&o.threads);
                o.threads
                    .iter()
                    .filter(|t| {
                        other_master != Some(t.id.as_str())
                            && t.is_in_inbox()
                            && (t.needs_attention()
                                || t.has_unseen_permission_denial()
                                || asks.contains_key(t.id.as_str()))
                    })
                    .count()
            })
            .sum();
        active + elsewhere
    }

    pub fn on_threads_page(&self) -> bool {
        matches!(
            self.active_tab,
            WorkspaceTab::Chat | WorkspaceTab::Diff | WorkspaceTab::Files
        )
    }

    /// Whether the consolidated Hub workspace (Hub Feed or an open Thread) is active.
    pub fn on_hub_workspace(&self) -> bool {
        self.active_tab == WorkspaceTab::Master || self.on_threads_page()
    }

    /// Whether the collapsible thread sidebar is available on the current page.
    /// Consolidated Hub keeps the sidebar available alongside both Hub Feed and open Threads.
    pub fn shows_sidebar(&self) -> bool {
        self.on_hub_workspace() && !self.needs_connection()
    }

    /// Whether the full-width top Hub status ribbon is shown above the sidebar and main pane.
    pub fn shows_hub_status_ribbon(&self) -> bool {
        self.on_hub_workspace() && !self.needs_connection()
    }

    pub fn needs_connection(&self) -> bool {
        self.threads.is_empty() && !self.connection.is_live()
    }

    /// Active sidebar pane for the current page: Hub starts collapsed while Thread pages start open.
    pub fn active_sidebar_pane(&self) -> &PaneState {
        if self.active_tab == WorkspaceTab::Master {
            &self.hub_sidebar
        } else {
            &self.sidebar
        }
    }

    pub fn active_sidebar_pane_mut(&mut self) -> &mut PaneState {
        if self.active_tab == WorkspaceTab::Master {
            &mut self.hub_sidebar
        } else {
            &mut self.sidebar
        }
    }

    /// Keeps both Hub and Thread sidebar panes at the same user-dragged / custom width.
    pub fn sync_sidebar_width(&mut self, width: f32) {
        self.sidebar.set_width(width);
        self.hub_sidebar.set_width(width);
    }

    pub fn is_thread_list_visible(&self) -> bool {
        self.shows_sidebar() && self.active_sidebar_pane().is_open()
    }

    pub fn toggle_thread_list(&mut self) {
        self.clear_active_tooltip();
        if self.needs_connection() {
            self.switch_tab(WorkspaceTab::Chat);
            return;
        }
        if self.shows_sidebar() {
            self.active_sidebar_pane_mut().toggle();
        } else {
            self.show_thread_list();
        }
    }

    pub(super) fn show_thread_list(&mut self) {
        if !self.shows_sidebar() {
            self.switch_tab(WorkspaceTab::Chat);
        }
        self.active_sidebar_pane_mut().set_open(true);
    }

    pub(super) fn focus_thread_search(&mut self, tx: &mut Tx) {
        if self.needs_connection() {
            self.open_modal(ActiveModal::Connect);
            return;
        }
        self.show_thread_list();
        self.pending_focus_key = None;
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.composer.focused = false;
        self.master.input.focused = false;
        for layer in &mut self.master_feed.sheet_stack {
            layer.reply_input.focused = false;
        }
        for edit in self.side_chat_composers.values_mut() {
            edit.focused = false;
        }
        self.apply_pending_layout_effects(tx);
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.composer.focused = false;
        self.master.input.focused = false;
        self.search.focused = true;
        tx.focus("thread-search", true);
    }

    /// Threads in the `Working` shelf.
    #[cfg(test)]
    pub fn lab_working_threads(&self) -> Vec<&ThreadShell> {
        self.partition_lab_threads().working
    }

    pub fn active_thread_history(&self) -> Option<&ThreadHistoryState> {
        let tid = self.selected_thread.as_deref()?;
        self.thread_history.get(tid)
    }

    pub fn load_earlier_messages(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        let Some(state) = self.thread_history.get_mut(&tid) else {
            return;
        };
        if state.loading || !state.has_more {
            return;
        }
        let Some(cursor) = state.cursor.clone() else {
            state.has_more = false;
            return;
        };
        state.loading = true;
        state.error = None;
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.send(ClientCommand::LoadThreadHistoryPage {
                thread_id: tid,
                cursor,
            });
        }
    }

    pub fn maybe_auto_load_earlier_messages(&mut self) -> bool {
        if !self.timeline_near_top
            || self.timeline_at_bottom
            || self.pending_scroll_to_bottom_instant
            || self.pending_restore_scroll.is_some()
        {
            return false;
        }
        let can_auto_load = self
            .active_thread_history()
            .is_some_and(|h| h.has_more && !h.loading && h.error.is_none());
        if can_auto_load {
            self.load_earlier_messages();
            true
        } else {
            false
        }
    }

    /// Saves a non-empty search query into persisted recent search history (newest first, max 12).
    pub fn remember_search_query(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        self.persisted
            .recent_searches
            .retain(|q| !q.eq_ignore_ascii_case(trimmed));
        self.persisted
            .recent_searches
            .insert(0, trimmed.to_owned());
        self.persisted.recent_searches.truncate(12);
        self.save_persisted();
    }

    pub fn clear_recent_searches(&mut self) {
        self.persisted.recent_searches.clear();
        self.search_cursor = None;
        self.search_history_open = false;
        self.save_persisted();
    }

    pub fn remove_recent_search(&mut self, query: &str) {
        self.search_cursor = None;
        self.persisted
            .recent_searches
            .retain(|q| !q.eq_ignore_ascii_case(query));
        self.save_persisted();
    }

    pub fn apply_recent_search(&mut self, query: &str) {
        self.search_cursor = None;
        self.search = TextEdit::new(query);
        self.search.focused = true;
        self.search_history_open = false;
        self.sync_sidebar_search();
    }

    fn reset_thread_search_state(&mut self, count_dispatched: bool) -> bool {
        let pooled_had = self.other_servers.list().iter().any(|o| {
            o.live.thread_search_pending
                || !o.live.thread_search_matches.is_empty()
                || !o.live.thread_search_extra_threads.is_empty()
        });
        let had = pooled_had
            || self.thread_search_pending
            || self.thread_search_error.is_some()
            || (count_dispatched && !self.thread_search_last_dispatched.is_empty())
            || !self.thread_search_matches.is_empty()
            || !self.thread_search_extra_threads.is_empty();
        self.thread_search_last_dispatched.clear();
        self.thread_search_pending = false;
        self.thread_search_error = None;
        self.thread_search_matches.clear();
        self.thread_search_extra_threads.clear();
        if pooled_had {
            for other in self.other_servers.list_mut() {
                other.live.thread_search_pending = false;
                other.live.thread_search_matches.clear();
                other.live.thread_search_extra_threads.clear();
            }
        }
        had
    }

    pub fn clear_sidebar_search(&mut self) {
        let current = self.search.text.clone();
        self.remember_search_query(&current);
        self.search = TextEdit::new("");
        self.search_cursor = None;
        self.search_status_filter = SearchStatusFilter::All;
        self.search_history_open = false;
        self.reset_thread_search_state(false);
    }

    /// Opens a thread that was found, at the message that matched if one did.
    pub fn open_search_result(&mut self, id: String, tx: &mut Tx) {
        self.remember_search_query(&self.search.text.clone());
        self.search.focused = false;
        self.search_cursor = None;
        let extra = self.thread_search_extra_threads.iter().any(|t| t.id == id);
        if self.thread_by_id(&id).is_none()
            && !extra
            && let Some((server, _)) = self.other_servers.find_thread(&id)
        {
            let matched_msg_id = server
                .live
                .thread_search_matches
                .get(&id)
                .and_then(|m| m.message_id.clone())
                .filter(|m| !m.is_empty());
            let server = server.id.clone();
            self.open_thread_elsewhere(&server, &id);
            if let Some(message_id) = matched_msg_id {
                self.pending_message_jump = Some(crate::app::MessageJump {
                    thread_id: id,
                    message_id,
                    pages: 0,
                });
            }
            self.apply_pending_layout_effects(tx);
            return;
        }
        let message_id = self
            .thread_search_matches
            .get(&id)
            .and_then(|m| m.message_id.clone())
            .filter(|message_id| !message_id.is_empty());
        self.select_thread(id.clone());
        self.pending_message_jump = message_id.map(|message_id| crate::app::MessageJump {
            thread_id: id,
            message_id,
            pages: 0,
        });
        self.apply_pending_layout_effects(tx);
    }

    /// Scrolls to the message a search result named, loading earlier parts of the conversation
    /// until it turns up.
    pub(super) fn resolve_message_jump(&mut self, now: Instant, tx: &mut Tx) -> bool {
        /// About as far back as anyone waits for.
        const MAX_PAGES: usize = 40;
        let Some(jump) = self.pending_message_jump.clone() else {
            return false;
        };
        if self.selected_thread.as_ref() != Some(&jump.thread_id) {
            self.pending_message_jump = None;
            return false;
        }
        let mut turn = None;
        let mut found = None;
        for item in self.active_timeline() {
            if let TimelineItem::UserMessage { id, .. } = item {
                turn = Some(id.clone());
            }
            let is_message = match item {
                TimelineItem::UserMessage { message_id, .. }
                | TimelineItem::AssistantMessage { message_id, .. } => *message_id == jump.message_id,
                _ => false,
            };
            if is_message || item.id() == jump.message_id {
                found = Some(item.id().to_owned());
                break;
            }
        }
        if let Some(item_id) = found {
            self.pending_message_jump = None;
            self.minimap_active_turn_id = None;
            self.timeline_away_from_bottom = true;
            self.timeline_at_bottom = false;
            self.pending_scroll_to_bottom = false;
            self.pending_scroll_to_bottom_instant = false;
            self.pending_restore_scroll = None;
            *self.scroll_restore_guard.borrow_mut() = None;
            *self.scroll_bottom_glide_guard.borrow_mut() = None;
            let row = turn.map_or_else(
                || "timeline-orphan-lead".to_owned(),
                |turn_id| format!("turn/{turn_id}"),
            );
            tx.release_stick_bottom(self.active_timeline_scroll_key());
            self.pending_scroll_to_key = Some((row, THREAD_FIND_MATCH_TOP));
            // The turn has to be on screen before anything inside it can be scrolled to.
            self.pending_scroll_to_subkey = Some(flash_key(&item_id));
            self.flashed_item = Some((item_id, now + FLASH_SHOWN_FOR));
            tx.wake_after(FLASH_SHOWN_FOR + Duration::from_millis(20));
            return true;
        }
        let history = self.thread_history.get(&jump.thread_id);
        if self.loading_threads.contains(&jump.thread_id) || history.is_some_and(|h| h.loading) {
            return false;
        }
        let more = history.is_some_and(|h| h.has_more && h.error.is_none());
        if more && jump.pages < MAX_PAGES && self.connection.is_live() {
            self.pending_message_jump = Some(crate::app::MessageJump { pages: jump.pages + 1, ..jump });
            self.load_earlier_messages();
            return true;
        }
        self.pending_message_jump = None;
        self.set_notice_banner("That message isn’t in the part of the conversation that loaded.");
        true
    }

    /// Stops marking the message a search result led to.
    pub(super) fn poll_flashed_item(&mut self, now: Instant) -> bool {
        self.flashed_item.take_if(|(_, until)| now >= *until).is_some()
    }

    pub fn set_search_status_filter(&mut self, filter: SearchStatusFilter) {
        if self.search_status_filter != filter {
            self.search_status_filter = filter;
            self.search_cursor = None;
        }
    }

    /// The threads a search in the list finds, partitioned into `(active, settled)` while
    /// preserving relevance order within each group and listing the open server first.
    pub fn sidebar_search_partitioned_ids(&self) -> (Vec<String>, Vec<String>) {
        let here = self.sidebar_search_results();
        let mut active: Vec<String> = Vec::new();
        let mut settled: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::with_capacity(here.len());
        for (t, _) in &here {
            seen.insert(t.id.as_str());
            if t.is_settled() || t.is_archived() {
                settled.push(t.id.clone());
            } else {
                active.push(t.id.clone());
            }
        }
        if !self.other_servers.list().is_empty() {
            for found in self.search_elsewhere() {
                if seen.insert(found.thread.id.as_str()) {
                    if found.thread.is_settled() || found.thread.is_archived() {
                        settled.push(found.thread.id.clone());
                    } else {
                        active.push(found.thread.id.clone());
                    }
                }
            }
        }
        (active, settled)
    }

    /// The visible threads a search in the list finds in display order (Active first, then Settled,
    /// filtered by `search_status_filter`).
    pub fn sidebar_search_ids(&self) -> Vec<String> {
        let (mut active, settled) = self.sidebar_search_partitioned_ids();
        match self.search_status_filter {
            SearchStatusFilter::All => {
                active.extend(settled);
                active
            }
            SearchStatusFilter::Active => active,
            SearchStatusFilter::Settled => settled,
        }
    }

    pub fn search_result_index(&self, results: &[String]) -> usize {
        // The server can insert higher scoring matches while the user is navigating.
        if let Some(SearchCursor::Thread(id)) = &self.search_cursor {
            return results.iter().position(|found| found == id).unwrap_or(0);
        }
        0
    }

    pub fn sidebar_search_key(&mut self, key: &Key, tx: &mut Tx) -> bool {
        let delta = match key {
            Key::Up => -1,
            Key::Down => 1,
            Key::Enter => 0,
            Key::Escape => {
                self.clear_sidebar_search();
                tx.scroll_to_y("lab-sidebar-body", 0.0);
                tx.blur();
                if self.is_chat_composer_on_screen() {
                    self.request_focus_composer();
                    self.apply_pending_layout_effects(tx);
                }
                return true;
            }
            _ => return false,
        };
        if self.search.text.trim().is_empty() {
            let len = self.persisted.recent_searches.len();
            if len == 0 {
                return false;
            }
            let index = match self.search_cursor {
                Some(SearchCursor::Recent(i)) => step_selection(i, len, delta),
                _ if delta == 0 => return true,
                _ if delta > 0 => 0,
                _ => len - 1,
            };
            if delta == 0 {
                let query = self.persisted.recent_searches[index].clone();
                self.apply_recent_search(&query);
                tx.scroll_to_y("lab-sidebar-body", 0.0);
            } else {
                self.search_cursor = Some(SearchCursor::Recent(index));
                tx.scroll_into_view(format!("recent-search/{index}"));
            }
        } else {
            self.sync_sidebar_search();
            let results = self.sidebar_search_ids();
            let index = step_selection(self.search_result_index(&results), results.len(), delta);
            if let Some(id) = results.get(index).cloned() {
                if delta == 0 {
                    self.open_search_result(id, tx);
                } else {
                    tx.scroll_into_view(format!("search-result/{id}"));
                    self.search_cursor = Some(SearchCursor::Thread(id));
                }
            }
        }
        true
    }

    /// Synchronizes live sidebar search input with server-side `orchestration.searchThreads` so
    /// message context and older settled threads are searched automatically as the user types.
    pub fn sync_sidebar_search(&mut self) -> bool {
        let query = self.search.text.trim();
        if query.is_empty() || self.boring_sidebar_enabled {
            return self.reset_thread_search_state(true);
        }
        if self.search_history_open {
            self.search_history_open = false;
        }
        if query.chars().count() < 2 {
            return self.reset_thread_search_state(false);
        }
        if query == self.thread_search_last_dispatched {
            return false;
        }
        let query = query.to_owned();
        // Never offer a message from the previous query as the Enter target.
        self.thread_search_matches.clear();
        self.thread_search_extra_threads.clear();
        self.send_sidebar_search(query)
    }

    /// Clears sidebar search input, cached results, pending message jumps, and highlights when
    /// disconnecting or switching to a different server environment.
    pub(super) fn reset_sidebar_search(&mut self) {
        self.search = TextEdit::new("");
        self.search_history_open = false;
        self.thread_search_matches.clear();
        self.thread_search_extra_threads.clear();
        self.thread_search_last_dispatched.clear();
        self.thread_search_pending = false;
        self.thread_search_error = None;
        self.pending_message_jump = None;
        self.flashed_item = None;
    }

    /// Asks for the messages that match what is typed once more, leaving what was found on screen.
    pub fn retry_sidebar_search(&mut self) -> bool {
        let query = self.search.text.trim().to_owned();
        if query.chars().count() < 2 || self.boring_sidebar_enabled {
            return false;
        }
        self.send_sidebar_search(query)
    }

    /// The connection a search was sent on is gone, and its answer with it. It is sent again once
    /// there is another ([`Self::retry_sidebar_search`]).
    pub(super) fn lose_sidebar_search(&mut self) {
        if std::mem::take(&mut self.thread_search_pending) {
            self.thread_search_error =
                Some("The connection dropped before messages were searched.".to_owned());
        }
    }

    pub fn is_sidebar_thread_search_pending(&self) -> bool {
        self.thread_search_pending
            || (self.scoped_project_id.is_none()
                && self
                    .other_servers
                    .list()
                    .iter()
                    .any(|o| o.live.thread_search_pending))
    }

    fn send_sidebar_search(&mut self, query: String) -> bool {
        self.thread_search_pending = false;
        self.thread_search_last_dispatched = query.clone();
        self.thread_search_error = (!self.connection.is_live() && self.bridge.is_some())
            .then(|| "Not connected, so messages weren’t searched.".to_owned());
        let project_ids = self.scoped_project_id.clone().map(|id| vec![id]);
        let environment_label = (!self.environment.label.is_empty())
            .then(|| self.environment.label.clone());
        let older_settled_before = self.older_settled.as_ref().map(|s| s.before.clone());
        let titles_only = !super::palette::query_has_message_search_token(&query);
        let mut any_sent = false;
        if self.send_live(ClientCommand::SearchThreads {
            query: query.clone(),
            project_ids,
            environment_label,
            older_settled_before,
            titles_only,
            origin: crate::client::ThreadSearchOrigin::Sidebar,
        }) {
            self.thread_search_pending = true;
            any_sent = true;
        }
        // Also search messages on every other simultaneously connected environment when not
        // scoped to a single local project.
        if self.scoped_project_id.is_none() {
            for other in self.other_servers.list_mut() {
                if other.reach == super::Reach::Live
                    && let Some(bridge) = other.bridge.as_ref()
                {
                    other.live.thread_search_matches.clear();
                    other.live.thread_search_extra_threads.clear();
                    other.live.thread_search_pending = true;
                    let other_before = other.live.older_settled.as_ref().map(|s| s.before.clone());
                    bridge.send(ClientCommand::SearchThreads {
                        query: query.clone(),
                        project_ids: None,
                        environment_label: Some(other.label.clone()),
                        older_settled_before: other_before,
                        titles_only,
                        origin: crate::client::ThreadSearchOrigin::Sidebar,
                    });
                    any_sent = true;
                }
            }
        }
        any_sent
    }

    /// Combined local + server context search results for the active sidebar search query
    /// (zero `ThreadShell` clones, single pre-lowercased query + `O(1)` project map).
    pub fn sidebar_search_results(&self) -> Vec<(&ThreadShell, Option<&ThreadSearchMatch>)> {
        let query = self.search.text.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let project_titles: HashMap<&str, &str> = self
            .projects
            .iter()
            .map(|p| (p.id.as_str(), p.title.as_str()))
            .collect();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut rows: Vec<(&ThreadShell, Option<&ThreadSearchMatch>, f64)> = Vec::new();

        // First include local shell threads matching metadata/title OR server message content.
        for thread in &self.threads {
            if !thread.is_listed()
                || thread.is_archived()
                || !self.thread_visible_in_sidebar(&thread.id)
            {
                continue;
            }
            if let Some(scope) = self.scoped_project_id.as_deref()
                && thread.project_id != scope
            {
                continue;
            }
            let title_match =
                self.thread_matches_query_with_projects(thread, &query, &project_titles);
            let server_match = self.thread_search_matches.get(&thread.id);
            if title_match || server_match.is_some() {
                seen.insert(thread.id.as_str());
                let score = (if title_match { 2.0 } else { 0.0 })
                    + server_match
                        .and_then(|m| m.quality)
                        .unwrap_or(if server_match.is_some() { 1.0 } else { 0.0 });
                rows.push((thread, server_match, score));
            }
        }

        // Also include older settled threads returned by server search that aren't in `self.threads`.
        for thread in &self.thread_search_extra_threads {
            if seen.contains(thread.id.as_str()) || !thread.is_listed() || thread.is_archived() {
                continue;
            }
            if let Some(scope) = self.scoped_project_id.as_deref()
                && thread.project_id != scope
            {
                continue;
            }
            seen.insert(thread.id.as_str());
            let server_match = self.thread_search_matches.get(&thread.id);
            let score = server_match.and_then(|m| m.quality).unwrap_or(0.8);
            rows.push((thread, server_match, score));
        }

        rows.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.0.display_activity_timestamp()
                        .cmp(a.0.display_activity_timestamp())
                })
                .then_with(|| a.0.id.cmp(&b.0.id))
        });

        rows.into_iter().map(|(t, m, _)| (t, m)).collect()
    }

    pub fn has_unseen_completion(&self, thread: &ThreadShell) -> bool {
        if thread.is_working_or_waiting()
            || thread.needs_attention()
            || thread.is_settled()
            || thread.is_archived()
            || thread.is_snoozed()
        {
            return false;
        }
        self.thread_completed_unseen.contains(&thread.id)
            || (self.selected_thread.as_deref() != Some(thread.id.as_str())
                && !self.is_side_chat_actively_visible(&thread.id)
                && self.completed_after_last_visit(thread))
    }

    pub fn is_side_chat_actively_visible(&self, side_thread_id: &str) -> bool {
        self.active_right_panel_side_chat_id() == Some(side_thread_id)
    }

    pub fn active_right_panel_side_chat_id(&self) -> Option<&str> {
        if self.active_tab != WorkspaceTab::Chat || !self.is_right_panel_open() {
            return None;
        }
        match self.active_right_panel_surface().map(|sf| &sf.kind) {
            Some(
                RightPanelSurfaceKind::SideChat { thread_id, .. }
                | RightPanelSurfaceKind::Subagent { thread_id, .. },
            ) => Some(thread_id.as_str()),
            _ => None,
        }
    }

    pub fn is_side_chat_done_unseen(&self, side: &ThreadShell) -> bool {
        if side.is_working_or_waiting() || side.needs_attention() || side.is_archived() {
            return false;
        }
        self.thread_completed_unseen.contains(&side.id)
            || (!self.is_side_chat_actively_visible(&side.id)
                && self.completed_after_last_visit(side))
    }

    /// Whether a bounded HTTP prefetch for `(env_id, thread_id)` is currently in flight or queued.
    pub fn is_thread_prefetch_in_flight_in_env(&self, env_id: &str, thread_id: &str) -> bool {
        if thread_id.is_empty() {
            return false;
        }
        let env = super::master_feed::norm_env_id(env_id);
        let focused = super::master_feed::norm_env_id(&self.environment.environment_id);
        let in_master_queue = self
            .master_feed
            .prefetch_in_flight
            .iter()
            .chain(self.master_feed.prefetch_queue.iter())
            .any(|(e, t)| e == &env && t == thread_id);
        if in_master_queue {
            return true;
        }
        if env_id.is_empty() || env == focused {
            self.in_flight_idle_prefetches.contains(thread_id)
        } else {
            self.other_servers
                .get(&env)
                .is_some_and(|other| other.live.in_flight_idle_prefetches.contains(thread_id))
        }
    }

    pub fn should_prefetch_thread(&self, thread_id: &str) -> bool {
        let focused = self.environment.environment_id.clone();
        self.should_prefetch_thread_in_env(&focused, thread_id)
    }

    /// Whether `(env_id, thread_id)` (on either the focused server or a live pooled server) should
    /// be preloaded via HTTP `/bounded` ahead of opening.
    pub fn should_prefetch_thread_in_env(&self, env_id: &str, thread_id: &str) -> bool {
        if thread_id.is_empty() || env_id == super::master_feed::CUSTOM_EVENT_ROW_ENV {
            return false;
        }
        let env = super::master_feed::norm_env_id(env_id);
        let focused = super::master_feed::norm_env_id(&self.environment.environment_id);
        if env_id.is_empty() || env == focused {
            if !self.connection.is_live()
                || (self.active_tab == WorkspaceTab::Chat
                    && self.selected_thread.as_deref() == Some(thread_id))
                || self.draft_threads.contains(thread_id)
                || self.loading_threads.contains(thread_id)
                || self.in_flight_idle_prefetches.contains(thread_id)
                || self
                    .master_feed
                    .prefetch_in_flight
                    .contains(&(focused.clone(), thread_id.to_owned()))
            {
                return false;
            }
            let uncached = !self.timelines.contains_key(thread_id)
                && !self.cached_thread_pages.contains_key(thread_id);
            uncached
                || self.focused_stale_timelines.contains(thread_id)
                || self.thread_by_id(thread_id).is_some_and(|t| {
                    t.is_working_or_waiting()
                        || self.timeline_slice_is_stale_for_thread(&focused, t)
                })
        } else {
            let Some(other) = self.other_servers.get(&env) else {
                return false;
            };
            if other.reach != super::Reach::Live
                || other.bridge.is_none()
                || other.live.draft_threads.contains(thread_id)
                || other.live.loading_threads.contains(thread_id)
                || other.live.in_flight_idle_prefetches.contains(thread_id)
                || self
                    .master_feed
                    .prefetch_in_flight
                    .contains(&(env.clone(), thread_id.to_owned()))
            {
                return false;
            }
            let uncached = !other.live.timelines.contains_key(thread_id)
                && !other.live.cached_thread_pages.contains_key(thread_id);
            uncached
                || other.live.stale_timeline_threads.contains(thread_id)
                || other
                    .thread(thread_id)
                    .is_some_and(|t| self.timeline_slice_is_stale_for_thread(&env, t))
        }
    }

    fn hover_prefetch_matches(&self, env_id: Option<&str>, thread_id: &str) -> bool {
        if self.thread_hover_prefetch_pending.as_deref() != Some(thread_id) {
            return false;
        }
        match (self.thread_hover_prefetch_env.as_deref(), env_id) {
            (None, None) => true,
            (Some(cur), Some(target)) => cur == super::master_feed::norm_env_id(target),
            (None, Some(target)) => {
                target.is_empty()
                    || super::master_feed::norm_env_id(target)
                        == super::master_feed::norm_env_id(&self.environment.environment_id)
            }
            (Some(cur), None) => {
                cur == super::master_feed::norm_env_id(&self.environment.environment_id)
            }
        }
    }

    pub(crate) fn clear_thread_hover_prefetch(&mut self) {
        self.thread_hover_prefetch_pending = None;
        self.thread_hover_prefetch_env = None;
        self.thread_hover_prefetch_at = None;
    }

    pub(crate) fn clear_thread_hover_prefetch_for_source(
        &mut self,
        source: super::ThreadHoverPrefetchSource,
    ) {
        if self.thread_hover_prefetch_source == source {
            self.clear_thread_hover_prefetch();
        }
    }

    /// Arms the 150ms hover-intent preload timer for `(env_id, thread_id)`.
    pub(crate) fn arm_thread_hover_prefetch(
        &mut self,
        env_id: Option<&str>,
        thread_id: &str,
        source: super::ThreadHoverPrefetchSource,
    ) {
        let resolved_env = match env_id {
            Some(e) if !e.is_empty() => e.to_owned(),
            _ => self.environment.environment_id.clone(),
        };
        if !self.should_prefetch_thread_in_env(&resolved_env, thread_id) {
            self.clear_thread_hover_prefetch();
            return;
        }
        let target_env = env_id
            .filter(|e| !e.is_empty())
            .map(super::master_feed::norm_env_id);
        let unchanged = self.thread_hover_prefetch_pending.as_deref() == Some(thread_id)
            && self.thread_hover_prefetch_env == target_env
            && self.thread_hover_prefetch_source == source;
        if !unchanged {
            self.thread_hover_prefetch_pending = Some(thread_id.to_owned());
            self.thread_hover_prefetch_env = target_env;
            self.thread_hover_prefetch_source = source;
            self.thread_hover_prefetch_at = None;
        }
    }

    /// Disarms the hover-intent preload timer if it currently points at `(env_id, thread_id)`.
    pub(crate) fn disarm_thread_hover_prefetch(&mut self, env_id: Option<&str>, thread_id: &str) {
        if self.hover_prefetch_matches(env_id, thread_id) {
            self.clear_thread_hover_prefetch();
        }
    }

    /// Immediately warms a thread's bounded snapshot over gzipped HTTP `/bounded` (called on
    /// `pointerdown` and after the 150ms hover-intent delay, matching Electron `useThreadIntentPrefetch`).
    pub fn prefetch_thread_intent(&mut self, thread_id: &str) {
        let focused = self.environment.environment_id.clone();
        self.prefetch_thread_intent_in_env(&focused, thread_id);
    }

    /// Immediately warms `(env_id, thread_id)` over gzipped HTTP `/bounded` on either the focused
    /// server or a live pooled `OtherServer`.
    pub fn prefetch_thread_intent_in_env(&mut self, env_id: &str, thread_id: &str) {
        if self.hover_prefetch_matches(Some(env_id), thread_id) {
            self.clear_thread_hover_prefetch();
        }
        if !self.should_prefetch_thread_in_env(env_id, thread_id) {
            return;
        }
        let env = super::master_feed::norm_env_id(env_id);
        let focused = super::master_feed::norm_env_id(&self.environment.environment_id);
        // Promote ahead of any lower-priority background Hub preview queue entry for the same thread.
        self.master_feed
            .prefetch_queue
            .retain(|(e, t)| !(e == &env && t == thread_id));
        if env_id.is_empty() || env == focused {
            self.in_flight_idle_prefetches.insert(thread_id.to_owned());
            self.send_live(ClientCommand::PrefetchThreadSnapshot(thread_id.to_owned()));
        } else if self.send_to_env(&env, ClientCommand::PrefetchThreadSnapshot(thread_id.to_owned()))
            && let Some(other) = self.other_servers.get_mut_pub(&env)
        {
            other.live.in_flight_idle_prefetches.insert(thread_id.to_owned());
        }
    }

    /// Drives the 150ms hover-intent prefetch timer using `tx.wake_after` so quick scrubs across
    /// sidebar or Hub rows never fire wasted requests while lingering warms a thread before click.
    pub fn poll_thread_hover_prefetch(&mut self, t: f64, tx: &mut Tx) -> bool {
        if let Some(id) = self.sidebar_reveal_thread.take() {
            tx.scroll_into_view(format!("thread/{id}"));
        }
        let Some(pending_tid) = self.thread_hover_prefetch_pending.clone() else {
            return false;
        };
        let pending_env = self
            .thread_hover_prefetch_env
            .clone()
            .unwrap_or_else(|| super::master_feed::norm_env_id(&self.environment.environment_id));
        let still_armed = match self.thread_hover_prefetch_source {
            super::ThreadHoverPrefetchSource::Sidebar => {
                self.sidebar_hovered_thread.as_deref() == Some(pending_tid.as_str())
            }
            super::ThreadHoverPrefetchSource::MasterRow => {
                self.is_master_page_active()
                    && self.master_feed.hovered_row_key.as_ref().is_some_and(|(e, id)| {
                        super::master_feed::norm_env_id(e) == pending_env && id == &pending_tid
                    })
            }
            super::ThreadHoverPrefetchSource::MasterFocus => {
                self.is_master_page_active()
                    && self.master_feed.sheet_stack.is_empty()
                    && self.master_feed.focused_row_key.as_ref().is_some_and(|(e, id)| {
                        super::master_feed::norm_env_id(e) == pending_env && id == &pending_tid
                    })
            }
            super::ThreadHoverPrefetchSource::MasterControl => self.is_master_page_active(),
        };
        if !still_armed || !self.should_prefetch_thread_in_env(&pending_env, &pending_tid) {
            self.clear_thread_hover_prefetch();
            return false;
        }
        if let Some(fire_at) = self.thread_hover_prefetch_at {
            if t >= fire_at {
                self.prefetch_thread_intent_in_env(&pending_env, &pending_tid);
            } else {
                tx.wake_after(std::time::Duration::from_secs_f64((fire_at - t).max(0.005)));
            }
        } else {
            self.thread_hover_prefetch_at = Some(t + 0.15);
            tx.wake_after(std::time::Duration::from_millis(150));
        }
        false
    }

    /// Hovering a thread on another connected server warms its bounded snapshot on that server's
    /// live bridge after the 150ms hover-intent delay so clicking swaps focus instantaneously.
    pub fn on_row_elsewhere_hover(&mut self, server_id: &str, thread_id: &str, hovered: bool) {
        if hovered {
            self.sidebar_hovered_thread = Some(thread_id.to_owned());
            self.arm_thread_hover_prefetch(
                Some(server_id),
                thread_id,
                super::ThreadHoverPrefetchSource::Sidebar,
            );
        } else {
            if self.sidebar_hovered_thread.as_deref() == Some(thread_id) {
                self.sidebar_hovered_thread = None;
            }
            self.disarm_thread_hover_prefetch(Some(server_id), thread_id);
        }
    }

    pub fn on_thread_row_hover(&mut self, thread_id: &str, hovered: bool) {
        if hovered {
            self.sidebar_hovered_thread = Some(thread_id.to_owned());
            self.arm_thread_hover_prefetch(
                None,
                thread_id,
                super::ThreadHoverPrefetchSource::Sidebar,
            );
            self.pr_hover.enter_target(thread_id.to_owned());
        } else {
            if self.sidebar_hovered_thread.as_deref() == Some(thread_id) {
                self.sidebar_hovered_thread = None;
            }
            self.disarm_thread_hover_prefetch(None, thread_id);
            if self.active_tooltip.as_ref().is_some_and(|tip| {
                tip.anchor_key
                    .strip_prefix("row-snooze/")
                    .or_else(|| tip.anchor_key.strip_prefix("row-settle/"))
                    .or_else(|| tip.anchor_key.strip_prefix("row-unsettle/"))
                    .or_else(|| tip.anchor_key.strip_prefix("row-unsnooze/"))
                    == Some(thread_id)
            }) {
                self.active_tooltip = None;
            }
            self.pr_hover.leave_target(thread_id);
        }
    }

    pub fn on_pr_badge_hover(&mut self, thread_id: &str, hovered: bool) {
        if hovered {
            self.pr_hover.open_now(thread_id.to_owned());
        } else {
            self.pr_hover.leave_immediate_trigger(thread_id);
        }
    }

    pub fn on_pr_hover_card_hover(&mut self, hovered: bool) {
        self.pr_hover.set_card_over(hovered);
    }

    pub fn dismiss_pr_hover_card(&mut self) {
        self.pr_hover.dismiss();
    }

    /// Drives hover-intent open (~280ms on sidebar thread row hover) and close grace period
    /// (~220ms) so the pointer can cross smoothly onto the floating Thread Hover Card.
    pub fn poll_pr_hover_card(&mut self, t: f64) -> bool {
        self.pr_hover.poll(t, 0.28, 0.22, None)
    }

    pub fn right_panel_scope_key_str(&self) -> &str {
        if self.active_tab == WorkspaceTab::PullRequests {
            "__pull_requests_page__"
        } else {
            self.selected_thread.as_deref().unwrap_or("__default__")
        }
    }

    pub fn right_panel_scope_key(&self) -> String {
        self.right_panel_scope_key_str().to_owned()
    }

    /// Whether the page on screen has a right panel. Usage and Automations belong to no thread,
    /// so the selected thread's panel stays behind with it.
    pub fn has_right_panel_page(&self) -> bool {
        self.on_threads_page() || self.active_tab == WorkspaceTab::PullRequests
    }

    pub fn active_right_panel(&self) -> Option<&ThreadRightPanelState> {
        if !self.has_right_panel_page() {
            return None;
        }
        self.right_panel_by_thread
            .get(self.right_panel_scope_key_str())
    }

    pub fn is_right_panel_open(&self) -> bool {
        self.active_right_panel().is_some_and(|p| p.is_open)
    }

    pub fn is_right_panel_maximized(&self) -> bool {
        self.active_right_panel()
            .is_some_and(|p| p.is_open && p.maximized)
    }

    pub fn active_right_panel_surface(&self) -> Option<&RightPanelSurface> {
        let panel = self.active_right_panel()?;
        let active_id = panel.active_surface_id.as_deref()?;
        panel.surfaces.iter().find(|s| s.id == active_id)
    }

    pub(super) fn sync_right_panel_pane(&mut self) {
        // The pane keeps its place while a page without one is up; `view` leaves it out there.
        let scope_key = self.right_panel_scope_key();
        let open = self
            .right_panel_by_thread
            .get(&scope_key)
            .is_some_and(|p| p.is_open);
        self.inspector.set_open(open);
        if self.right_panel_by_thread.len() > 64 {
            // Drop stale entries for removed threads first, then trim closed entries past the cap.
            let live_ids: std::collections::HashSet<&str> =
                self.threads.iter().map(|t| t.id.as_str()).collect();
            self.right_panel_by_thread.retain(|k, p| {
                k == &scope_key
                    || k == "__default__"
                    || k == "__pull_requests_page__"
                    || (!p.surfaces.is_empty() && live_ids.contains(k.as_str()))
            });
            if self.right_panel_by_thread.len() > 64 {
                let mut excess = self.right_panel_by_thread.len() - 64;
                let victims: Vec<String> = self
                    .right_panel_by_thread
                    .iter()
                    .filter(|(k, p)| k.as_str() != scope_key.as_str() && !p.is_open)
                    .take(excess)
                    .map(|(k, _)| k.clone())
                    .collect();
                for k in victims {
                    self.right_panel_by_thread.remove(&k);
                    excess = excess.saturating_sub(1);
                }
                if excess > 0 {
                    let more: Vec<String> = self
                        .right_panel_by_thread
                        .keys()
                        .filter(|k| k.as_str() != scope_key.as_str())
                        .take(excess)
                        .cloned()
                        .collect();
                    for k in more {
                        self.right_panel_by_thread.remove(&k);
                    }
                }
            }
        }
        if let Some(active_surface) = self.active_right_panel_surface().cloned() {
            match active_surface.kind {
                RightPanelSurfaceKind::PullRequest(pr) => {
                    let key = pr.key();
                    if self.active_pr_view.as_ref().map(|v| v.key.as_str()) != Some(key.as_str()) {
                        if let Some(prev) = self.active_pr_view.take() {
                            self.cache_pr_view(prev);
                        }
                        if let Some(cached) = self.take_cached_pr_view(&key) {
                            self.active_pr_view = Some(cached);
                        } else {
                            self.ensure_pr_view_loaded(self.selected_thread.clone(), *pr);
                        }
                    }
                }
                RightPanelSurfaceKind::Details => {
                    self.ensure_active_thread_agent_tools_loaded();
                }
                _ => {}
            }
        } else if !self.is_right_panel_open() {
            self.right_panel_add_menu_open = false;
        }
        if self.diff_dirty && self.is_diff_visible() {
            self.rebuild_diff_state();
        }
    }

    pub fn close_group_menu(&mut self) {
        self.sidebar_group_menu = None;
    }

    pub fn close_thread_context_menu(&mut self) {
        self.sidebar_thread_menu = None;
    }
    pub fn record_recent_group(&mut self, group_id: &str) {
        if group_id.is_empty() {
            return;
        }
        self.recent_group_ids.retain(|id| id != group_id);
        self.recent_group_ids.insert(0, group_id.to_owned());
        self.recent_group_ids.truncate(32);
    }

    pub fn existing_thread_groups(&self) -> Vec<crate::protocol::ThreadGroup> {
        let mut by_id: HashMap<String, (crate::protocol::ThreadGroup, String)> = HashMap::new();
        for t in &self.threads {
            if t.is_listed()
                && !t.is_archived()
                && let Some(g) = t.group.as_ref()
                && !g.id.trim().is_empty()
            {
                let activity = t.display_activity_timestamp().to_owned();
                by_id
                    .entry(g.id.clone())
                    .and_modify(|(existing, best_ts)| {
                        if activity > *best_ts {
                            *best_ts = activity.clone();
                            if !g.name.trim().is_empty() {
                                existing.name = g.name.clone();
                            }
                        } else if existing.name.trim().is_empty() && !g.name.trim().is_empty() {
                            existing.name = g.name.clone();
                        }
                    })
                    .or_insert_with(|| ((**g).clone(), activity));
            }
        }
        let mut ranked: Vec<(usize, String, crate::protocol::ThreadGroup)> = by_id
            .into_values()
            .map(|(g, ts)| {
                let recent_rank = self
                    .recent_group_ids
                    .iter()
                    .position(|id| id == &g.id)
                    .unwrap_or(usize::MAX);
                (recent_rank, ts, g)
            })
            .collect();
        ranked.sort_by(|(ra, tsa, ga), (rb, tsb, gb)| {
            ra.cmp(rb)
                .then_with(|| tsb.cmp(tsa))
                .then_with(|| ga.name.to_ascii_lowercase().cmp(&gb.name.to_ascii_lowercase()))
        });
        ranked.into_iter().map(|(_, _, g)| g).collect()
    }

    fn apply_thread_group_no_history(
        &mut self,
        thread_id: &str,
        group: Option<crate::protocol::ThreadGroup>,
    ) {
        if let Some(g) = group.as_ref() {
            self.record_recent_group(&g.id);
        }
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            t.group = group.clone().map(Box::new);
        }
        self.send_live_for_thread(
            thread_id,
            ClientCommand::SetThreadGroup {
                thread_id: thread_id.to_owned(),
                group,
            },
        );
    }

    fn push_sidebar_undo_entry(&mut self, mut entry: crate::app::SidebarGroupUndoEntry) {
        if entry.moves.is_empty() && entry.placement_moves.is_empty() && entry.park_moves.is_empty()
        {
            return;
        }
        if entry.id == 0 {
            entry.id = self.next_sidebar_undo_id;
            self.next_sidebar_undo_id = self.next_sidebar_undo_id.wrapping_add(1).max(1);
        }
        push_capped(&mut self.sidebar_group_undo_stack, entry, MAX_GROUP_UNDO_STEPS);
        self.sidebar_group_redo_stack.clear();
    }

    /// Removes stale settle/archive undo entries for `thread_ids` once the user manually reversed
    /// or overrode their state, so clicking Undo never skips to an unrelated earlier thread.
    pub(super) fn invalidate_park_undo_for_env_threads(
        &mut self,
        server_id: Option<&str>,
        thread_ids: &[String],
    ) {
        let mut invalidated_ids = HashSet::new();
        for entry in &mut self.sidebar_group_undo_stack {
            let had = !entry.park_moves.is_empty();
            entry.park_moves.retain(|mv| {
                !(mv.server_id.as_deref() == server_id && thread_ids.contains(&mv.thread_id))
            });
            if had
                && entry.moves.is_empty()
                && entry.placement_moves.is_empty()
                && entry.park_moves.is_empty()
            {
                invalidated_ids.insert(entry.id);
            }
        }
        self.sidebar_group_undo_stack.retain(|entry| !invalidated_ids.contains(&entry.id));
        if self
            .notice_banner_undo_id
            .is_some_and(|id| invalidated_ids.contains(&id))
        {
            self.notice_banner_undo_id = None;
            self.notice_banner_undo_for = None;
        }
    }

    fn invalidate_park_undo_for_threads(&mut self, thread_ids: &[String]) {
        self.invalidate_park_undo_for_env_threads(None, thread_ids);
    }

    fn push_sidebar_group_undo(&mut self, moves: Vec<crate::app::SidebarGroupMove>) {
        if moves.is_empty() {
            return;
        }
        self.push_sidebar_undo_entry(crate::app::SidebarGroupUndoEntry {
            moves,
            ..Default::default()
        });
    }

    pub(super) fn parking_of(thread: &ThreadShell) -> crate::app::SidebarParking {
        crate::app::SidebarParking {
            settled_override: thread.settled_override.as_deref().map(str::to_owned),
            settled_at: thread.settled_at.as_deref().map(str::to_owned),
            snoozed_until: thread.snoozed_until.as_deref().map(str::to_owned),
            archived: thread.is_archived(),
        }
    }

    /// Records that threads were settled or archived, and offers to take it back.
    pub(super) fn push_park_undo(
        &mut self,
        park_moves: Vec<crate::app::SidebarParkMove>,
        label: String,
    ) {
        if park_moves.is_empty() {
            return;
        }
        self.push_sidebar_undo_entry(crate::app::SidebarGroupUndoEntry {
            park_moves,
            label: Some(label.clone()),
            ..Default::default()
        });
        self.set_group_undo_notice_banner(format!("{label}. Press ⌘Z to undo."));
    }

    /// Puts threads back in the groups they were in before the moves, or moves them again. Comes
    /// back with the moves of the threads that are still there.
    fn replay_group_moves(
        &mut self,
        moves: Vec<crate::app::SidebarGroupMove>,
        undo: bool,
    ) -> Vec<crate::app::SidebarGroupMove> {
        let mut applied = Vec::new();
        for mut mv in moves {
            let Some(current) = self
                .threads
                .iter()
                .find(|t| t.id == mv.thread_id && t.deleted_at.is_none())
                .map(|t| t.group.as_deref().cloned())
            else {
                continue;
            };
            let target = if undo { &mv.before } else { &mv.after };
            if let Some(dest) = target {
                self.expand_group_sections(&dest.id);
            }
            self.apply_thread_group_no_history(&mv.thread_id, target.clone());
            *(if undo { &mut mv.after } else { &mut mv.before }) = current;
            applied.push(mv);
        }
        applied
    }

    /// Puts threads back as they were before `moves`, or after them again. Returns the ones that
    /// were not that way already.
    fn replay_park_moves(
        &mut self,
        moves: Vec<crate::app::SidebarParkMove>,
        undo: bool,
    ) -> Vec<crate::app::SidebarParkMove> {
        let live = self.connection.is_live();
        let applied: Vec<crate::app::SidebarParkMove> = moves
            .into_iter()
            .filter(|mv| {
                let (target, left) =
                    if undo { (&mv.before, &mv.after) } else { (&mv.after, &mv.before) };
                if let Some(ref server_id) = mv.server_id {
                    let known = self
                        .other_servers
                        .get(server_id)
                        .filter(|o| o.can_organize())
                        .and_then(|o| {
                            o.threads
                                .iter()
                                .find(|t| t.id == mv.thread_id && t.deleted_at.is_none())
                                .map(Self::parking_of)
                        });
                    let Some(current) = known else {
                        return false;
                    };
                    return self.apply_parking_elsewhere(server_id, &mv.thread_id, &current, target);
                }
                if !self.can_organize_threads() {
                    return false;
                }
                let known = self
                    .threads
                    .iter()
                    .chain(&self.archived_threads)
                    .find(|t| t.id == mv.thread_id && t.deleted_at.is_none())
                    .map(Self::parking_of);
                // The server takes an archived thread off the list, and may not have yet.
                let current = match known {
                    Some(known) if live && target.archived != left.archived => {
                        crate::app::SidebarParking { archived: left.archived, ..known }
                    }
                    Some(known) => known,
                    None if live && target.archived != left.archived => left.clone(),
                    None => return false,
                };
                self.apply_parking(&mv.thread_id, &current, target)
            })
            .collect();
        if !applied.is_empty() {
            self.master_feed.bump();
            self.sync_dock_badge();
        }
        applied
    }

    fn apply_parking_elsewhere(
        &mut self,
        server_id: &str,
        thread_id: &str,
        current: &crate::app::SidebarParking,
        target: &crate::app::SidebarParking,
    ) -> bool {
        let settled = |p: &crate::app::SidebarParking| match p.settled_override.as_deref() {
            Some("settled") => true,
            Some("active") => false,
            _ => p.settled_at.is_some(),
        };
        let mut changed = false;
        if settled(current) != settled(target)
            && self
                .apply_thread_settled_elsewhere(server_id, thread_id, settled(target))
                .is_some()
        {
            changed = true;
        }
        let snooze = target.snoozed_until.clone().filter(|until| {
            parse_iso8601_utc_ms(until).is_some_and(|at| at > self.adjusted_epoch_ms())
        });
        if !settled(target)
            && let Some(until) = snooze
            && self
                .other_servers
                .get(server_id)
                .and_then(|o| o.thread(thread_id))
                .is_some_and(|t| t.snoozed_until.as_deref() != Some(until.as_str()))
            && self.apply_snooze_elsewhere_silent(server_id, thread_id, until)
        {
            changed = true;
        }
        changed
    }

    /// Whether anything about the thread changed.
    fn apply_parking(
        &mut self,
        thread_id: &str,
        current: &crate::app::SidebarParking,
        target: &crate::app::SidebarParking,
    ) -> bool {
        let settled = |p: &crate::app::SidebarParking| match p.settled_override.as_deref() {
            Some("settled") => true,
            Some("active") => false,
            _ => p.settled_at.is_some(),
        };
        let mut changed = false;
        if current.archived != target.archived {
            self.set_thread_archived(thread_id, target.archived);
            changed = true;
        }
        if settled(current) != settled(target) {
            self.apply_threads_settled(&[thread_id.to_owned()], settled(target));
            changed = true;
        }
        let snooze = target.snoozed_until.clone().filter(|until| {
            parse_iso8601_utc_ms(until).is_some_and(|at| at > self.adjusted_epoch_ms())
        });
        if !settled(target)
            && let Some(until) = snooze
            && let Some(thread) = self.thread_by_id(thread_id)
            && thread.snoozed_until.as_deref() != Some(until.as_str())
        {
            self.change_thread(thread_id, ThreadChange::Snooze { until });
            changed = true;
        }
        changed
    }

    fn capture_thread_placement(&self, thread_id: &str) -> Option<crate::app::SidebarThreadPlacement> {
        let t = self
            .threads
            .iter()
            .find(|t| t.id == thread_id && t.deleted_at.is_none())?;
        Some(crate::app::SidebarThreadPlacement {
            group: t.group.as_deref().cloned(),
            pinned_at: t.pinned_at.as_deref().map(str::to_owned),
            pin_order_key: t.pin_order_key.as_deref().map(str::to_owned),
            active_order_key: t.active_order_key.as_deref().map(str::to_owned),
            active_order_at: t.active_order_at.as_deref().map(str::to_owned),
        })
    }

    fn apply_thread_placement_no_history(
        &mut self,
        thread_id: &str,
        target: &crate::app::SidebarThreadPlacement,
    ) {
        let Some(before) = self.capture_thread_placement(thread_id) else {
            return;
        };
        let live_remote = self.connection.is_live() && !self.draft_threads.contains(thread_id);
        let fallback_active_key = if target.active_order_key.is_none()
            && before.active_order_key.is_some()
            && live_remote
        {
            let side_chats = self.side_chats_by_parent();
            self.thread_by_id(thread_id).map(|t| {
                let returned_ms =
                    parse_iso8601_utc_ms(self.inbox_time(t, &side_chats)).unwrap_or(0);
                super::sidebar_order::active_order_key_at(returned_ms)
            })
        } else {
            None
        };

        if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            t.group = target.group.clone().map(Box::new);
            t.pinned_at = target.pinned_at.as_deref().map(Box::<str>::from);
            t.pin_order_key = target.pin_order_key.as_deref().map(Box::<str>::from);
            t.active_order_key = target.active_order_key.as_deref().map(Box::<str>::from);
            t.active_order_at = target.active_order_at.as_deref().map(Box::<str>::from);
        }
        if let Some(ref g) = target.group {
            self.record_recent_group(&g.id);
        }

        if live_remote && let Some(bridge) = self.bridge.as_ref() {
            if before.group != target.group {
                bridge.send(ClientCommand::SetThreadGroup {
                    thread_id: thread_id.to_owned(),
                    group: target.group.clone(),
                });
            }
            let was_pinned = before.pinned_at.is_some();
            let now_pinned = target.pinned_at.is_some();
            if was_pinned != now_pinned {
                bridge.send(ClientCommand::SetThreadPinned {
                    thread_id: thread_id.to_owned(),
                    pinned: now_pinned,
                    order_key: if now_pinned {
                        target.pin_order_key.clone()
                    } else {
                        None
                    },
                });
            } else if now_pinned
                && before.pin_order_key != target.pin_order_key
                && let Some(key) = target.pin_order_key.clone()
            {
                bridge.send(ClientCommand::ReorderPinnedThread {
                    thread_id: thread_id.to_owned(),
                    order_key: key,
                });
            }
            if !now_pinned
                && before.active_order_key != target.active_order_key
                && let Some(key) = target.active_order_key.clone().or(fallback_active_key)
            {
                bridge.send(ClientCommand::ReorderActiveThread {
                    thread_id: thread_id.to_owned(),
                    order_key: key,
                });
            }
        }
    }

    pub fn clear_sidebar_group_history(&mut self) {
        self.sidebar_group_undo_stack.clear();
        self.sidebar_group_redo_stack.clear();
    }

    pub fn blur_for_sidebar_action(&mut self, tx: &mut Tx) {
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.composer.focused = false;
        self.search.focused = false;
        self.master.input.focused = false;
        for layer in &mut self.master_feed.sheet_stack {
            layer.reply_input.focused = false;
        }
        for ed in self.side_chat_composers.values_mut() {
            ed.focused = false;
        }
        if matches!(
            self.pending_focus_key.as_deref(),
            Some(
                super::MASTER_INPUT_KEY
                    | "composer-input"
                    | "master-sheet-reply-input"
                    | "thread-search"
            )
        ) {
            self.pending_focus_key = None;
        }
        tx.blur();
    }

    /// After settling or archiving a thread/group in the main window, blurs active text inputs if
    /// selection did not advance to a different thread (so `⌘Z` immediately undoes the action
    /// instead of hitting composer text history) and applies pending layout/focus effects.
    pub fn finish_park_action_in_window(
        &mut self,
        prev_selected: Option<String>,
        parked: bool,
        tx: &mut Tx,
    ) {
        if parked && self.selected_thread == prev_selected {
            self.blur_for_sidebar_action(tx);
        }
        self.apply_pending_layout_effects(tx);
    }

    fn can_apply_sidebar_undo_entry(&self, entry: &crate::app::SidebarGroupUndoEntry) -> bool {
        let can_group = self.can("orchestration:operate")
            && (!entry.moves.is_empty() || !entry.placement_moves.is_empty());
        let can_park = entry.park_moves.iter().any(|mv| match mv.server_id.as_deref() {
            None => self.can_organize_threads(),
            Some(env) => self.other_servers.get(env).is_some_and(|o| o.can_organize()),
        });
        can_group || can_park
    }

    pub fn can_undo_sidebar_group(&self) -> bool {
        self.sidebar_group_undo_stack
            .iter()
            .any(|e| self.can_apply_sidebar_undo_entry(e))
    }

    pub fn can_undo_sidebar_entry(&self, entry_id: u64) -> bool {
        self.sidebar_group_undo_stack
            .iter()
            .find(|e| e.id == entry_id)
            .is_some_and(|e| self.can_apply_sidebar_undo_entry(e))
    }

    pub fn undo_sidebar_entry_by_id(&mut self, entry_id: u64) -> bool {
        let Some(pos) = self
            .sidebar_group_undo_stack
            .iter()
            .rposition(|entry| entry.id == entry_id)
        else {
            self.notice_banner_undo_id = None;
            self.notice_banner_undo_for = None;
            return false;
        };
        if !self.can_apply_sidebar_undo_entry(&self.sidebar_group_undo_stack[pos]) {
            return false;
        }
        let entry = self.sidebar_group_undo_stack.remove(pos);
        self.apply_sidebar_undo_entry(entry)
    }

    pub fn can_redo_sidebar_group(&self) -> bool {
        self.sidebar_group_redo_stack
            .iter()
            .any(|e| self.can_apply_sidebar_undo_entry(e))
    }

    fn expand_group_sections(&mut self, group_id: &str) {
        self.collapsed_groups
            .remove(&format!("active:{group_id}"));
        self.collapsed_groups
            .remove(&format!("pinned:{group_id}"));
    }

    pub fn group_label(group: &crate::protocol::ThreadGroup) -> &str {
        let name = group.name.trim();
        if name.is_empty() { "group" } else { name }
    }

    pub fn set_thread_group_by_id(
        &mut self,
        thread_id: &str,
        group: Option<crate::protocol::ThreadGroup>,
    ) {
        self.set_thread_group_with_notice(thread_id, group, true);
    }

    fn set_thread_group_with_notice(
        &mut self,
        thread_id: &str,
        group: Option<crate::protocol::ThreadGroup>,
        show_notice: bool,
    ) {
        self.close_thread_context_menu();
        let Some(before) = self
            .threads
            .iter()
            .find(|t| t.id == thread_id)
            .map(|t| t.group.as_deref().cloned())
        else {
            return;
        };
        if before == group {
            return;
        }
        self.apply_thread_group_no_history(thread_id, group.clone());
        self.push_sidebar_group_undo(vec![crate::app::SidebarGroupMove {
            thread_id: thread_id.to_owned(),
            before: before.clone(),
            after: group.clone(),
        }]);
        if show_notice {
            let notice = match (before.as_ref(), group.as_ref()) {
                (_, Some(dest)) => format!("Moved to \"{}\"", Self::group_label(dest)),
                (Some(prev), None) => format!("Removed from \"{}\"", Self::group_label(prev)),
                (None, None) => return,
            };
            self.set_group_undo_notice_banner(notice);
        }
    }

    pub fn undo_sidebar_group_change(&mut self) -> bool {
        while let Some(pos) = self
            .sidebar_group_undo_stack
            .iter()
            .rposition(|entry| self.can_apply_sidebar_undo_entry(entry))
        {
            let entry = self.sidebar_group_undo_stack.remove(pos);
            if self.apply_sidebar_undo_entry(entry) {
                return true;
            }
        }
        false
    }

    fn apply_sidebar_undo_entry(&mut self, entry: crate::app::SidebarGroupUndoEntry) -> bool {
        let can_group = self.can("orchestration:operate");
        let applied = if can_group {
            self.replay_group_moves(entry.moves, true)
        } else {
            Vec::new()
        };
        let mut applied_placements = Vec::new();
        let mut needs_pin_order_sync = false;
        let mut pre_undo_pin_keys: HashMap<String, Option<String>> = HashMap::new();
        if can_group {
            for pm in entry.placement_moves {
                let Some(current) = self.capture_thread_placement(&pm.thread_id) else {
                    continue;
                };
                if pm.before.pinned_at.is_some()
                    && current.pinned_at.is_some()
                    && pm.before.pin_order_key.is_none()
                    && current.pin_order_key.is_some()
                {
                    needs_pin_order_sync = true;
                }
                pre_undo_pin_keys.insert(pm.thread_id.clone(), current.pin_order_key.clone());
                if let Some(ref dest) = pm.before.group {
                    self.expand_group_sections(&dest.id);
                }
                self.apply_thread_placement_no_history(&pm.thread_id, &pm.before);
                applied_placements.push(crate::app::SidebarPlacementMove {
                    thread_id: pm.thread_id,
                    before: pm.before,
                    after: current,
                });
            }
        }
        // Restoring previously keyless pinned threads puts them back in their original local
        // order, but the server still holds the explicit keys from the move we just undid.
        // Assign deterministic spread keys across the restored pinned order and persist them.
        if needs_pin_order_sync {
            let live = self.connection.is_live();
            let restored_pinned: Vec<String> = self
                .partition_lab_threads()
                .pinned
                .into_iter()
                .map(|t| t.id.clone())
                .collect();
            let empty_taken = HashSet::new();
            let spread = super::sidebar_order::generate_section_spread_keys(
                restored_pinned.len(),
                &empty_taken,
                None,
            );
            for (tid, key) in restored_pinned.into_iter().zip(spread) {
                let server_key = pre_undo_pin_keys
                    .get(&tid)
                    .cloned()
                    .unwrap_or_else(|| {
                        self.thread_by_id(&tid)
                            .and_then(|t| t.pin_order_key.as_deref().map(str::to_owned))
                    });
                if let Some(t) = self.threads.iter_mut().find(|t| t.id == tid) {
                    t.pin_order_key = Some(Box::<str>::from(key.as_str()));
                }
                if let Some(pm) = applied_placements.iter_mut().find(|pm| pm.thread_id == tid) {
                    pm.before.pin_order_key = Some(key.clone());
                }
                if live
                    && !self.draft_threads.contains(&tid)
                    && server_key.as_deref() != Some(key.as_str())
                    && let Some(bridge) = self.bridge.as_ref()
                {
                    bridge.send(ClientCommand::ReorderPinnedThread {
                        thread_id: tid,
                        order_key: key,
                    });
                }
            }
        }
        let applied_parks = self.replay_park_moves(entry.park_moves, true);
        if applied.is_empty() && applied_placements.is_empty() && applied_parks.is_empty() {
            return false;
        }
        if !applied_parks.is_empty() {
            for ev_id in &entry.resolved_hub_events {
                self.reopen_custom_hub_event(ev_id);
            }
        }
        let notice = if let Some(ref lbl) = entry.label {
            format!("Undid: {lbl}")
        } else if applied.len() == 1 {
            match (&applied[0].before, &applied[0].after) {
                (Some(dest), _) => format!("Undid: moved back to \"{}\"", Self::group_label(dest)),
                (None, Some(prev)) => format!("Undid: removed from \"{}\"", Self::group_label(prev)),
                (None, None) => "Undid group change".to_owned(),
            }
        } else if let Some(dest) = applied.iter().find_map(|m| m.before.as_ref()) {
            format!("Undid: restored group \"{}\"", Self::group_label(dest))
        } else {
            "Undid sidebar change".to_owned()
        };
        push_capped(
            &mut self.sidebar_group_redo_stack,
            crate::app::SidebarGroupUndoEntry {
                id: entry.id,
                moves: applied,
                placement_moves: applied_placements,
                park_moves: applied_parks,
                resolved_hub_events: entry.resolved_hub_events,
                label: entry.label,
            },
            MAX_GROUP_UNDO_STEPS,
        );
        self.dismiss_undo_sidebar_toast(entry.id);
        self.set_notice_banner(notice);
        true
    }

    pub fn redo_sidebar_group_change(&mut self) -> bool {
        let can_group = self.can("orchestration:operate");
        while let Some(pos) = self
            .sidebar_group_redo_stack
            .iter()
            .rposition(|entry| self.can_apply_sidebar_undo_entry(entry))
        {
            let entry = self.sidebar_group_redo_stack.remove(pos);
            let applied = if can_group {
                self.replay_group_moves(entry.moves, false)
            } else {
                Vec::new()
            };
            let mut applied_placements = Vec::new();
            if can_group {
                for pm in entry.placement_moves {
                    let Some(current) = self.capture_thread_placement(&pm.thread_id) else {
                        continue;
                    };
                    if let Some(ref dest) = pm.after.group {
                        self.expand_group_sections(&dest.id);
                    }
                    self.apply_thread_placement_no_history(&pm.thread_id, &pm.after);
                    applied_placements.push(crate::app::SidebarPlacementMove {
                        thread_id: pm.thread_id,
                        before: current,
                        after: pm.after,
                    });
                }
            }
            let applied_parks = self.replay_park_moves(entry.park_moves, false);
            if applied.is_empty() && applied_placements.is_empty() && applied_parks.is_empty() {
                continue;
            }
            if !applied_parks.is_empty() {
                for ev_id in &entry.resolved_hub_events {
                    self.resolve_custom_hub_event(ev_id);
                }
            }
            let notice = if let Some(ref lbl) = entry.label {
                format!("Redid: {lbl}")
            } else if applied.len() == 1 {
                match (&applied[0].before, &applied[0].after) {
                    (_, Some(dest)) => format!("Redid: moved to \"{}\"", Self::group_label(dest)),
                    (Some(prev), None) => format!("Redid: removed from \"{}\"", Self::group_label(prev)),
                    (None, None) => "Redid group change".to_owned(),
                }
            } else if let Some(prev) = applied.iter().find_map(|m| m.before.as_ref()) {
                format!("Redid: ungrouped \"{}\"", Self::group_label(prev))
            } else {
                "Redid sidebar change".to_owned()
            };
            push_capped(
                &mut self.sidebar_group_undo_stack,
                crate::app::SidebarGroupUndoEntry {
                    id: entry.id,
                    moves: applied,
                    placement_moves: applied_placements,
                    park_moves: applied_parks,
                    resolved_hub_events: entry.resolved_hub_events,
                    label: entry.label,
                },
                MAX_GROUP_UNDO_STEPS,
            );
            self.set_group_undo_notice_banner(notice);
            return true;
        }
        false
    }

    pub fn is_thread_being_dragged(&self, thread: &ThreadShell) -> bool {
        let Some(drag) = self.sidebar_dragging_thread.as_ref() else {
            return false;
        };
        match &drag.kind {
            crate::app::SidebarDragKind::Thread { thread_id, .. } => thread.id == *thread_id,
            crate::app::SidebarDragKind::Group {
                group_id,
                source_section,
                ..
            } => {
                let thread_section = if thread.is_pinned() {
                    crate::app::SidebarListSection::Pinned
                } else {
                    crate::app::SidebarListSection::Active
                };
                thread_section == *source_section
                    && thread
                        .group
                        .as_ref()
                        .is_some_and(|g| g.id == *group_id)
            }
        }
    }

    pub fn is_group_being_dragged(
        &self,
        group_id: &str,
        section: crate::app::SidebarListSection,
    ) -> bool {
        self.sidebar_dragging_thread.as_ref().is_some_and(|drag| {
            matches!(
                &drag.kind,
                crate::app::SidebarDragKind::Group {
                    group_id: gid,
                    source_section,
                    ..
                } if gid == group_id && *source_section == section
            )
        })
    }

    pub fn start_sidebar_thread_drag(&mut self, drag: crate::app::SidebarThreadDrag) {
        self.sidebar_dragging_thread = Some(drag);
        self.sidebar_drag_target = None;
        self.close_thread_context_menu();
        self.close_group_menu();
        self.sidebar_snooze_menu_thread = None;
    }

    pub fn set_sidebar_drag_target(&mut self, target: Option<crate::app::SidebarDropTarget>) {
        self.sidebar_drag_target = target;
    }

    pub fn clear_sidebar_drag(&mut self) {
        self.sidebar_dragging_thread = None;
        self.sidebar_drag_target = None;
    }

    /// Top-level visual units (`Thread` or `Group`) in exact displayed order for `section`.
    fn sidebar_section_units(
        &self,
        section: crate::app::SidebarListSection,
    ) -> Vec<(crate::app::SidebarReorderUnit, Vec<String>)> {
        let parts = self.partition_lab_threads();
        let rows = match section {
            crate::app::SidebarListSection::Pinned => parts.pinned,
            crate::app::SidebarListSection::Active => parts.active,
        };
        let mut group_members: HashMap<&str, Vec<String>> = HashMap::new();
        for t in &rows {
            if let Some(g) = t.group.as_ref()
                && !g.id.is_empty()
            {
                group_members
                    .entry(g.id.as_str())
                    .or_default()
                    .push(t.id.clone());
            }
        }
        let mut emitted: HashSet<&str> = HashSet::new();
        let mut units = Vec::new();
        for t in &rows {
            if let Some(g) = t.group.as_ref()
                && !g.id.is_empty()
            {
                if emitted.insert(g.id.as_str())
                    && let Some(members) = group_members.remove(g.id.as_str())
                    && !members.is_empty()
                {
                    units.push((crate::app::SidebarReorderUnit::Group(g.id.clone()), members));
                }
                continue;
            }
            units.push((
                crate::app::SidebarReorderUnit::Thread(t.id.clone()),
                vec![t.id.clone()],
            ));
        }
        units
    }

    /// Effective fractional order keys for threads in `section`, matching what the sorter uses.
    fn effective_section_keys(
        &self,
        section: crate::app::SidebarListSection,
    ) -> HashMap<String, Option<String>> {
        let side_chats = self.side_chats_by_parent();
        let mut map = HashMap::new();
        for t in &self.threads {
            if t.deleted_at.is_some()
                || t.is_archived()
                || !t.is_listed()
                || !self.thread_visible_in_sidebar(&t.id)
            {
                continue;
            }
            match section {
                crate::app::SidebarListSection::Pinned => {
                    if t.is_pinned() {
                        map.insert(
                            t.id.clone(),
                            t.pin_order_key
                                .as_deref()
                                .filter(|k| !k.is_empty())
                                .map(str::to_owned),
                        );
                    }
                }
                crate::app::SidebarListSection::Active => {
                    if !t.is_pinned() && !t.is_settled() && !t.is_snoozed() {
                        map.insert(
                            t.id.clone(),
                            Some(self.inbox_thread_sort_key_with_side_chats(t, &side_chats)),
                        );
                    }
                }
            }
        }
        map
    }

    /// Computes a stamp `(stamp_ms, stamp_iso)` guaranteed `>= max(adjusted_now, max_inbox_ms)`
    /// for all given threads so `inbox_thread_sort_key_with_side_chats` honors freshly written
    /// `active_order_key` values immediately without fractional-second truncation.
    fn active_reorder_stamp(&self, thread_ids: &[String]) -> (i64, String) {
        let side_chats = self.side_chats_by_parent();
        let mut max_ms = self.adjusted_epoch_ms();
        for id in thread_ids {
            if let Some(t) = self.thread_by_id(id) {
                let returned_ms =
                    parse_iso8601_utc_ms(self.inbox_time(t, &side_chats)).unwrap_or(0);
                max_ms = max_ms.max(returned_ms);
            }
        }
        let stamp_secs = (max_ms.saturating_add(999)).div_euclid(1000);
        (max_ms, iso8601_utc_from_epoch_secs(stamp_secs))
    }

    fn next_top_pinned_order_key(&self) -> Option<String> {
        super::sidebar_order::top_of_pinned_run_order_key(
            self.threads
                .iter()
                .filter(|t| t.is_pinned() && !t.is_archived() && t.deleted_at.is_none())
                .map(|t| t.pin_order_key.as_deref()),
        )
    }

    pub(super) fn resolve_group_by_id(&self, group_id: &str) -> Option<crate::protocol::ThreadGroup> {
        self.threads
            .iter()
            .filter(|t| t.deleted_at.is_none())
            .find_map(|t| t.group.as_deref().filter(|g| g.id == group_id).cloned())
    }

    fn commit_sidebar_placement_moves(
        &mut self,
        touched_ids: &[String],
        before_map: &HashMap<String, crate::app::SidebarThreadPlacement>,
        notice: String,
    ) {
        let mut seen = HashSet::new();
        let mut placement_moves = Vec::new();
        for id in touched_ids {
            if !seen.insert(id.as_str()) {
                continue;
            }
            let Some(before) = before_map.get(id).cloned() else {
                continue;
            };
            let Some(after) = self.capture_thread_placement(id) else {
                continue;
            };
            if before != after {
                placement_moves.push(crate::app::SidebarPlacementMove {
                    thread_id: id.clone(),
                    before,
                    after,
                });
            }
        }
        if !placement_moves.is_empty() {
            self.push_sidebar_undo_entry(crate::app::SidebarGroupUndoEntry {
                placement_moves,
                label: Some(notice.clone()),
                ..Default::default()
            });
            self.set_group_undo_notice_banner(notice);
        }
    }

    fn capture_thread_placements(
        &self,
        thread_ids: &[String],
    ) -> HashMap<String, SidebarThreadPlacement> {
        thread_ids
            .iter()
            .filter_map(|id| self.capture_thread_placement(id).map(|p| (id.clone(), p)))
            .collect()
    }

    fn apply_section_order_key(
        &mut self,
        thread_id: &str,
        section: SidebarListSection,
        order_key: String,
        stamp_iso: &str,
    ) {
        let Some(mut placement) = self.capture_thread_placement(thread_id) else {
            return;
        };
        match section {
            SidebarListSection::Pinned => {
                placement.pin_order_key = Some(order_key);
            }
            SidebarListSection::Active => {
                placement.active_order_key = Some(order_key);
                placement.active_order_at = Some(stamp_iso.to_owned());
            }
        }
        self.apply_thread_placement_no_history(thread_id, &placement);
    }

    /// Whether the user decides where the thread is in the list, rather than its state or a
    /// search.
    pub fn is_thread_orderable(&self, thread_id: &str) -> bool {
        self.sidebar_unit_of(thread_id).is_some()
    }

    /// The part of the list a thread is in and its place there, where the order is the user's.
    #[allow(clippy::type_complexity)]
    fn sidebar_unit_of(
        &self,
        thread_id: &str,
    ) -> Option<(
        crate::app::SidebarListSection,
        Vec<(crate::app::SidebarReorderUnit, Vec<String>)>,
        usize,
    )> {
        use crate::app::SidebarListSection::{Active, Pinned};
        if !self.can("orchestration:operate")
            || self.boring_sidebar_enabled
            || !self.search.text.trim().is_empty()
        {
            return None;
        }
        [Pinned, Active].into_iter().find_map(|section| {
            let units = self.sidebar_section_units(section);
            let at = units.iter().position(|(_, ids)| ids.iter().any(|id| id == thread_id))?;
            Some((section, units, at))
        })
    }

    /// The drag and drop that moves a thread one place up or down. Among others of its group it
    /// stays with them; a thread that is all there is of its group takes the group along.
    fn sidebar_step(
        &self,
        thread_id: &str,
        up: bool,
    ) -> Option<(crate::app::SidebarThreadDrag, crate::app::SidebarDropTarget)> {
        use crate::app::{
            SidebarDragKind, SidebarDropEdge, SidebarDropTarget, SidebarReorderUnit,
            SidebarThreadDrag,
        };
        let (section, units, at) = self.sidebar_unit_of(thread_id)?;
        let edge = if up { SidebarDropEdge::Before } else { SidebarDropEdge::After };
        let beside = |at: usize, len: usize| {
            if up { at.checked_sub(1) } else { Some(at + 1).filter(|next| *next < len) }
        };
        let (unit, members) = &units[at];
        let thread = |source_group_id| SidebarDragKind::Thread {
            thread_id: thread_id.to_owned(),
            source_group_id,
            source_section: section,
        };
        let (kind, target) = match unit {
            SidebarReorderUnit::Group(group_id) if members.len() > 1 => {
                let member = members.iter().position(|id| id == thread_id)?;
                let member_id = members[beside(member, members.len())?].clone();
                let target = SidebarDropTarget::GroupMemberSlot {
                    section,
                    group_id: group_id.clone(),
                    member_id,
                    edge,
                };
                (thread(Some(group_id.clone())), target)
            }
            unit => {
                let next = units[beside(at, units.len())?].0.clone();
                let kind = match unit {
                    SidebarReorderUnit::Group(group_id) => SidebarDragKind::Group {
                        group_id: group_id.clone(),
                        source_section: section,
                        member_count: members.len(),
                    },
                    SidebarReorderUnit::Thread(_) => thread(None),
                };
                (kind, SidebarDropTarget::SectionSlot { section, unit: next, edge })
            }
        };
        let title = self.thread_by_id(thread_id)?.title.clone();
        Some((SidebarThreadDrag { kind, title, project_title: String::new() }, target))
    }

    pub fn can_move_thread(&self, thread_id: &str, up: bool) -> bool {
        self.sidebar_step(thread_id, up).is_some()
    }

    /// Moves a thread one place in the list, as dragging it there would.
    pub fn move_thread(&mut self, thread_id: &str, up: bool) -> bool {
        let Some((drag, target)) = self.sidebar_step(thread_id, up) else { return false };
        self.drop_sidebar_drag(&drag, target);
        self.sidebar_reveal_thread = Some(thread_id.to_owned());
        true
    }

    pub fn move_selected_thread_up(&mut self) -> bool {
        self.selected_thread.clone().is_some_and(|id| self.move_thread(&id, true))
    }

    pub fn move_selected_thread_down(&mut self) -> bool {
        self.selected_thread.clone().is_some_and(|id| self.move_thread(&id, false))
    }

    /// Applies an Electron-compatible sidebar drag-and-drop (reordering standalone threads,
    /// reordering within a group, moving into/out of groups, dragging whole groups, and
    /// dragging across Pinned <-> Active), emitting `thread.pin`, `thread.unpin`,
    /// `thread.pin.reorder`, `thread.active.reorder`, and `thread.group.set` as needed.
    pub fn drop_sidebar_drag(
        &mut self,
        drag: &crate::app::SidebarThreadDrag,
        target: crate::app::SidebarDropTarget,
    ) {
        use crate::app::{
            SidebarDragKind, SidebarDropEdge, SidebarDropTarget, SidebarListSection,
            SidebarReorderUnit,
        };
        use super::sidebar_order::{order_keys_within, pin_order_key_between};

        self.clear_sidebar_drag();
        if !self.can("orchestration:operate") {
            return;
        }

        match (&drag.kind, target) {
            // ── Ungroup drop bar / empty space ──────────────────────────────────────────────
            (SidebarDragKind::Thread { thread_id, .. }, SidebarDropTarget::Ungroup) => {
                self.drop_thread_out_of_group(thread_id);
            }
            (SidebarDragKind::Group { .. }, SidebarDropTarget::Ungroup)
            | (SidebarDragKind::Group { .. }, SidebarDropTarget::Group(_))
            | (SidebarDragKind::Group { .. }, SidebarDropTarget::GroupMemberSlot { .. }) => {}

            // ── Reorder an entire group within its section ──────────────────────────────────
            (
                SidebarDragKind::Group {
                    group_id: drag_gid,
                    source_section,
                    ..
                },
                target_slot,
            ) => {
                let target_section = match &target_slot {
                    SidebarDropTarget::SectionSlot { section, .. }
                    | SidebarDropTarget::SectionBoundary { section, .. } => *section,
                    _ => return,
                };
                if target_section != *source_section {
                    return;
                }
                let mut units = self.sidebar_section_units(target_section);
                let Some(orig_idx) = units.iter().position(|(u, _)| {
                    matches!(u, SidebarReorderUnit::Group(gid) if gid == drag_gid)
                }) else {
                    return;
                };
                let original_order: Vec<SidebarReorderUnit> =
                    units.iter().map(|(u, _)| u.clone()).collect();
                let (drag_unit, drag_members) = units.remove(orig_idx);
                if drag_members.is_empty() {
                    return;
                }
                let Some(insert_at) = resolve_section_insert_index(&units, &target_slot) else {
                    return;
                };
                units.insert(insert_at, (drag_unit, drag_members));
                let new_order: Vec<SidebarReorderUnit> =
                    units.iter().map(|(u, _)| u.clone()).collect();
                if new_order == original_order {
                    return;
                }

                let keys_by_id = self.effective_section_keys(target_section);
                let all_section_ids: Vec<String> = units
                    .iter()
                    .flat_map(|(_, members)| members.iter().cloned())
                    .collect();
                let (stamp_ms, stamp_iso) = self.active_reorder_stamp(&all_section_ids);
                let top_key = (target_section == SidebarListSection::Active)
                    .then(|| super::sidebar_order::active_order_key_at(stamp_ms));

                let (assignments, _) = allocate_unit_keys_or_spread(
                    &units,
                    insert_at,
                    &all_section_ids,
                    &keys_by_id,
                    top_key.as_deref(),
                );

                let touched_ids: Vec<String> =
                    assignments.iter().map(|(id, _)| id.clone()).collect();
                let before_map = self.capture_thread_placements(&touched_ids);

                for (tid, order_key) in assignments {
                    self.apply_section_order_key(&tid, target_section, order_key, &stamp_iso);
                }

                let label = self
                    .resolve_group_by_id(drag_gid)
                    .map(|g| Self::group_label(&g).to_owned())
                    .unwrap_or_else(|| drag.title.clone());
                self.commit_sidebar_placement_moves(
                    &touched_ids,
                    &before_map,
                    format!("Moved group \"{label}\""),
                );
            }

            // ── Reorder / move a single thread ──────────────────────────────────────────────
            (
                SidebarDragKind::Thread {
                    thread_id,
                    source_group_id,
                    source_section,
                },
                target_slot,
            ) => {
                let tid = thread_id.clone();
                let Some(before_self) = self.capture_thread_placement(&tid) else {
                    return;
                };
                let (target_section, dest_group_id) = match &target_slot {
                    SidebarDropTarget::Group(gid) => {
                        // Look up which section holds this group (prefer source_section if present there).
                        let in_pinned = self
                            .sidebar_section_units(SidebarListSection::Pinned)
                            .iter()
                            .any(|(u, _)| matches!(u, SidebarReorderUnit::Group(g) if g == gid));
                        let in_active = self
                            .sidebar_section_units(SidebarListSection::Active)
                            .iter()
                            .any(|(u, _)| matches!(u, SidebarReorderUnit::Group(g) if g == gid));
                        let sec = if *source_section == SidebarListSection::Pinned && in_pinned {
                            SidebarListSection::Pinned
                        } else if *source_section == SidebarListSection::Active && in_active {
                            SidebarListSection::Active
                        } else if in_pinned {
                            SidebarListSection::Pinned
                        } else {
                            SidebarListSection::Active
                        };
                        (sec, Some(gid.clone()))
                    }
                    SidebarDropTarget::GroupMemberSlot {
                        section, group_id, ..
                    } => (*section, Some(group_id.clone())),
                    SidebarDropTarget::SectionSlot { section, .. }
                    | SidebarDropTarget::SectionBoundary { section, .. } => (*section, None),
                    SidebarDropTarget::Ungroup => unreachable!(),
                };

                let dest_group = match dest_group_id.as_deref() {
                    Some(gid) => match self.resolve_group_by_id(gid) {
                        Some(g) => Some(g),
                        None => return,
                    },
                    None => None,
                };

                let source_keys = self.effective_section_keys(*source_section);
                let mut target_keys = if *source_section == target_section {
                    source_keys.clone()
                } else {
                    self.effective_section_keys(target_section)
                };

                // Heir rule: if `tid` was the first (anchor) member of its old group in `source_section`
                // and is leaving that first position, hand `tid`'s old key to the next member so the
                // old group never teleports.
                let mut heir_write: Option<(String, SidebarListSection, String)> = None;
                let source_units = self.sidebar_section_units(*source_section);
                if let Some(old_gid) = source_group_id.as_deref()
                    && let Some((_, old_members)) = source_units.iter().find(|(u, _)| {
                        matches!(u, SidebarReorderUnit::Group(g) if g == old_gid)
                    })
                    && old_members.first().map(String::as_str) == Some(tid.as_str())
                    && let Some(next_member) = old_members.get(1)
                {
                    let stays_first_in_same_group = *source_section == target_section
                        && dest_group_id.as_deref() == Some(old_gid)
                        && (matches!(&target_slot, SidebarDropTarget::Group(_))
                            || matches!(
                                &target_slot,
                                SidebarDropTarget::GroupMemberSlot {
                                    member_id,
                                    edge: SidebarDropEdge::Before,
                                    ..
                                } if member_id == next_member || member_id == &tid
                            ));
                    if !stays_first_in_same_group
                        && let Some(own_key) =
                            source_keys.get(&tid).and_then(Option::as_deref)
                    {
                        heir_write = Some((
                            next_member.clone(),
                            *source_section,
                            own_key.to_owned(),
                        ));
                        if *source_section == target_section {
                            target_keys.insert(next_member.clone(), Some(own_key.to_owned()));
                        }
                    }
                }

                // Build units of `target_section`, removing `tid` from its current slot if present.
                let mut units = self.sidebar_section_units(target_section);
                let original_flat_ids: Vec<String> = units
                    .iter()
                    .flat_map(|(_, m)| m.iter().cloned())
                    .collect();

                for (_, members) in &mut units {
                    members.retain(|id| id != &tid);
                }
                units.retain(|(_, members)| !members.is_empty());

                // Collect section IDs (including `tid` and potential heir) for timestamp calculation.
                let mut all_ids_for_stamp: Vec<String> = units
                    .iter()
                    .flat_map(|(_, m)| m.iter().cloned())
                    .collect();
                all_ids_for_stamp.push(tid.clone());
                if let Some((ref hid, _, _)) = heir_write {
                    all_ids_for_stamp.push(hid.clone());
                }
                let (stamp_ms, stamp_iso) = self.active_reorder_stamp(&all_ids_for_stamp);
                let top_key = (target_section == SidebarListSection::Active)
                    .then(|| super::sidebar_order::active_order_key_at(stamp_ms));

                let mut target_writes: Vec<(String, String)> = Vec::new();
                let mut changed = *source_section != target_section
                    || source_group_id.as_deref() != dest_group_id.as_deref();

                match &target_slot {
                    SidebarDropTarget::SectionSlot { .. }
                    | SidebarDropTarget::SectionBoundary { .. } => {
                        let Some(insert_at) = resolve_section_insert_index(&units, &target_slot)
                        else {
                            return;
                        };

                        let mut preview_units = units.clone();
                        preview_units.insert(
                            insert_at,
                            (SidebarReorderUnit::Thread(tid.clone()), vec![tid.clone()]),
                        );
                        let new_flat_ids: Vec<String> = preview_units
                            .iter()
                            .flat_map(|(_, m)| m.iter().cloned())
                            .collect();
                        if !changed && new_flat_ids == original_flat_ids {
                            return;
                        }
                        changed = true;

                        let (writes, _) = allocate_unit_keys_or_spread(
                            &preview_units,
                            insert_at,
                            &new_flat_ids,
                            &target_keys,
                            top_key.as_deref(),
                        );
                        target_writes.extend(writes);
                    }

                    SidebarDropTarget::Group(target_gid)
                    | SidebarDropTarget::GroupMemberSlot {
                        group_id: target_gid,
                        ..
                    } => {
                        let Some(unit_idx) = units.iter().position(|(u, _)| {
                            matches!(u, SidebarReorderUnit::Group(g) if g == target_gid)
                        }) else {
                            return;
                        };
                        let existing_members = units[unit_idx].1.clone();
                        let insert_pos = match &target_slot {
                            SidebarDropTarget::Group(_) => existing_members.len(),
                            SidebarDropTarget::GroupMemberSlot {
                                member_id, edge, ..
                            } => {
                                let Some(pos) =
                                    existing_members.iter().position(|id| id == member_id)
                                else {
                                    return;
                                };
                                match edge {
                                    SidebarDropEdge::Before => pos,
                                    SidebarDropEdge::After => pos + 1,
                                }
                            }
                            _ => unreachable!(),
                        };

                        let mut new_members = existing_members.clone();
                        new_members.insert(insert_pos, tid.clone());
                        let mut preview_units = units.clone();
                        preview_units[unit_idx].1 = new_members.clone();
                        let new_flat_ids: Vec<String> = preview_units
                            .iter()
                            .flat_map(|(_, m)| m.iter().cloned())
                            .collect();
                        if !changed && new_flat_ids == original_flat_ids {
                            return;
                        }
                        changed = true;

                        let prev_unit_key = unit_idx
                            .checked_sub(1)
                            .and_then(|i| units[i].1.first())
                            .and_then(|id| target_keys.get(id).and_then(Option::as_deref));
                        let next_unit_key = units
                            .get(unit_idx + 1)
                            .and_then(|(_, m)| m.first())
                            .and_then(|id| target_keys.get(id).and_then(Option::as_deref));

                        let taken: HashSet<String> = target_keys
                            .iter()
                            .filter(|(id, _)| id.as_str() != tid.as_str())
                            .filter_map(|(_, k)| k.clone())
                            .collect();

                        let chosen_key: Option<String> = if insert_pos == 0 {
                            let after_first = new_members
                                .get(1)
                                .and_then(|id| target_keys.get(id).and_then(Option::as_deref));
                            let prev_usable = unit_idx == 0 || prev_unit_key.is_some();
                            if prev_usable && after_first.is_some() {
                                order_keys_within(
                                    prev_unit_key,
                                    after_first,
                                    &taken,
                                    1,
                                    top_key.as_deref(),
                                )
                                .and_then(|mut v| v.pop())
                            } else {
                                None
                            }
                        } else {
                            let before_member = new_members
                                .get(insert_pos - 1)
                                .and_then(|id| target_keys.get(id).and_then(Option::as_deref));
                            let after_member = new_members
                                .get(insert_pos + 1)
                                .and_then(|id| target_keys.get(id).and_then(Option::as_deref));
                            let effective_after = after_member.or_else(|| {
                                next_unit_key.filter(|nk| {
                                    before_member.is_some_and(|bk| bk < *nk)
                                })
                            });
                            let after_usable =
                                insert_pos + 1 >= new_members.len() || after_member.is_some();
                            if before_member.is_some() && after_usable {
                                order_keys_within(
                                    before_member,
                                    effective_after,
                                    &taken,
                                    1,
                                    None,
                                )
                                .and_then(|mut v| v.pop())
                                .or_else(|| {
                                    // Last member fallback when next_unit_key was too tight:
                                    if after_member.is_none() {
                                        pin_order_key_between(before_member, None)
                                    } else {
                                        None
                                    }
                                })
                            } else {
                                None
                            }
                        };

                        if let Some(key) = chosen_key {
                            target_writes.push((tid.clone(), key));
                        } else {
                            // Fallback: re-key this group cleanly between its neighboring units,
                            // or spread the entire section if neighboring units are keyless/tied.
                            let (writes, rewrote_section) = allocate_unit_keys_or_spread(
                                &preview_units,
                                unit_idx,
                                &new_flat_ids,
                                &target_keys,
                                top_key.as_deref(),
                            );
                            if rewrote_section
                                || heir_write
                                    .as_ref()
                                    .is_some_and(|(hid, _, _)| new_members.iter().any(|id| id == hid))
                            {
                                heir_write = None;
                            }
                            target_writes.extend(writes);
                        }
                    }

                    SidebarDropTarget::Ungroup => unreachable!(),
                }

                if !changed {
                    return;
                }

                // Collect every thread we will touch for atomic undo capture.
                let mut touched_ids = vec![tid.clone()];
                if let Some((ref hid, _, _)) = heir_write {
                    touched_ids.push(hid.clone());
                }
                for (id, _) in &target_writes {
                    touched_ids.push(id.clone());
                }
                let mut before_map = self.capture_thread_placements(&touched_ids);
                before_map.entry(tid.clone()).or_insert(before_self.clone());

                // 1. Apply heir write (if not overwritten by target_writes).
                let target_write_map: HashMap<String, String> =
                    target_writes.iter().cloned().collect();
                if let Some((hid, hsec, hkey)) = heir_write
                    && !target_write_map.contains_key(&hid)
                {
                    self.apply_section_order_key(&hid, hsec, hkey, &stamp_iso);
                }

                // 2. Apply dragged thread's new group, section (pin/unpin), and order key.
                let mut self_after = before_self.clone();
                self_after.group = dest_group.clone();
                match target_section {
                    SidebarListSection::Pinned => {
                        if self_after.pinned_at.is_none() {
                            self_after.pinned_at = Some(now_iso8601_utc());
                        }
                        if let Some(key) = target_write_map.get(&tid) {
                            self_after.pin_order_key = Some(key.clone());
                        }
                    }
                    SidebarListSection::Active => {
                        self_after.pinned_at = None;
                        self_after.pin_order_key = None;
                        if let Some(key) = target_write_map.get(&tid) {
                            self_after.active_order_key = Some(key.clone());
                            self_after.active_order_at = Some(stamp_iso.clone());
                        }
                    }
                }
                self.apply_thread_placement_no_history(&tid, &self_after);

                // 3. Apply any sibling / spread order-key writes.
                for (id, order_key) in target_writes {
                    if id != tid {
                        self.apply_section_order_key(&id, target_section, order_key, &stamp_iso);
                    }
                }

                if let Some(ref g) = dest_group {
                    self.expand_group_sections(&g.id);
                }

                let notice = if *source_section != target_section {
                    match target_section {
                        SidebarListSection::Pinned => "Pinned thread".to_owned(),
                        SidebarListSection::Active => "Unpinned thread".to_owned(),
                    }
                } else if source_group_id.as_deref() != dest_group_id.as_deref() {
                    match dest_group.as_ref() {
                        Some(dest) => format!("Moved to \"{}\"", Self::group_label(dest)),
                        None => match before_self.group.as_ref() {
                            Some(prev) => format!("Removed from \"{}\"", Self::group_label(prev)),
                            None => "Reordered thread".to_owned(),
                        },
                    }
                } else {
                    "Reordered thread".to_owned()
                };
                self.commit_sidebar_placement_moves(&touched_ids, &before_map, notice);
            }
        }
    }

    #[cfg(test)]
    pub fn drop_thread_into_group(
        &mut self,
        thread_id: &str,
        group: crate::protocol::ThreadGroup,
        collapse_id: Option<&str>,
    ) {
        self.clear_sidebar_drag();
        let already_in = self
            .thread_by_id(thread_id)
            .and_then(|t| t.group.as_ref())
            .is_some_and(|g| g.id == group.id);
        if already_in {
            return;
        }
        if let Some(cid) = collapse_id {
            self.collapsed_groups.remove(cid);
        }
        self.expand_group_sections(&group.id);
        self.set_thread_group_by_id(thread_id, Some(group));
    }

    pub fn drop_thread_out_of_group(&mut self, thread_id: &str) {
        self.clear_sidebar_drag();
        let is_grouped = self
            .thread_by_id(thread_id)
            .is_some_and(|t| t.group.is_some());
        if is_grouped {
            self.set_thread_group_by_id(thread_id, None);
        }
    }

    pub fn resolve_new_group_name(&self, thread_id: &str, raw: &str) -> NewGroupResolution {
        let name = raw.trim();
        if name.is_empty() {
            return NewGroupResolution::Empty;
        }
        if name.chars().count() > MAX_THREAD_GROUP_NAME_CHARS {
            return NewGroupResolution::TooLong;
        }
        if let Some(current) = self
            .thread_by_id(thread_id)
            .and_then(|t| t.group.as_deref())
            .filter(|g| g.name.trim().eq_ignore_ascii_case(name))
        {
            return NewGroupResolution::AlreadyMember(current.clone());
        }
        if let Some(existing) = self
            .existing_thread_groups()
            .into_iter()
            .find(|g| g.name.trim().eq_ignore_ascii_case(name))
        {
            return NewGroupResolution::JoinExisting(existing);
        }
        NewGroupResolution::CreateNew(name.to_owned())
    }

    /// Asks for a name to create a new sidebar group for `thread_id` (works from any sidebar
    /// section, including Working / Snoozed / Settled shelves and Classic mode).
    pub fn open_new_group_dialog(&mut self, thread_id: String) {
        if !self.can("orchestration:operate") {
            return;
        }
        if !self
            .thread_by_id(&thread_id)
            .is_some_and(|t| !t.is_archived())
        {
            return;
        }
        self.close_group_menu();
        self.close_thread_context_menu();
        self.sidebar_snooze_menu_thread = None;
        self.open_modal(ActiveModal::NewGroup);
        let mut input = TextEdit::new("");
        input.focused = true;
        self.new_group_dialog = Some(NewGroupDialog { thread_id, input });
    }

    /// The field of the New Group dialog. It only draws while the dialog is open.
    pub fn new_group_input(&mut self) -> &mut TextEdit {
        &mut self
            .new_group_dialog
            .get_or_insert_with(|| NewGroupDialog {
                thread_id: String::new(),
                input: TextEdit::new(""),
            })
            .input
    }

    /// Creates (or joins an exact-name match of) the group typed in the New Group dialog.
    pub fn submit_new_group_dialog(&mut self, tx: &mut Tx) {
        let Some(asked) = self.new_group_dialog.as_ref() else {
            return;
        };
        let thread_id = asked.thread_id.clone();
        let group = match self.resolve_new_group_name(&thread_id, &asked.input.text) {
            NewGroupResolution::JoinExisting(existing) => existing,
            NewGroupResolution::CreateNew(name) => crate::protocol::ThreadGroup {
                id: format!("grp-{}", Uuid::new_v4()),
                name,
            },
            NewGroupResolution::Empty
            | NewGroupResolution::TooLong
            | NewGroupResolution::AlreadyMember(_) => return,
        };
        self.close_modals();
        self.expand_group_sections(&group.id);
        self.set_thread_group_by_id(&thread_id, Some(group));
        self.apply_pending_layout_effects(tx);
    }

    #[cfg(test)]
    pub fn create_new_group_for_thread(&mut self, thread_id: &str) {
        let seed_name = self
            .thread_by_id(thread_id)
            .map(|t| t.title.trim().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "New group".to_owned());
        let group = crate::protocol::ThreadGroup {
            id: format!("grp-{}", Uuid::new_v4()),
            name: seed_name,
        };
        let group_id = group.id.clone();
        self.set_thread_group_with_notice(thread_id, Some(group), false);
        self.start_rename_group(&group_id);
    }

    pub fn start_side_chat_for_thread(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        if self.selected_thread.as_deref() != Some(thread_id) {
            self.select_thread(thread_id.to_owned());
        }
        self.start_side_chat(None);
    }

    pub fn group_member_ids(&self, group_id: &str) -> Vec<String> {
        self.threads
            .iter()
            .filter(|t| {
                t.is_listed()
                    && !t.is_archived()
                    && t.group.as_ref().is_some_and(|g| g.id == group_id)
            })
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn new_thread_in_group(&mut self, group_id: &str) {
        self.close_group_menu();
        let Some(sample) = self
            .threads
            .iter()
            .find(|t| t.group.as_ref().is_some_and(|g| g.id == group_id))
            .cloned()
        else {
            return;
        };
        let Some(group) = sample.group.as_deref().cloned() else {
            return;
        };
        let Some(project) = self
            .project_for(&sample.project_id)
            .cloned()
            .or_else(|| self.projects.first().cloned())
        else {
            return;
        };
        let model_selection = if !sample.model_selection.model.is_empty() {
            (*sample.model_selection).clone()
        } else {
            self.preferred_new_thread_model(&project)
        };
        self.create_or_launch_thread(
            project,
            "New thread".to_owned(),
            model_selection,
            sample.runtime_mode.clone(),
            true,
            Some(group),
            None,
            None,
            None,
        );
    }

    pub fn toggle_pin_group(&mut self, group_id: &str) {
        self.close_group_menu();
        let ids = self.group_member_ids(group_id);
        if ids.is_empty() {
            return;
        }
        let all_pinned = ids.iter().all(|id| {
            self.threads
                .iter()
                .find(|t| t.id == *id)
                .is_some_and(ThreadShell::is_pinned)
        });
        let target_pinned = !all_pinned;
        let now = now_iso8601_utc();
        let pin_keys: Vec<Option<String>> = if target_pinned {
            let existing: HashSet<String> = self
                .threads
                .iter()
                .filter(|t| t.is_pinned() && !t.is_archived() && t.deleted_at.is_none())
                .filter_map(|t| t.pin_order_key.as_deref().map(str::to_owned))
                .collect();
            let first_existing = existing.iter().min().map(String::as_str);
            super::sidebar_order::order_keys_within(None, first_existing, &existing, ids.len(), None)
                .map(|keys| keys.into_iter().map(Some).collect())
                .unwrap_or_else(|| vec![None; ids.len()])
        } else {
            vec![None; ids.len()]
        };
        for (tid, order_key) in ids.into_iter().zip(pin_keys) {
            if let Some(t) = self.threads.iter_mut().find(|t| t.id == tid) {
                t.pinned_at = if target_pinned { Some(Box::<str>::from(now.as_str())) } else { None };
                t.pin_order_key = if target_pinned {
                    order_key.as_deref().map(Box::<str>::from)
                } else {
                    None
                };
            }
            self.send_live_for_thread(
                &tid,
                ClientCommand::SetThreadPinned {
                    thread_id: tid.clone(),
                    pinned: target_pinned,
                    order_key,
                },
            );
        }
    }

    pub fn toggle_settle_group(&mut self, group_id: &str) {
        self.close_group_menu();
        let ids = self.group_member_ids(group_id);
        let all_settled = ids
            .iter()
            .all(|id| self.thread_by_id(id).is_some_and(ThreadShell::is_settled));
        self.set_threads_settled(&ids, !all_settled);
    }

    /// Snoozes or wakes the members it applies to. One waiting on the user stays where it is.
    pub fn snooze_group_preset(&mut self, group_id: &str, preset: &str) {
        self.close_group_menu();
        let waking = preset == "unsnooze";
        let mut ids = self.group_member_ids(group_id);
        ids.retain(|id| {
            self.thread_by_id(id).is_some_and(|t| {
                if waking { t.is_snoozed() } else { self.can_snooze_thread(t) }
            })
        });
        for tid in ids {
            if waking {
                self.unsnooze_thread(&tid);
            } else {
                self.snooze_thread_preset(&tid, preset);
            }
        }
    }

    pub fn ungroup_threads(&mut self, group_id: &str) {
        self.close_group_menu();
        let ids = self.group_member_ids(group_id);
        let mut moves = Vec::new();
        let mut group_name: Option<String> = None;
        for tid in ids {
            let before = self
                .threads
                .iter()
                .find(|t| t.id == tid)
                .and_then(|t| t.group.as_deref().cloned());
            let Some(prev) = before else {
                continue;
            };
            if group_name.is_none() {
                group_name = Some(Self::group_label(&prev).to_owned());
            }
            self.apply_thread_group_no_history(&tid, None);
            moves.push(crate::app::SidebarGroupMove {
                thread_id: tid,
                before: Some(prev),
                after: None,
            });
        }
        if !moves.is_empty() {
            self.push_sidebar_group_undo(moves);
            let label = group_name.unwrap_or_else(|| "group".to_owned());
            self.set_group_undo_notice_banner(format!("Ungrouped \"{label}\""));
        }
    }

    /// Returns visible inbox thread IDs in exact displayed top-to-bottom order (Pinned then Active,
    /// with group members kept adjacent) so parking the selected thread advances to its neighbor
    /// instead of jumping back to index 0.
    fn ordered_lab_inbox_ids(&self) -> Vec<String> {
        [SidebarListSection::Pinned, SidebarListSection::Active]
            .into_iter()
            .flat_map(|section| self.sidebar_section_units(section))
            .flat_map(|(_, members)| members)
            .collect()
    }

    /// Auto-advances selection to the immediately adjacent inbox thread when the user settles or
    /// snoozes the currently open thread (matching Electron's `shouldNavigateAfterThreadPark`).
    /// Never leaves non-thread pages (such as HQ, PRs, Automations, or Usage) when settling from
    /// there.
    pub(super) fn advance_selection_after_parking(
        &mut self,
        parked_id: &str,
        before_order: &[String],
    ) {
        if !self.on_threads_page() || self.selected_thread.as_deref() != Some(parked_id) {
            return;
        }
        let is_eligible = |id: &str| {
            id != parked_id
                && self.thread_by_id(id).is_some_and(|t| {
                    !t.is_archived() && !t.is_settled() && !t.is_snoozed()
                })
        };
        let next_id = before_order
            .iter()
            .position(|id| id == parked_id)
            .and_then(|idx| {
                before_order[idx + 1..]
                    .iter()
                    .find(|id| is_eligible(id))
                    .or_else(|| before_order[..idx].iter().rev().find(|id| is_eligible(id)))
                    .cloned()
            })
            .or_else(|| {
                let parts = self.partition_lab_threads();
                parts
                    .active
                    .iter()
                    .chain(&parts.pinned)
                    .find(|t| t.id != parked_id)
                    .map(|t| t.id.clone())
            });
        if let Some(next_id) = next_id {
            self.select_thread(next_id);
        }
    }

    pub fn set_thread_filter(&mut self, filter: ThreadFilter) {
        self.thread_filter = filter;
        if filter == ThreadFilter::Archived {
            self.send_live(ClientCommand::LoadArchivedThreads);
        }
    }

    #[cfg(test)]
    pub fn filtered_threads_for_project(&self, project_id: &str) -> Vec<&ThreadShell> {
        let folders = self.sidebar_folders().folders;
        folders.into_iter().find(|(p, _)| p.id == project_id).map(|(_, rows)| rows).unwrap_or_default()
    }

    pub fn toggle_pin_thread_by_id(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let Some(thr) = self.thread_by_id(thread_id).cloned() else {
            return;
        };
        if !self.can("orchestration:operate") {
            return;
        }
        let next_pinned = !thr.is_pinned();
        let order_key = if next_pinned {
            self.next_top_pinned_order_key()
        } else {
            None
        };
        if let Some(t) = self.threads.iter_mut().find(|t| t.id == thread_id) {
            t.pinned_at = next_pinned.then(|| now_iso8601_utc().into_boxed_str());
            t.pin_order_key = if next_pinned {
                order_key.as_deref().map(Box::<str>::from)
            } else {
                None
            };
        }
        self.send_live_for_thread(
            thread_id,
            ClientCommand::SetThreadPinned {
                thread_id: thr.id,
                pinned: next_pinned,
                order_key,
            },
        );
    }

    pub fn toggle_pin_active_thread(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        self.toggle_pin_thread_by_id(&tid);
    }

    /// Whether a thread can be put aside for later. Not once it is settled or archived, nor while
    /// [`Self::snooze_blocked_reason`] has something to say.
    pub fn can_snooze_thread(&self, thread: &ThreadShell) -> bool {
        self.can_organize_threads()
            && !thread.is_settled()
            && !thread.is_archived()
            && Self::snooze_blocked_reason(thread).is_none()
    }

    /// Why a thread can't be snoozed right now. Same rule as web's `canSnooze`: a running turn
    /// carries on out of sight, but a request would wake the thread at once.
    pub(super) fn snooze_blocked_reason(thread: &ThreadShell) -> Option<&'static str> {
        let question = |kind: &str| matches!(kind, "user_input" | "user-input");
        if thread
            .pending_runtime_request
            .as_ref()
            .is_some_and(|r| !r.request_kind.as_deref().is_some_and(question))
        {
            return Some("This thread is waiting on you. Respond to it before snoozing.");
        }
        if thread.waits_on_user_action() || thread.pending_guest_message_count > 0 {
            return Some("This thread is waiting on you. Respond to it before snoozing.");
        }
        matches!(thread.effective_runtime_status(), "queued" | "preparing" | "starting")
            .then_some("This thread is still starting a turn. Try again once it's running.")
    }

    /// Whether a thread can be settled, or reopened once it is.
    pub fn can_settle_thread(&self, thread: &ThreadShell) -> bool {
        self.can_organize_threads() && !thread.is_archived()
    }

    /// Whether the snooze choices are open under this thread's row.
    pub fn is_snooze_strip_open(&self, thread: &ThreadShell) -> bool {
        self.sidebar_snooze_menu_thread.as_deref() == Some(thread.id.as_str())
            && self.can_snooze_thread(thread)
    }

    pub fn set_thread_settled(&mut self, thread_id: &str, settled: bool) {
        self.set_threads_settled(&[thread_id.to_owned()], settled);
    }

    fn set_threads_settled(&mut self, thread_ids: &[String], settled: bool) {
        let before: Vec<(String, crate::app::SidebarParking)> = thread_ids
            .iter()
            .filter_map(|id| {
                let thread = self.thread_by_id(id).filter(|t| self.can_settle_thread(t))?;
                Some((id.clone(), Self::parking_of(thread)))
            })
            .collect();
        let changed = self.apply_threads_settled(thread_ids, settled);
        if changed.is_empty() {
            return;
        }
        if !settled {
            self.invalidate_park_undo_for_threads(&changed);
            // Sending to a settled thread reopens it too, so that is nothing to take back.
            if !self.connection.is_live() {
                self.notice_banner = Some(
                    if changed.len() == 1 {
                        "Thread moved back to inbox"
                    } else {
                        "Threads moved back to inbox"
                    }
                    .to_owned(),
                );
            }
            return;
        }
        let moves = before
            .into_iter()
            .filter_map(|(thread_id, before)| {
                let after = Self::parking_of(self.thread_by_id(&thread_id)?);
                Some(crate::app::SidebarParkMove {
                    server_id: None,
                    thread_id,
                    before,
                    after,
                })
            })
            .collect::<Vec<_>>();
        let label = match moves.len() {
            1 => "Thread settled".to_owned(),
            n => format!("{n} threads settled"),
        };
        self.push_park_undo(moves, label);
    }

    /// Settles threads or brings them back, and returns those it could do that for.
    fn apply_threads_settled(&mut self, thread_ids: &[String], settled: bool) -> Vec<String> {
        let mut ids = thread_ids.to_vec();
        ids.retain(|id| self.thread_by_id(id).is_some_and(|t| self.can_settle_thread(t)));
        if ids.is_empty() {
            return ids;
        }
        let before_order = if settled
            && self.selected_thread.as_ref().is_some_and(|sel| ids.contains(sel))
        {
            self.ordered_lab_inbox_ids()
        } else {
            Vec::new()
        };
        for thread_id in &ids {
            let change = if settled { ThreadChange::Settle } else { ThreadChange::Unsettle };
            self.change_thread(thread_id, change);
        }
        if self.sidebar_snooze_menu_thread.as_ref().is_some_and(|open| ids.contains(open)) {
            self.sidebar_snooze_menu_thread = None;
        }
        if self.sidebar_hovered_thread.as_ref().is_some_and(|hov| ids.contains(hov)) {
            self.sidebar_hovered_thread = None;
        }
        if self.pr_hover.active.as_ref().is_some_and(|hov| ids.contains(hov)) {
            self.dismiss_pr_hover_card();
        }
        self.pending_instant_commit = true;
        // With the whole set settled first, a group never hands the selection to its own members.
        if settled
            && let Some(selected) = self.selected_thread.clone()
            && ids.contains(&selected)
        {
            self.advance_selection_after_parking(&selected, &before_order);
        }
        ids
    }

    pub fn toggle_settle_active_thread(&mut self) {
        let Some(thr) = self.active_thread().cloned() else {
            return;
        };
        let next_settled = !thr.is_settled();
        self.set_thread_settled(&thr.id, next_settled);
    }

    pub fn toggle_archive_thread_by_id(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let Some(thr) = self
            .threads
            .iter()
            .chain(self.archived_threads.iter())
            .find(|t| t.id == thread_id)
            .cloned()
        else {
            return;
        };
        let archive = !thr.is_archived();
        let before = Self::parking_of(&thr);
        self.set_thread_archived(thread_id, archive);
        if archive {
            let after = crate::app::SidebarParking { archived: true, ..before.clone() };
            let mv = crate::app::SidebarParkMove {
                server_id: None,
                thread_id: thr.id,
                before,
                after,
            };
            self.push_park_undo(vec![mv], "Thread archived".to_owned());
        } else {
            self.invalidate_park_undo_for_threads(&[thr.id]);
        }
    }

    fn set_thread_archived(&mut self, thread_id: &str, archived: bool) {
        let change = if archived { ThreadChange::Archive } else { ThreadChange::Restore };
        self.change_thread(thread_id, change);
    }

    pub fn toggle_archive_active_thread(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        self.toggle_archive_thread_by_id(&tid);
    }

    pub fn delete_thread_by_id(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let tid = thread_id.to_owned();
        let was_draft = self.clear_draft_thread_meta(&tid);
        self.forked_worktree_pending.remove(&tid);
        self.optimistic_running_threads.remove(&tid);
        if self.connection.is_live() && !was_draft {
            self.send_live(ClientCommand::DeleteThread(tid));
        } else {
            self.threads.retain(|t| t.id != tid);
            self.archived_threads.retain(|t| t.id != tid);
            self.timelines.remove(&tid);
            self.timeline_lru.retain(|id| id != &tid);
            self.timeline_run_ids.remove(&tid);
            self.thread_history.remove(&tid);
            self.thread_subagents.remove(&tid);
            self.thread_sequences.remove(&tid);
            if self.selected_thread.as_deref() == Some(tid.as_str()) {
                self.composer_citations.clear();
                self.leave_removed_thread();
            }
            self.composer_drafts.remove_all(&tid);
            self.composer_citation_drafts.remove(&tid);
            self.returned_messages.remove(&tid);
            self.popout_composers.remove(&tid);
            self.queued_runs.remove(&tid);
        }
    }

    pub fn fork_thread_by_id(&mut self, thread_id: &str) {
        self.close_thread_context_menu();
        let Some(thr) = self.thread_by_id(thread_id).cloned() else {
            return;
        };
        if thr.is_busy() {
            self.set_notice_banner("Wait for the current turn to finish before forking.");
            return;
        }
        if self.draft_threads.contains(&thr.id) {
            self.set_notice_banner("Send a message before forking a draft thread.");
            return;
        }
        let title = format!("{} (fork)", thr.title);
        if self.connection.is_live() {
            self.send_live(ClientCommand::ForkThread {
                source_thread_id: thr.id,
                target_thread_id: None,
                title: Some(title),
                select_after: true,
                for_pr: None,
                worktree_on_first_send: false,
                prefill: None,
            });
        } else {
            let new_id = format!("fork-{}", Uuid::new_v4());
            let mut forked = thr.clone();
            forked.id = new_id.clone();
            forked.title = title;
            forked.pinned_at = None;
            forked.settled_at = None;
            forked.lineage = Some(Box::new(crate::protocol::ThreadLineage::fork_of(&thr)));
            if let Some(items) = self.timelines.get(&thr.id).cloned() {
                self.timelines.insert(new_id.clone(), items);
            }
            self.threads.insert(0, forked);
            self.select_thread(new_id);
        }
    }

    pub fn fork_active_thread(&mut self) {
        let Some(tid) = self.selected_thread.clone() else {
            return;
        };
        self.fork_thread_by_id(&tid);
    }

    pub(crate) fn resolve_snooze_preset(preset: &str) -> (String, &'static str) {
        let now = epoch_secs_now();
        match preset {
            "1h" => (iso8601_utc_from_epoch_secs(now + 3600), "in 1 hour"),
            "3h" => (iso8601_utc_from_epoch_secs(now + 3 * 3600), "in 3 hours"),
            "week" => (
                iso8601_utc_from_epoch_secs(now + 7 * 86_400),
                "next week",
            ),
            _ => (tomorrow_9am_iso8601_utc(), "tomorrow 9:00 AM"),
        }
    }

    pub fn snooze_thread(&mut self, thread_id: &str, snoozed_until: String, label: &str) {
        self.sidebar_snooze_menu_thread = None;
        let Some(thread) = self.thread_by_id(thread_id) else {
            return;
        };
        if !self.can_snooze_thread(thread) {
            if let Some(reason) = Self::snooze_blocked_reason(thread) {
                self.set_notice_banner(reason);
            }
            return;
        }
        let before_order = if self.selected_thread.as_deref() == Some(thread_id) {
            self.ordered_lab_inbox_ids()
        } else {
            Vec::new()
        };
        self.change_thread(thread_id, ThreadChange::Snooze { until: snoozed_until });
        if self.sidebar_hovered_thread.as_deref() == Some(thread_id) {
            self.sidebar_hovered_thread = None;
        }
        if self.pr_hover.active.as_deref() == Some(thread_id) {
            self.dismiss_pr_hover_card();
        }
        self.pending_instant_commit = true;
        self.advance_selection_after_parking(thread_id, &before_order);
        self.master_feed.bump();
        self.set_notice_banner(format!("Thread snoozed ({label})"));
    }

    pub fn snooze_thread_preset(&mut self, thread_id: &str, preset: &str) {
        let (until, label) = Self::resolve_snooze_preset(preset);
        self.snooze_thread(thread_id, until, label);
    }

    pub fn unsnooze_thread(&mut self, thread_id: &str) {
        if !self.can_organize_threads() {
            return;
        }
        if self.sidebar_snooze_menu_thread.as_deref() == Some(thread_id) {
            self.sidebar_snooze_menu_thread = None;
        }
        self.change_thread(thread_id, ThreadChange::Wake);
        self.master_feed.bump();
        self.set_notice_banner("Thread woken");
    }

    pub fn toggle_snooze_active_thread(&mut self) {
        let Some(thr) = self.active_thread().cloned() else {
            return;
        };
        if thr.is_snoozed() {
            self.unsnooze_thread(&thr.id);
        } else {
            self.snooze_thread_preset(&thr.id, "tomorrow");
        }
    }
}

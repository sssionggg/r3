#![forbid(unsafe_code)]

//! Keeps the pull requests on screen as they are on their host. The server says when an agent or
//! someone here changed one. What happens on the host itself, such as checks and reviews, nobody
//! says, so the open pull request is read again while the user looks at it.

use std::time::{Duration, Instant};

use rune::{Tx, WakeKey};

use super::*;
use crate::client::ClientCommand;
use crate::protocol::{CheckOutcome, PullRequestCheck, PullRequestChecks, PullRequestRefresh};

const WAKE: WakeKey = WakeKey::new(0x7072_666f_6c6c_6f77);

/// r3 reads again by itself what it changed, so that gets to go first.
const SETTLE: Duration = Duration::from_millis(500);
const VIEW_GAP: Duration = Duration::from_secs(3);
const LISTS_GAP: Duration = Duration::from_secs(5);
/// Off the page, only the count of waiting pull requests shows.
const LISTS_GAP_OUT_OF_SIGHT: Duration = Duration::from_secs(60);
/// Longer than the minute for which the server gives the same answer.
const VIEW_AGE: Duration = Duration::from_secs(65);
const RUNNING_CHECKS_AGE: Duration = Duration::from_secs(45);
/// Matches Electron's `createLinkedPullRequestSummaryAtomFamily` 60s `staleTimeMs` / `refreshIntervalMs`.
const LINKED_SUMMARY_AGE: Duration = Duration::from_secs(60);
const LINKED_SUMMARY_GAP: Duration = Duration::from_secs(5);

#[derive(Debug, Default)]
pub struct PullRequestFollow {
    view_due: Option<Instant>,
    lists_due: Option<Instant>,
    /// The pull request whose details were asked for last, and when.
    view_read: Option<(String, Instant)>,
    checks_read: Option<Instant>,
    lists_read: Option<Instant>,
    /// Those whose host doesn't tell the checks apart from the rest.
    without_checks: HashSet<String>,
    /// When each linked thread PR summary (`pullRequests.summary`) was last asked for.
    linked_read: HashMap<String, Instant>,
    /// Linked thread PR keys invalidated by `PullRequestsChanged` and due for re-read.
    linked_due: HashSet<String>,
}

impl PullRequestFollow {
    pub(super) fn reads_view(&mut self, key: &str, now: Instant) {
        self.view_due = None;
        self.checks_read = None;
        self.view_read = Some((key.to_owned(), now));
    }

    pub(super) fn reads_lists(&mut self, now: Instant) {
        self.lists_due = None;
        self.lists_read = Some(now);
    }

    pub(super) fn clear_linked_reads(&mut self) {
        self.linked_read.clear();
        self.linked_due.clear();
    }
}

impl AppState {
    pub(super) fn pull_requests_changed(&mut self, refresh: &PullRequestRefresh) {
        self.pull_requests_changed_in_env(None, refresh);
    }

    pub(super) fn pull_requests_changed_in_env(
        &mut self,
        env_id: Option<&str>,
        refresh: &PullRequestRefresh,
    ) {
        let due = Instant::now() + SETTLE;
        if refresh.changes_lists() {
            self.pr_follow.lists_due.get_or_insert(due);
        }
        if self.active_pr_view.as_ref().is_some_and(|v| {
            self.same_view_env(v.environment_id.as_deref(), env_id)
                && refresh.concerns(&v.project_id, v.host.as_deref(), &v.repository, v.number)
        }) {
            self.pr_follow.view_due.get_or_insert(due);
        }
        if self.is_focused_env(env_id)
            && let Some(thr) = self.active_thread()
        {
            let tid_proj = thr.project_id.clone();
            let linked = thr.active_pull_requests();
            for pr in linked {
                let pid = if pr.project_id.is_empty() {
                    tid_proj.as_str()
                } else {
                    pr.project_id.as_str()
                };
                if refresh.concerns(pid, pr.host.as_deref(), &pr.repository, pr.number) {
                    self.pr_follow.linked_due.insert(pr.key().to_ascii_lowercase());
                }
            }
        }
    }

    pub fn is_active_pr_on_screen(&self) -> bool {
        let Some(view) = &self.active_pr_view else {
            return false;
        };
        if self.active_tab == WorkspaceTab::PullRequests
            && self.pr_issues_subtab == 0
            && !self.pr_page_shows_only_list()
            && self.pr_page_key.as_ref() == Some(&view.key)
        {
            return true;
        }
        self.is_right_panel_open()
            && self.active_right_panel_surface().is_some_and(|surface| {
                matches!(&surface.kind, RightPanelSurfaceKind::PullRequest(pr) if pr.key() == view.key)
            })
    }

    pub fn poll_pull_requests(&mut self, now: Instant, tx: &mut Tx) -> bool {
        if !self.any_pr_env_is_live() {
            return false;
        }
        let lists = self.follow_pr_lists(now);
        let view = self.follow_active_pr(now);
        let linked = self.follow_active_thread_linked_prs(now);
        let mut dirty = false;
        let mut next: Option<Instant> = None;
        for at in [lists, view, linked].into_iter().flatten() {
            if at <= now {
                dirty = true;
            }
            let at = at.max(now + Duration::from_millis(50));
            next = Some(next.map_or(at, |n| n.min(at)));
        }
        match next {
            Some(at) => tx.wake_after_key(WAKE, at - now),
            None => tx.cancel_wake(WAKE),
        }
        dirty
    }

    /// Reads the lists again if the server said they changed. Returns when to look next.
    fn follow_pr_lists(&mut self, now: Instant) -> Option<Instant> {
        let due = self.pr_follow.lists_due?;
        let in_sight = self.active_tab == WorkspaceTab::PullRequests;
        let gap = if in_sight { LISTS_GAP } else { LISTS_GAP_OUT_OF_SIGHT };
        let at = self.pr_follow.lists_read.map_or(due, |read| due.max(read + gap));
        if now < at {
            return Some(at);
        }
        self.refresh_pull_requests();
        self.pr_follow.reads_lists(now);
        Some(now)
    }

    fn follow_active_pr(&mut self, now: Instant) -> Option<Instant> {
        if !self.is_active_pr_on_screen() {
            return None;
        }
        let view = self.active_pr_view.as_ref().filter(|v| v.can_load())?;
        let env_id = view.environment_id.clone();
        if !self.env_is_live(env_id.as_deref()) {
            return None;
        }
        let key = view.key.clone();
        let read = self.pr_follow.view_read.as_ref().filter(|(k, _)| *k == key).map(|(_, at)| *at);
        let Some(read) = read else {
            // Not read over this connection. Unless that is about to happen, it does now.
            let is_waiting = self.pr_page_load_wait.is_some() || self.pr_page_load_at.is_some();
            if view.detail.is_none() || is_waiting {
                return None;
            }
            self.reread_active_pr(true, now);
            return Some(now);
        };
        let mut view_at = self.pr_follow.view_due.map(|due| due.max(read + VIEW_GAP));
        let mut checks_at = None;
        if self.any_window_focused()
            && let Some(detail) = view.detail.as_ref().filter(|d| d.state.eq_ignore_ascii_case("open"))
        {
            let overdue = read + VIEW_AGE;
            view_at = Some(view_at.map_or(overdue, |at| at.min(overdue)));
            let is_running = detail.checks.iter().any(|check| {
                matches!(check.outcome(), CheckOutcome::Pending | CheckOutcome::ActionRequired)
            });
            if is_running
                && self.env_capabilities(env_id.as_deref()).pull_request_checks == Some(true)
                && !self.pr_follow.without_checks.contains(&key)
            {
                checks_at = Some(self.pr_follow.checks_read.unwrap_or(read) + RUNNING_CHECKS_AGE);
            }
        }
        if view.action_busy.is_some() {
            // Its answer says what became of the pull request.
            return view_at.map(|at| at.max(now + Duration::from_secs(1)));
        }
        if let Some(at) = view_at.filter(|at| *at <= now) {
            // Comments are read along only when something happened.
            let with_activity = self.pr_follow.view_due.is_some();
            self.reread_active_pr(with_activity, now);
            return Some(at);
        }
        if let Some(at) = checks_at.filter(|at| *at <= now) {
            self.read_active_pr_checks(now);
            return Some(at);
        }
        [view_at, checks_at].into_iter().flatten().min()
    }

    /// Immediately refreshes non-merged linked PRs on the active thread via `pullRequests.summary`
    /// when a thread is opened, updated, or the connection comes back live (respecting the 60s
    /// cache so rapid switching between threads doesn't re-fetch).
    pub(super) fn refresh_active_thread_linked_prs(&mut self, now: Instant) {
        if self.bridge.is_none() || !self.socket_is_live() {
            return;
        }
        let Some(thr) = self.active_thread().cloned() else {
            return;
        };
        let linked = thr.active_pull_requests();
        if linked.is_empty() {
            return;
        }
        let open_pr_key = self
            .is_active_pr_on_screen()
            .then(|| self.active_pr_view.as_ref().map(|v| v.key.to_ascii_lowercase()))
            .flatten();
        let mut to_fetch: Vec<(String, ClientCommand)> = Vec::new();
        for pr in linked {
            let live_state = self.resolved_live_thread_pr(Some(&thr), &pr);
            if live_state
                .state
                .as_deref()
                .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            {
                continue;
            }
            let key_l = pr.key().to_ascii_lowercase();
            if open_pr_key.as_deref() == Some(key_l.as_str()) {
                continue;
            }
            if let Some(read_at) = self.pr_follow.linked_read.get(&key_l).copied()
                && !self.pr_follow.linked_due.contains(&key_l)
                && now.saturating_duration_since(read_at) < LINKED_SUMMARY_AGE
            {
                continue;
            }
            let project_id = if !pr.project_id.is_empty() {
                pr.project_id.clone()
            } else {
                thr.project_id.clone()
            };
            if project_id.is_empty() || pr.repository.is_empty() || pr.number == 0 {
                continue;
            }
            to_fetch.push((
                key_l,
                ClientCommand::LoadPullRequestSummary {
                    project_id,
                    host: pr.host,
                    repository: pr.repository,
                    number: pr.number,
                },
            ));
        }
        for (key_l, cmd) in to_fetch {
            self.pr_follow.linked_read.insert(key_l.clone(), now);
            self.pr_follow.linked_due.remove(&key_l);
            self.send_live(cmd);
        }
    }

    /// Keeps the active thread's linked PRs (shown in the workspace card and Linked PRs panel)
    /// fresh via `pullRequests.summary`, mirroring Electron's 60s `createLinkedPullRequestSummaryAtomFamily`.
    fn follow_active_thread_linked_prs(&mut self, now: Instant) -> Option<Instant> {
        if self.active_tab != WorkspaceTab::Chat
            || self.active_modal != ActiveModal::None
            || self.bridge.is_none()
            || !self.socket_is_live()
        {
            return None;
        }
        let thr = self.active_thread()?.clone();
        let linked = thr.active_pull_requests();
        if linked.is_empty() {
            return None;
        }
        let open_pr_key = self
            .is_active_pr_on_screen()
            .then(|| self.active_pr_view.as_ref().map(|v| v.key.to_ascii_lowercase()))
            .flatten();
        let mut to_fetch: Vec<(String, ClientCommand)> = Vec::new();
        let mut next_at: Option<Instant> = None;
        let focused = self.any_window_focused();

        for pr in linked {
            let live_state = self.resolved_live_thread_pr(Some(&thr), &pr);
            if live_state
                .state
                .as_deref()
                .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
            {
                continue;
            }
            let key_l = pr.key().to_ascii_lowercase();
            if open_pr_key.as_deref() == Some(key_l.as_str()) {
                // Already actively refreshed by `follow_active_pr`.
                continue;
            }
            let project_id = if !pr.project_id.is_empty() {
                pr.project_id.clone()
            } else {
                thr.project_id.clone()
            };
            if project_id.is_empty() || pr.repository.is_empty() || pr.number == 0 {
                continue;
            }
            let dirty_due = self.pr_follow.linked_due.contains(&key_l);
            let due_at = match self.pr_follow.linked_read.get(&key_l).copied() {
                None if dirty_due => Some(now),
                None if focused => {
                    // Initial fetches are triggered explicitly on `select_thread`, `ShellLoaded`,
                    // `WsStatus(true)`, and thread updates; seed the 60s periodic cadence here.
                    self.pr_follow.linked_read.insert(key_l.clone(), now);
                    Some(now + LINKED_SUMMARY_AGE)
                }
                None => None,
                Some(read_at) if dirty_due => Some(read_at + LINKED_SUMMARY_GAP),
                Some(read_at) if focused => Some(read_at + LINKED_SUMMARY_AGE),
                Some(_) => None,
            };
            let Some(at) = due_at else {
                continue;
            };
            if at <= now {
                to_fetch.push((
                    key_l,
                    ClientCommand::LoadPullRequestSummary {
                        project_id,
                        host: pr.host,
                        repository: pr.repository,
                        number: pr.number,
                    },
                ));
                if focused {
                    let next = now + LINKED_SUMMARY_AGE;
                    next_at = Some(next_at.map_or(next, |cur| cur.min(next)));
                }
            } else {
                next_at = Some(next_at.map_or(at, |cur| cur.min(at)));
            }
        }

        if !to_fetch.is_empty() {
            for (key_l, cmd) in to_fetch {
                self.pr_follow.linked_read.insert(key_l.clone(), now);
                self.pr_follow.linked_due.remove(&key_l);
                self.send_live(cmd);
            }
            return Some(now);
        }
        next_at
    }

    /// Reads the open pull request again without a word about it. If that fails, it stays as it was.
    fn reread_active_pr(&mut self, include_activity: bool, now: Instant) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let env_id = view.environment_id.clone();
        self.pr_follow.reads_view(&view.key, now);
        let load = ClientCommand::LoadPullRequestDetail {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
            include_activity,
            fresh: true,
        };
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    fn read_active_pr_checks(&mut self, now: Instant) {
        self.pr_follow.checks_read = Some(now);
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let env_id = view.environment_id.clone();
        let load = ClientCommand::LoadPullRequestChecks {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
        };
        self.send_to_pr_env(env_id.as_deref(), load);
    }

    pub(super) fn show_pr_checks(&mut self, key: &str, read: Option<PullRequestChecks>) {
        self.show_pr_checks_in_env(None, key, read);
    }

    pub(super) fn show_pr_checks_in_env(
        &mut self,
        env_id: Option<&str>,
        key: &str,
        read: Option<PullRequestChecks>,
    ) {
        let Some(read) = read else {
            self.pr_follow.without_checks.insert(key.to_owned());
            return;
        };
        let Some(detail) = self
            .pr_view_for_env_mut(env_id, key)
            .and_then(|v| v.detail.as_mut())
        else {
            return;
        };
        if let (Some(checks), Some(shown)) = (read.observed_at, detail.observed_at)
            && checks < shown
        {
            return;
        }
        let ended = !read.state.is_empty()
            && !read.state.eq_ignore_ascii_case(&detail.state)
            && !detail.state.eq_ignore_ascii_case("merged");
        let (repository, number) = (detail.repository.clone(), detail.number);
        let state = PullRequestCheck::overall(&read.checks);
        detail.checks = read.checks;
        if ended && self.active_pr_view.as_ref().is_some_and(|v| v.key == key) {
            // Merged or closed on the host. The rest of the details changed with it.
            self.pr_follow.view_due.get_or_insert_with(Instant::now);
        }
        if let Some(state) = state {
            self.set_pr_checks_state_in_env(env_id, &repository, number, state);
        }
        self.reconcile_pr_merge_ui();
    }

    /// Says how the checks of a pull request are doing wherever it is listed.
    fn set_pr_checks_state_in_env(
        &mut self,
        env_id: Option<&str>,
        repository: &str,
        number: u64,
        state: &str,
    ) {
        if self.is_focused_env(env_id) {
            for entry in &mut self.pull_requests {
                if entry.number == number && entry.repository.eq_ignore_ascii_case(repository) {
                    entry.checks_state = Some(state.to_owned());
                }
            }
            for thread in self.threads.iter_mut().chain(&mut self.archived_threads) {
                for link in &mut thread.pull_requests {
                    if link.number == number
                        && link.repository.eq_ignore_ascii_case(repository)
                        && let Some(snapshot) = link.snapshot.as_mut()
                    {
                        snapshot.checks_state = Some(state.to_owned());
                    }
                }
            }
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            for entry in &mut server.live.pull_requests {
                if entry.number == number && entry.repository.eq_ignore_ascii_case(repository) {
                    entry.checks_state = Some(state.to_owned());
                }
            }
            for thread in server
                .threads
                .iter_mut()
                .chain(&mut server.live.archived_threads)
            {
                for link in &mut thread.pull_requests {
                    if link.number == number
                        && link.repository.eq_ignore_ascii_case(repository)
                        && let Some(snapshot) = link.snapshot.as_mut()
                    {
                        snapshot.checks_state = Some(state.to_owned());
                    }
                }
            }
        }
    }
}

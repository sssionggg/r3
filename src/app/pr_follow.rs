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
}

impl AppState {
    pub(super) fn pull_requests_changed(&mut self, refresh: &PullRequestRefresh) {
        let due = Instant::now() + SETTLE;
        if refresh.changes_lists() {
            self.pr_follow.lists_due.get_or_insert(due);
        }
        if self.active_pr_view.as_ref().is_some_and(|v| {
            refresh.concerns(&v.project_id, v.host.as_deref(), &v.repository, v.number)
        }) {
            self.pr_follow.view_due.get_or_insert(due);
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
        if self.bridge.is_none() || !self.socket_is_live() {
            return false;
        }
        let lists = self.follow_pr_lists(now);
        let view = self.follow_active_pr(now);
        let mut dirty = false;
        let mut next: Option<Instant> = None;
        for at in [lists, view].into_iter().flatten() {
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
                && self.environment.capabilities.pull_request_checks == Some(true)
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

    /// Reads the open pull request again without a word about it. If that fails, it stays as it was.
    fn reread_active_pr(&mut self, include_activity: bool, now: Instant) {
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        self.pr_follow.reads_view(&view.key, now);
        let load = ClientCommand::LoadPullRequestDetail {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
            include_activity,
            fresh: true,
        };
        self.send_live(load);
    }

    fn read_active_pr_checks(&mut self, now: Instant) {
        self.pr_follow.checks_read = Some(now);
        let Some(view) = self.active_pr_view.as_ref() else {
            return;
        };
        let load = ClientCommand::LoadPullRequestChecks {
            project_id: view.project_id.clone(),
            host: view.host.clone(),
            repository: view.repository.clone(),
            number: view.number,
        };
        self.send_live(load);
    }

    pub(super) fn show_pr_checks(&mut self, key: &str, read: Option<PullRequestChecks>) {
        let Some(read) = read else {
            self.pr_follow.without_checks.insert(key.to_owned());
            return;
        };
        let Some(detail) = self.pr_view_mut(key).and_then(|v| v.detail.as_mut()) else {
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
            self.set_pr_checks_state(&repository, number, state);
        }
        self.reconcile_pr_merge_ui();
    }

    /// Says how the checks of a pull request are doing wherever it is listed.
    fn set_pr_checks_state(&mut self, repository: &str, number: u64, state: &str) {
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
    }
}

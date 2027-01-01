#![forbid(unsafe_code)]

//! Keeps the pull requests on screen as they are on their host while staying well clear of
//! GitHub's primary and secondary rate limits. The server says when an agent or someone here
//! changed one; passive polling only runs while the user is actively focused and pauses
//! automatically on inactivity or rate-limit backoff.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{Tx, WakeKey};

use super::*;
use crate::client::ClientCommand;
use crate::protocol::{CheckOutcome, PullRequestCheck, PullRequestChecks, PullRequestRefresh};

const WAKE: WakeKey = WakeKey::new(0x7072_666f_6c6c_6f77);

/// r3 reads again by itself what it changed, so that gets to go first.
const SETTLE: Duration = Duration::from_millis(500);
const VIEW_GAP: Duration = Duration::from_secs(3);
/// Calm minimum spacing between event-driven list reloads while on the Pull Requests tab.
const LISTS_GAP: Duration = Duration::from_secs(15);
/// Off the page, only the count of waiting pull requests shows.
const LISTS_GAP_OUT_OF_SIGHT: Duration = Duration::from_secs(120);
/// Passive full-detail refresh interval for an open PR on screen (changes on-host with no event).
/// Running CI checks use the much cheaper ETag-revalidated `pullRequests.checks` every 45 s.
const VIEW_AGE: Duration = Duration::from_secs(180);
const RUNNING_CHECKS_AGE: Duration = Duration::from_secs(45);
/// Passive summary refresh interval for non-terminal linked PRs on the active thread.
const LINKED_SUMMARY_AGE: Duration = Duration::from_secs(180);
const LINKED_SUMMARY_GAP: Duration = Duration::from_secs(10);
/// Passive open-PR list refresh interval while actively viewing Hub (`WorkspaceTab::Master`).
const HUB_OPEN_PR_POLL_AGE: Duration = Duration::from_secs(180);
/// Pause periodic background polling after 5 minutes without user interaction (Electron parity).
pub(crate) const IDLE_POLL_PAUSE: Duration = Duration::from_secs(300);
/// Window during which a server's `reason == "invalidate"` broadcast is treated as an echo of
/// r3's own manual `pullRequests.invalidate` call.
const INVALIDATE_ECHO_SUPPRESS: Duration = Duration::from_secs(10);

const RATE_LIMIT_MIN_BACKOFF: Duration = Duration::from_secs(30);
const RATE_LIMIT_MAX_BACKOFF: Duration = Duration::from_secs(3600);
const RATE_LIMIT_STREAK_SECS: [u64; 4] = [120, 300, 600, 900];

/// Returns `true` when an error message from the server indicates a GitHub/forge rate limit
/// (primary quota exhaustion, secondary/abuse limit, or server-side quota pause).
pub(crate) fn is_rate_limit_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("rate limit")
        || lower.contains("rate-limit")
        || lower.contains("rate_limit")
        || lower.contains("ratelimit")
        || lower.contains("too many requests")
        || lower.contains("http 429")
        || lower.contains("status 429")
        || lower.contains("abuse detection")
}

/// Parses a server rate-limit retry hint (`Retry at <ISO-8601>.`) into a monotonic `Instant`,
/// falling back to exponential backoff by `streak` when no timestamp is present.
pub(crate) fn parse_rate_limit_retry_at(
    error: &str,
    now: Instant,
    streak: u32,
) -> Option<Instant> {
    if !is_rate_limit_error(error) {
        return None;
    }
    if let Some(idx) = error.find("Retry at ") {
        let rest = &error[idx + "Retry at ".len()..];
        let token = rest
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches(['.', ',', ';', ')']);
        if let Ok(target) = token.parse::<jiff::Timestamp>() {
            let delta_secs = target
                .as_second()
                .saturating_sub(jiff::Timestamp::now().as_second());
            if delta_secs > 0 {
                let dur = Duration::from_secs(delta_secs as u64)
                    .clamp(RATE_LIMIT_MIN_BACKOFF, RATE_LIMIT_MAX_BACKOFF);
                return Some(now + dur);
            }
        }
    }
    let idx = (streak as usize).min(RATE_LIMIT_STREAK_SECS.len() - 1);
    Some(now + Duration::from_secs(RATE_LIMIT_STREAK_SECS[idx]))
}

#[derive(Clone, Copy, Debug)]
struct RateLimitGate {
    until: Instant,
    streak: u32,
}

#[derive(Debug, Default)]
pub struct PullRequestFollow {
    /// Pending active-PR detail refresh deadline paired with whether to include comments/activity.
    view_due: Option<(Instant, bool)>,
    /// Per-environment pending list refresh deadlines (`None` = focused env, `Some(id)` = pooled).
    lists_due: HashMap<Option<String>, Instant>,
    /// The pull request whose details were asked for last, and when.
    view_read: Option<(String, Instant)>,
    checks_read: Option<Instant>,
    /// Per-environment last list refresh timestamp (`None` = focused env, `Some(id)` = pooled).
    lists_read: HashMap<Option<String>, Instant>,
    /// Suppresses server `reason == "invalidate"` echo broadcasts triggered by r3's own refresh.
    suppress_invalidate_until: HashMap<Option<String>, Instant>,
    /// Per-environment rate-limit backoff for PR endpoints.
    pr_backoff: HashMap<Option<String>, RateLimitGate>,
    /// Per-environment rate-limit backoff for Issue endpoints.
    issue_backoff: HashMap<Option<String>, RateLimitGate>,
    /// Those whose host doesn't tell the checks apart from the rest.
    without_checks: HashSet<String>,
    /// When each linked thread PR summary (`pullRequests.summary`) was last observed fresh.
    linked_read: HashMap<String, Instant>,
    /// Linked thread PR keys invalidated by `PullRequestsChanged` and due for re-read.
    linked_due: HashSet<String>,
    /// Last window-focus state observed by `poll_pull_requests` to detect `false -> true` wakeups.
    last_seen_focused: Option<bool>,
}

impl PullRequestFollow {
    pub(super) fn last_view_read_key(&self) -> Option<&str> {
        self.view_read.as_ref().map(|(k, _)| k.as_str())
    }

    pub(super) fn reads_view(&mut self, key: &str, now: Instant) {
        self.view_due = None;
        self.checks_read = None;
        self.view_read = Some((key.to_owned(), now));
    }

    pub(super) fn reads_lists(&mut self, now: Instant) {
        self.reads_lists_for_env(None, now);
    }

    pub(super) fn reads_lists_for_env(&mut self, env_key: Option<&str>, now: Instant) {
        let key = env_key.map(str::to_owned);
        self.lists_due.remove(&key);
        self.lists_read.insert(key, now);
    }

    pub(super) fn suppress_invalidate_echo(&mut self, env_key: Option<&str>, now: Instant) {
        self.suppress_invalidate_until
            .insert(env_key.map(str::to_owned), now + INVALIDATE_ECHO_SUPPRESS);
    }

    fn is_invalidate_echo_suppressed(&mut self, env_key: &Option<String>, now: Instant) -> bool {
        let Some(&until) = self.suppress_invalidate_until.get(env_key) else {
            return false;
        };
        if now <= until {
            true
        } else {
            self.suppress_invalidate_until.remove(env_key);
            false
        }
    }

    /// Records a linked-PR summary fetch timestamp (`linked_read`) and checks whether it is
    /// still within `LINKED_SUMMARY_AGE` so vanished-PR verification stays bounded.
    pub(super) fn linked_pr_summary_recently_read(&self, key_lower: &str, now: Instant) -> bool {
        self.linked_read
            .get(key_lower)
            .is_some_and(|&read_at| now.saturating_duration_since(read_at) < LINKED_SUMMARY_AGE)
    }

    pub(super) fn mark_linked_pr_summary_read(&mut self, key_lower: String, now: Instant) {
        self.linked_read.insert(key_lower.clone(), now);
        self.linked_due.remove(&key_lower);
    }

    pub(super) fn note_pr_fresh(&mut self, key: &str, now: Instant) {
        let key_l = key.to_ascii_lowercase();
        self.linked_read.insert(key_l.clone(), now);
        self.linked_due.remove(&key_l);
    }

    pub(super) fn clear_linked_reads(&mut self) {
        self.linked_read.clear();
        self.linked_due.clear();
    }

    pub(super) fn record_pr_rate_limit(
        &mut self,
        env_key: Option<&str>,
        error: &str,
        now: Instant,
    ) -> bool {
        let k = env_key.map(str::to_owned);
        let streak = self.pr_backoff.get(&k).map_or(0, |g| g.streak);
        let Some(until) = parse_rate_limit_retry_at(error, now, streak) else {
            return false;
        };
        let entry = self.pr_backoff.entry(k).or_insert(RateLimitGate { until, streak: 0 });
        entry.until = entry.until.max(until);
        entry.streak = entry.streak.saturating_add(1);
        true
    }

    pub(super) fn record_issue_rate_limit(
        &mut self,
        env_key: Option<&str>,
        error: &str,
        now: Instant,
    ) -> bool {
        let k = env_key.map(str::to_owned);
        let streak = self.issue_backoff.get(&k).map_or(0, |g| g.streak);
        let Some(until) = parse_rate_limit_retry_at(error, now, streak) else {
            return false;
        };
        let entry = self
            .issue_backoff
            .entry(k)
            .or_insert(RateLimitGate { until, streak: 0 });
        entry.until = entry.until.max(until);
        entry.streak = entry.streak.saturating_add(1);
        true
    }

    pub(super) fn clear_pr_backoff(&mut self, env_key: Option<&str>) {
        self.pr_backoff.remove(&env_key.map(str::to_owned));
    }

    pub(super) fn clear_issue_backoff(&mut self, env_key: Option<&str>) {
        self.issue_backoff.remove(&env_key.map(str::to_owned));
    }

    pub(super) fn pr_backoff_until(&self, env_key: Option<&str>, now: Instant) -> Option<Instant> {
        if self.pr_backoff.is_empty() {
            return None;
        }
        self.pr_backoff
            .get(&env_key.map(str::to_owned))
            .filter(|g| g.until > now)
            .map(|g| g.until)
    }

    pub(super) fn is_pr_backed_off(&self, env_key: Option<&str>, now: Instant) -> bool {
        self.pr_backoff_until(env_key, now).is_some()
    }

    pub(super) fn is_issue_backed_off(&self, env_key: Option<&str>, now: Instant) -> bool {
        if self.issue_backoff.is_empty() {
            return false;
        }
        self.issue_backoff
            .get(&env_key.map(str::to_owned))
            .is_some_and(|g| g.until > now)
    }
}

impl AppState {
    pub(super) fn env_follow_key(&self, env_id: Option<&str>) -> Option<String> {
        if self.is_focused_env(env_id) {
            None
        } else {
            env_id.map(str::to_owned)
        }
    }

    pub(crate) fn is_pr_env_rate_limited(&self, env_id: Option<&str>, now: Instant) -> bool {
        let key = self.env_follow_key(env_id);
        self.pr_follow.is_pr_backed_off(key.as_deref(), now)
    }

    pub(crate) fn is_issue_env_rate_limited(&self, env_id: Option<&str>, now: Instant) -> bool {
        let key = self.env_follow_key(env_id);
        self.pr_follow.is_issue_backed_off(key.as_deref(), now)
    }

    pub(super) fn note_pr_rate_limit_error(&mut self, env_id: Option<&str>, error: &str) -> bool {
        let key = self.env_follow_key(env_id);
        self.pr_follow
            .record_pr_rate_limit(key.as_deref(), error, Instant::now())
    }

    pub(super) fn note_issue_rate_limit_error(
        &mut self,
        env_id: Option<&str>,
        error: &str,
    ) -> bool {
        let key = self.env_follow_key(env_id);
        self.pr_follow
            .record_issue_rate_limit(key.as_deref(), error, Instant::now())
    }

    pub(super) fn clear_pr_rate_limit(&mut self, env_id: Option<&str>) {
        let key = self.env_follow_key(env_id);
        self.pr_follow.clear_pr_backoff(key.as_deref());
    }

    pub(super) fn clear_issue_rate_limit(&mut self, env_id: Option<&str>) {
        let key = self.env_follow_key(env_id);
        self.pr_follow.clear_issue_backoff(key.as_deref());
    }

    pub(super) fn pull_requests_changed(&mut self, refresh: &PullRequestRefresh) {
        self.pull_requests_changed_in_env(None, refresh);
    }

    pub(super) fn pull_requests_changed_in_env(
        &mut self,
        env_id: Option<&str>,
        refresh: &PullRequestRefresh,
    ) {
        let now = Instant::now();
        let env_key = self.env_follow_key(env_id);
        if refresh.reason.as_deref() == Some("invalidate")
            && self.pr_follow.is_invalidate_echo_suppressed(&env_key, now)
        {
            return;
        }
        let due = now + SETTLE;
        if refresh.changes_lists() {
            self.pr_follow.lists_due.entry(env_key).or_insert(due);
        }
        // Mark any matching active or cached PR view invalidated so reopening it revalidates.
        let mut active_matched = false;
        let focused_id = self.environment.environment_id.clone();
        let view_matches_env = |v: &OpenPullRequestView| -> bool {
            let vf = match v.environment_id.as_deref() {
                None | Some("") => true,
                Some(ve) => ve == focused_id,
            };
            match env_id {
                None | Some("") => vf,
                Some(eid) if eid == focused_id => vf,
                Some(eid) => !vf && v.environment_id.as_deref() == Some(eid),
            }
        };
        if let Some(v) = self.active_pr_view.as_mut()
            && view_matches_env(v)
            && refresh.concerns(&v.project_id, v.host.as_deref(), &v.repository, v.number)
        {
            v.invalidated = true;
            active_matched = true;
        }
        for v in self.cached_pr_views.values_mut() {
            if view_matches_env(v)
                && refresh.concerns(&v.project_id, v.host.as_deref(), &v.repository, v.number)
            {
                v.invalidated = true;
            }
        }
        if active_matched {
            match &mut self.pr_follow.view_due {
                Some((_, with_activity)) => *with_activity = true,
                slot @ None => *slot = Some((due, true)),
            }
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
        if self.is_master_page_active()
            && self
                .master_top_sheet_pr()
                .is_some_and(|(_, k)| k.eq_ignore_ascii_case(&view.key))
        {
            return true;
        }
        self.on_threads_page()
            && self.is_right_panel_open()
            && self.active_right_panel_surface().is_some_and(|surface| {
                matches!(&surface.kind, RightPanelSurfaceKind::PullRequest(pr) if pr.key() == view.key)
            })
    }

    pub fn poll_pull_requests(&mut self, now: Instant, tx: &mut Tx) -> bool {
        if !self.any_pr_env_is_live() {
            return false;
        }
        let focused = self.any_window_focused();
        if focused && self.pr_follow.last_seen_focused == Some(false) {
            self.last_user_activity_at = now;
        }
        self.pr_follow.last_seen_focused = Some(focused);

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

    fn user_is_active_for_polling(&self, now: Instant) -> bool {
        self.any_window_focused()
            && now.saturating_duration_since(self.last_user_activity_at) < IDLE_POLL_PAUSE
    }

    /// Reads the lists again for only the environment(s) whose server said they changed, and on
    /// Hub (`WorkspaceTab::Master`) performs a calm 180 s open-only poll while the user is active
    /// so externally merged or newly conflicted PRs update without manual refreshes.
    /// Off the Pull Requests tab, fetches only `"open"` PRs (never `"merged"` or `"closed"`).
    fn follow_pr_lists(&mut self, now: Instant) -> Option<Instant> {
        let on_pr_tab = self.active_tab == WorkspaceTab::PullRequests;
        let on_hub = self.active_tab == WorkspaceTab::Master;
        let gap = if on_pr_tab || on_hub {
            LISTS_GAP
        } else {
            LISTS_GAP_OUT_OF_SIGHT
        };
        let mut ready: Vec<Option<String>> = Vec::new();
        let mut next_at: Option<Instant> = None;

        if !self.pr_follow.lists_due.is_empty() {
            let due_entries: Vec<(Option<String>, Instant)> = self
                .pr_follow
                .lists_due
                .iter()
                .map(|(k, &v)| (k.clone(), v))
                .collect();
            for (env_key, due) in due_entries {
                if let Some(backoff_until) = self.pr_follow.pr_backoff_until(env_key.as_deref(), now)
                {
                    let wait = due.max(backoff_until);
                    next_at = Some(next_at.map_or(wait, |n| n.min(wait)));
                    continue;
                }
                let at = self
                    .pr_follow
                    .lists_read
                    .get(&env_key)
                    .map_or(due, |read| due.max(*read + gap));
                if now >= at {
                    ready.push(env_key);
                } else {
                    next_at = Some(next_at.map_or(at, |n| n.min(at)));
                }
            }
        }

        if on_hub && self.user_is_active_for_polling(now) {
            let mut live_envs: Vec<(Option<String>, Option<Instant>)> = Vec::new();
            if self.connection.is_live() && self.bridge.is_some() {
                live_envs.push((None, self.pr_last_refreshed_at));
            }
            for o in self.other_servers.list() {
                if o.reach == super::Reach::Live && o.bridge.is_some() {
                    live_envs.push((Some(o.id.clone()), o.live.pr_last_refreshed_at));
                }
            }
            for (env_key, refreshed_at) in live_envs {
                if ready.contains(&env_key) || self.pr_follow.lists_due.contains_key(&env_key) {
                    continue;
                }
                if let Some(backoff_until) = self.pr_follow.pr_backoff_until(env_key.as_deref(), now)
                {
                    next_at = Some(next_at.map_or(backoff_until, |n| n.min(backoff_until)));
                    continue;
                }
                let last_read = self
                    .pr_follow
                    .lists_read
                    .get(&env_key)
                    .copied()
                    .or(refreshed_at);
                let Some(last_read) = last_read else {
                    // Seed baseline on first passive tick (initial load is handled on connect/tab switch).
                    self.pr_follow.lists_read.insert(env_key, now);
                    let at = now + HUB_OPEN_PR_POLL_AGE;
                    next_at = Some(next_at.map_or(at, |n| n.min(at)));
                    continue;
                };
                let at = last_read + HUB_OPEN_PR_POLL_AGE;
                if now >= at {
                    ready.push(env_key);
                } else {
                    next_at = Some(next_at.map_or(at, |n| n.min(at)));
                }
            }
        }

        if ready.is_empty() {
            return next_at;
        }
        for env_key in ready {
            self.pr_follow.reads_lists_for_env(env_key.as_deref(), now);
            if on_pr_tab {
                self.refresh_pull_requests_for_env(env_key.as_deref(), false);
            } else {
                self.refresh_open_pull_requests_for_env(env_key.as_deref());
            }
        }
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
        let env_key = self.env_follow_key(env_id.as_deref());
        if let Some(backoff_until) = self.pr_follow.pr_backoff_until(env_key.as_deref(), now) {
            return Some(backoff_until);
        }
        let key = view.key.clone();
        let read = self
            .pr_follow
            .view_read
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, at)| *at);
        let Some(read) = read else {
            // Not read over this connection. Unless that is about to happen, it does now.
            let is_waiting = self.pr_page_load_wait.is_some() || self.pr_page_load_at.is_some();
            if view.detail.is_none() || is_waiting {
                return None;
            }
            self.reread_active_pr(true, now);
            return Some(now);
        };
        let mut view_at = self
            .pr_follow
            .view_due
            .map(|(due, _)| due.max(read + VIEW_GAP));
        let mut checks_at = None;
        if self.user_is_active_for_polling(now)
            && let Some(detail) = view
                .detail
                .as_ref()
                .filter(|d| d.state.eq_ignore_ascii_case("open"))
        {
            let overdue = read + VIEW_AGE;
            view_at = Some(view_at.map_or(overdue, |at| at.min(overdue)));
            let is_running = detail.checks.iter().any(|check| {
                matches!(
                    check.outcome(),
                    CheckOutcome::Pending | CheckOutcome::ActionRequired
                )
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
            // Comments are read along only when an event or state change asked for them.
            let with_activity = self.pr_follow.view_due.is_some_and(|(_, act)| act);
            self.reread_active_pr(with_activity, now);
            return Some(at);
        }
        if let Some(at) = checks_at.filter(|at| *at <= now) {
            self.read_active_pr_checks(now);
            return Some(at);
        }
        [view_at, checks_at].into_iter().flatten().min()
    }

    /// Refreshes open linked PRs on the active thread via `pullRequests.summary` when a thread
    /// is opened, updated, or the connection comes back live (respecting `LINKED_SUMMARY_AGE`
    /// and rate-limit backoff so rapid switching or fresh list loads never re-fetch).
    pub(super) fn refresh_active_thread_linked_prs(&mut self, now: Instant) {
        if self.bridge.is_none()
            || !self.socket_is_live()
            || self.pr_follow.is_pr_backed_off(None, now)
        {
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
            let key_l = pr.key().to_ascii_lowercase();
            let dirty_due = self.pr_follow.linked_due.contains(&key_l);
            let live_state = self.resolved_live_thread_pr(Some(&thr), &pr);
            let is_terminal = live_state.state.as_deref().is_some_and(|st| {
                st.eq_ignore_ascii_case("merged")
                    || (!dirty_due && st.eq_ignore_ascii_case("closed"))
            });
            if is_terminal {
                continue;
            }
            if open_pr_key.as_deref() == Some(key_l.as_str()) {
                continue;
            }
            if let Some(read_at) = self.pr_follow.linked_read.get(&key_l).copied()
                && !dirty_due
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

    /// Keeps the active thread's open linked PRs (shown in the workspace card and Linked PRs
    /// panel) fresh via `pullRequests.summary` while the user is actively focused.
    fn follow_active_thread_linked_prs(&mut self, now: Instant) -> Option<Instant> {
        if self.active_tab != WorkspaceTab::Chat
            || self.active_modal != ActiveModal::None
            || self.bridge.is_none()
            || !self.socket_is_live()
        {
            return None;
        }
        if let Some(backoff_until) = self.pr_follow.pr_backoff_until(None, now) {
            return Some(backoff_until);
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
        let active = self.user_is_active_for_polling(now);

        for pr in linked {
            let key_l = pr.key().to_ascii_lowercase();
            let dirty_due = self.pr_follow.linked_due.contains(&key_l);
            let live_state = self.resolved_live_thread_pr(Some(&thr), &pr);
            let is_terminal = live_state.state.as_deref().is_some_and(|st| {
                st.eq_ignore_ascii_case("merged")
                    || (!dirty_due && st.eq_ignore_ascii_case("closed"))
            });
            if is_terminal {
                continue;
            }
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
            let due_at = match self.pr_follow.linked_read.get(&key_l).copied() {
                None if dirty_due => Some(now),
                None if active => {
                    // Initial fetches are triggered explicitly on `select_thread`, `ShellLoaded`,
                    // `WsStatus(true)`, and thread updates; seed the periodic cadence here.
                    self.pr_follow.linked_read.insert(key_l.clone(), now);
                    Some(now + LINKED_SUMMARY_AGE)
                }
                None => None,
                Some(read_at) if dirty_due => Some(read_at + LINKED_SUMMARY_GAP),
                Some(read_at) if active => Some(read_at + LINKED_SUMMARY_AGE),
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
                if active {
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
        self.clear_pr_rate_limit(env_id);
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
        let ended_state = ended
            .then(|| read.state.clone())
            .filter(|st| st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed"));
        if let Some(ref st) = ended_state {
            detail.state = st.clone();
            detail.is_draft = false;
            detail.auto_merge_enabled = Some(false);
            detail.auto_merge_method = None;
            detail.merge_queue = None;
        }
        let was_running = detail.checks.iter().any(|check| {
            matches!(
                check.outcome(),
                CheckOutcome::Pending | CheckOutcome::ActionRequired
            )
        });
        let (repository, number) = (detail.repository.clone(), detail.number);
        let state = PullRequestCheck::overall(&read.checks);
        detail.checks = read.checks;
        let now_running = detail.checks.iter().any(|check| {
            matches!(
                check.outcome(),
                CheckOutcome::Pending | CheckOutcome::ActionRequired
            )
        });
        if (ended || (was_running && !now_running))
            && self.active_pr_view.as_ref().is_some_and(|v| v.key == key)
        {
            // Merged/closed: re-read full detail + comments. CI settled while still open:
            // re-read detail only (without comments) so mergeability updates cheaply.
            match &mut self.pr_follow.view_due {
                Some((_, with_activity)) => *with_activity |= ended,
                slot @ None => *slot = Some((Instant::now(), ended)),
            }
        }
        if let Some(ref st) = ended_state {
            self.set_pr_terminal_state_in_env(env_id, &repository, number, st);
            self.note_master_pr_terminal(env_id, &repository, number, st, true);
        }
        if let Some(state) = state {
            self.set_pr_checks_state_in_env(env_id, &repository, number, state);
            self.master_feed.bump();
        }
        self.reconcile_pr_merge_ui();
    }

    fn set_pr_terminal_state_in_env(
        &mut self,
        env_id: Option<&str>,
        repository: &str,
        number: u64,
        state: &str,
    ) {
        let apply = |list: &mut crate::tracked::TrackedVec<crate::protocol::PullRequestEntry>,
                     threads: &mut [crate::protocol::ThreadShell],
                     archived: &mut [crate::protocol::ThreadShell]| {
            for entry in list.iter_mut() {
                if entry.number == number
                    && entry.repository.eq_ignore_ascii_case(repository)
                    && !entry.state.eq_ignore_ascii_case("merged")
                {
                    entry.state = state.to_owned();
                    entry.is_draft = false;
                    entry.auto_merge_enabled = Some(false);
                    entry.auto_merge_method = None;
                    entry.merge_queue = None;
                    entry.rebase_required = None;
                }
            }
            for thr in threads.iter_mut().chain(archived.iter_mut()) {
                for link in &mut thr.pull_requests {
                    if link.number == number && link.repository.eq_ignore_ascii_case(repository) {
                        let snap = link.snapshot.get_or_insert_with(Default::default);
                        if !snap
                            .state
                            .as_deref()
                            .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                        {
                            snap.state = Some(state.to_owned());
                            snap.is_draft = Some(false);
                            snap.rebase_required = None;
                        }
                    }
                }
            }
        };
        if self.is_focused_env(env_id) {
            apply(
                &mut self.pull_requests,
                &mut self.threads,
                &mut self.archived_threads,
            );
        } else if let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            apply(
                &mut server.live.pull_requests,
                &mut server.threads,
                &mut server.live.archived_threads,
            );
        }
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

#![forbid(unsafe_code)]

//! Multi-environment Pull Requests & Issues unification (matching Electron's `PullRequestsPage`
//! and `IssuesPage` multi-server merge and per-PR environment routing).
//!
//! Each connected live environment keeps its own `pull_requests`, `pr_viewers`, `issues`,
//! `projects`, and `threads` in its own session (`AppState` for focused, `OtherServer` for
//! pooled), while the Pull Requests & Issues page merges and deduplicates across all live
//! environments by default (`pr_filter_env_id == None`) and routes per-PR / per-issue RPCs
//! directly to the owning environment's live `ServerBridge`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::other_servers::{OtherServer, Reach};
use super::{AppState, OpenPullRequestView, WorkspaceTab};
use crate::client::ClientCommand;
use crate::protocol::{
    EnvironmentCapabilities, IssueEntry, ProjectShell, PullRequestCheck, PullRequestDetail,
    PullRequestEntry, ResolvedThreadPr, ThreadPrBadge, ThreadPullRequestSnapshot, ThreadShell,
    pr_mergeability_is_known,
};
use crate::ui::prs_issues_view::make_resolved_pr_link;

/// A pull request paired with the `environment_id` that owns it.
#[derive(Clone, Copy)]
pub struct EnvPr<'a> {
    pub env_id: &'a str,
    pub pr: &'a PullRequestEntry,
}

/// An issue paired with the `environment_id` that owns it.
#[derive(Clone, Copy)]
pub struct EnvIssue<'a> {
    pub env_id: &'a str,
    pub issue: &'a IssueEntry,
}

/// Resolved live data sources for a thread-linked PR, shared by bucketing
/// (`resolved_live_thread_pr`) and visual badges (`pr_health_visual`) so they never disagree.
pub(crate) struct LiveThreadPrSources<'a> {
    pub detail: Option<&'a PullRequestDetail>,
    pub entry: Option<&'a PullRequestEntry>,
    pub link_snap: Option<&'a ThreadPullRequestSnapshot>,
    pub prefer_entry: bool,
    pub state: Option<&'a str>,
    pub is_draft: bool,
}

/// The threads of one server, and the ones that fix a pull request, by its repository in lowercase
/// and its number.
struct PrThreads<'a> {
    listed: &'a [ThreadShell],
    archived: &'a [ThreadShell],
    quick_fixes: &'a HashMap<(String, u64), String>,
}

/// A thread linked to a pull request together with the environment that owns it (`None` = focused,
/// `Some(env_id)` = pooled `OtherServer`).
#[derive(Clone)]
pub(crate) struct EnvLinkedThread<'a> {
    pub env_id: Option<String>,
    pub thread: &'a ThreadShell,
}

impl AppState {
    /// Whether `env_id` refers to the currently focused environment slot (including `None` or `""`
    /// used by single-environment fixtures and demo mode).
    pub(crate) fn is_focused_env(&self, env_id: Option<&str>) -> bool {
        match env_id {
            None | Some("") => true,
            Some(eid) => self.environment.environment_id == eid,
        }
    }

    /// The focused environment ID when known (`None` in demo/unit fixtures with empty ID).
    pub(crate) fn focused_env_id_opt(&self) -> Option<String> {
        (!self.environment.environment_id.is_empty())
            .then(|| self.environment.environment_id.clone())
    }

    /// Normalized environment ID tag to attach to views/commands (`None` when focused has empty ID).
    pub(crate) fn normalize_env_id(&self, env_id: Option<&str>) -> Option<String> {
        match env_id {
            Some(eid) if !eid.is_empty() => Some(eid.to_owned()),
            _ => self.focused_env_id_opt(),
        }
    }

    /// Whether the target environment (`None` = focused) has a live WebSocket bridge.
    pub(crate) fn env_is_live(&self, env_id: Option<&str>) -> bool {
        if self.is_focused_env(env_id) {
            self.connection.is_live()
        } else if let Some(eid) = env_id {
            self.other_servers
                .get(eid)
                .is_some_and(|o| o.reach == Reach::Live && o.bridge.is_some())
        } else {
            false
        }
    }

    /// Whether the viewer holds `scope` on the target environment (`None` = focused).
    pub(crate) fn env_can(&self, env_id: Option<&str>, scope: &str) -> bool {
        if self.is_focused_env(env_id) {
            self.can(scope)
        } else if let Some(eid) = env_id {
            self.other_servers.get(eid).is_some_and(|o| {
                !o.auth.unknown && (!o.auth.authenticated || o.auth.grants_scope(scope))
            })
        } else {
            false
        }
    }

    /// Server capabilities advertised by the target environment (`None` = focused).
    pub(crate) fn env_capabilities(&self, env_id: Option<&str>) -> &EnvironmentCapabilities {
        if self.is_focused_env(env_id) {
            &self.environment.capabilities
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            &server.live.environment.capabilities
        } else {
            &self.environment.capabilities
        }
    }

    /// Whether AI review guides are enabled on the target environment (`None` = focused).
    pub(crate) fn env_review_guides_enabled(&self, env_id: Option<&str>) -> bool {
        if self.is_focused_env(env_id) {
            self.server_settings.review_guides_enabled
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            server.live.server_settings.review_guides_enabled
        } else {
            self.server_settings.review_guides_enabled
        }
    }

    /// Sends a PR or Issue `ClientCommand` to `env_id`'s live bridge (`None` or focused ID ->
    /// `self.send_live`).
    pub(crate) fn send_to_pr_env(&self, env_id: Option<&str>, cmd: ClientCommand) -> bool {
        if self.is_focused_env(env_id) {
            self.send_live(cmd)
        } else if let Some(eid) = env_id {
            if self
                .other_servers
                .get(eid)
                .is_some_and(|o| o.reach == Reach::Live && o.bridge.is_some())
            {
                self.send_to_env(eid, cmd)
            } else {
                false
            }
        } else {
            false
        }
    }

    /// Live environments eligible for the PRs & Issues Server filter, in deterministic order
    /// (matching `connected_environment_summaries()`).
    pub fn pr_filter_environments(&self) -> Vec<(String, String)> {
        self.connected_environment_summaries()
            .into_iter()
            .filter(|e| e.reach == Reach::Live)
            .map(|e| (e.environment_id, e.label))
            .collect()
    }

    /// Display label for `env_id` across focused and pooled environments.
    pub fn pr_env_label(&self, env_id: &str) -> String {
        if env_id.is_empty() || self.environment.environment_id == env_id {
            let lbl = self.environment.label.trim();
            if !lbl.is_empty() {
                return lbl.to_owned();
            }
        }
        if let Some(o) = self.other_servers.get(env_id)
            && !o.label.trim().is_empty()
        {
            return o.label.clone();
        }
        if let Some(cat) = self
            .persisted
            .environment_catalog
            .iter()
            .find(|c| c.environment_id == env_id && !c.label.trim().is_empty())
        {
            return cat.label.clone();
        }
        env_id.to_owned()
    }

    /// Live pooled `OtherServer` indices in deterministic order (matching `pr_filter_environments`
    /// stability: sorted by lowercased label, then environment ID).
    fn sorted_live_pooled_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = self
            .other_servers
            .list()
            .iter()
            .enumerate()
            .filter(|(_, o)| o.reach == Reach::Live)
            .map(|(i, _)| i)
            .collect();
        indices.sort_by(|&a, &b| {
            let oa = &self.other_servers.list()[a];
            let ob = &self.other_servers.list()[b];
            oa.label
                .to_ascii_lowercase()
                .cmp(&ob.label.to_ascii_lowercase())
                .then_with(|| oa.id.cmp(&ob.id))
        });
        indices
    }

    /// Combined revision tuple that bumps whenever focused OR any pooled server's PRs change.
    pub(crate) fn pr_list_rev(&self) -> (u64, u64) {
        (self.pull_requests.rev(), self.other_servers.rev())
    }

    /// Combined revision tuple that bumps whenever focused OR any pooled server's issues change.
    pub(crate) fn issue_list_rev(&self) -> (u64, u64) {
        (self.issues.rev(), self.other_servers.rev())
    }

    /// Whether at least one environment participating in the PRs & Issues page is live.
    pub(crate) fn any_pr_env_is_live(&self) -> bool {
        match self.pr_filter_env_id.as_deref() {
            Some(eid) => self.env_is_live(Some(eid)),
            None => {
                self.connection.is_live()
                    || self
                        .other_servers
                        .list()
                        .iter()
                        .any(|o| o.reach == Reach::Live)
            }
        }
    }

    /// Whether any participating environment currently holds pull requests.
    pub(crate) fn any_env_has_prs(&self) -> bool {
        match self.pr_filter_env_id.as_deref() {
            Some(eid) => !self.pull_requests_for_env(Some(eid)).is_empty(),
            None => {
                !self.pull_requests.is_empty()
                    || self
                        .other_servers
                        .list()
                        .iter()
                        .any(|o| o.reach == Reach::Live && !o.live.pull_requests.is_empty())
            }
        }
    }

    /// Whether any participating environment currently holds issues.
    pub(crate) fn any_env_has_issues(&self) -> bool {
        match self.pr_filter_env_id.as_deref() {
            Some(eid) => !self.issues_for_env(Some(eid)).is_empty(),
            None => {
                !self.issues.is_empty()
                    || self
                        .other_servers
                        .list()
                        .iter()
                        .any(|o| o.reach == Reach::Live && !o.live.issues.is_empty())
            }
        }
    }

    pub(crate) fn pr_viewers_for_env(&self, env_id: Option<&str>) -> &HashMap<String, String> {
        if self.is_focused_env(env_id) {
            &self.pr_viewers
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            &server.live.pr_viewers
        } else {
            &self.pr_viewers
        }
    }

    pub(crate) fn pull_requests_for_env(&self, env_id: Option<&str>) -> &[PullRequestEntry] {
        if self.is_focused_env(env_id) {
            &self.pull_requests
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            &server.live.pull_requests
        } else {
            &[]
        }
    }

    pub(crate) fn issues_for_env(&self, env_id: Option<&str>) -> &[IssueEntry] {
        if self.is_focused_env(env_id) {
            &self.issues
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            &server.live.issues
        } else {
            &[]
        }
    }

    pub(crate) fn projects_for_env(&self, env_id: Option<&str>) -> &[ProjectShell] {
        if self.is_focused_env(env_id) {
            &self.projects
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            &server.projects
        } else {
            &[]
        }
    }

    pub(crate) fn project_for_in_env(
        &self,
        env_id: Option<&str>,
        project_id: &str,
    ) -> Option<&ProjectShell> {
        self.projects_for_env(env_id)
            .iter()
            .find(|p| p.id == project_id)
    }

    pub(crate) fn scratch_root_for_env(&self, env_id: Option<&str>) -> Option<&str> {
        if self.is_focused_env(env_id) {
            self.scratch_workspace_root.as_deref()
        } else if let Some(server) = env_id.and_then(|eid| self.other_servers.get(eid)) {
            server.live.scratch_workspace_root.as_deref()
        } else {
            None
        }
    }

    /// The ids of the environments to list pull requests and issues of: `picked`, or else every live
    /// one. The focused one comes first, so that it is the one that shows what they share.
    fn listed_env_ids(&self, picked: Option<&str>) -> Vec<&str> {
        let focused_id = self.environment.environment_id.as_str();
        let servers = self.other_servers.list();
        match picked {
            Some(eid) if self.is_focused_env(Some(eid)) => vec![focused_id],
            Some(eid) => servers
                .iter()
                .filter(|o| o.id == eid && o.reach == Reach::Live)
                .map(|o| o.id.as_str())
                .collect(),
            None => std::iter::once(focused_id)
                .chain(self.sorted_live_pooled_indices().into_iter().map(|i| servers[i].id.as_str()))
                .collect(),
        }
    }

    fn env_prs(&self, picked: Option<&str>) -> Vec<EnvPr<'_>> {
        self.listed_env_ids(picked)
            .into_iter()
            .flat_map(|env_id| {
                self.pull_requests_for_env(Some(env_id)).iter().map(move |pr| EnvPr { env_id, pr })
            })
            .collect()
    }

    fn env_issues(&self, picked: Option<&str>) -> Vec<EnvIssue<'_>> {
        self.listed_env_ids(picked)
            .into_iter()
            .flat_map(|env_id| {
                self.issues_for_env(Some(env_id)).iter().map(move |issue| EnvIssue { env_id, issue })
            })
            .collect()
    }

    /// All pull requests across all live connected environments (ignoring `pr_filter_env_id`).
    pub(crate) fn all_live_env_prs(&self) -> Vec<EnvPr<'_>> {
        self.env_prs(None)
    }

    /// All pull requests across the currently scoped environment(s) (respecting `pr_filter_env_id`).
    pub(crate) fn all_env_prs(&self) -> Vec<EnvPr<'_>> {
        self.env_prs(self.pr_filter_env_id.as_deref())
    }

    /// All issues across all live connected environments (ignoring `pr_filter_env_id`).
    pub(crate) fn all_live_env_issues(&self) -> Vec<EnvIssue<'_>> {
        self.env_issues(None)
    }

    /// All issues across the currently scoped environment(s) (respecting `pr_filter_env_id`).
    pub(crate) fn all_env_issues(&self) -> Vec<EnvIssue<'_>> {
        self.env_issues(self.pr_filter_env_id.as_deref())
    }

    /// Whether `pr` was authored by someone other than the signed-in viewer on `env_id`.
    pub fn is_pr_authored_by_other_user_in_env(&self, env_id: &str, pr: &PullRequestEntry) -> bool {
        let Some(author_login) = pr
            .author
            .as_ref()
            .map(|a| a.login.trim())
            .filter(|l| !l.is_empty())
        else {
            return pr.viewer_review_requested;
        };
        let viewers = self.pr_viewers_for_env(Some(env_id));
        let host = pr.host.trim();
        let viewer = pr
            .viewer
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| {
                (!host.is_empty())
                    .then(|| {
                        viewers
                            .iter()
                            .find(|(h, _)| h.eq_ignore_ascii_case(host))
                            .map(|(_, v)| v.as_str())
                    })
                    .flatten()
            })
            .or_else(|| {
                (viewers.len() == 1)
                    .then(|| viewers.values().next().map(String::as_str))
                    .flatten()
            });
        match viewer {
            Some(v) if !v.trim().is_empty() => !author_login.eq_ignore_ascii_case(v.trim()),
            _ => pr.viewer_review_requested,
        }
    }

    /// Whether two live environments share the exact same raw `project_id` string.
    fn pr_project_id_is_ambiguous(&self, project_id: &str) -> bool {
        if project_id.is_empty() || project_id.starts_with("repo:") {
            return false;
        }
        let mut count = 0usize;
        if self.projects.iter().any(|p| p.id == project_id) {
            count += 1;
        }
        for o in self.other_servers.list() {
            if o.reach == Reach::Live && o.projects.iter().any(|p| p.id == project_id) {
                count += 1;
                if count > 1 {
                    return true;
                }
            }
        }
        false
    }

    /// Stable project filter key for `(env_id, raw_key)`: stays equal to `raw_key` whenever the
    /// project ID is unique across connected environments (all UUIDs and single-env mode), and
    /// prefixes `env:{env_id}:` only when two connected servers reuse the exact same raw ID.
    pub fn pr_project_filter_key(&self, env_id: &str, raw_key: &str) -> String {
        if !env_id.is_empty() && self.pr_project_id_is_ambiguous(raw_key) {
            format!("env:{env_id}:{raw_key}")
        } else {
            raw_key.to_owned()
        }
    }

    /// Parses a project filter key into `(optional_env_id, raw_project_id)`.
    pub fn parse_pr_project_filter_key(key: &str) -> (Option<&str>, &str) {
        if let Some(rest) = key.strip_prefix("env:")
            && let Some((eid, pid)) = rest.split_once(':')
            && !eid.is_empty()
            && !pid.is_empty()
        {
            return (Some(eid), pid);
        }
        (None, key)
    }

    /// Whether `(env_id, raw_project_key)` matches `self.pr_filter_project_ids`.
    pub fn matches_pr_project_filter(&self, env_id: &str, raw_project_key: &str) -> bool {
        if self.pr_filter_project_ids.is_empty() {
            return true;
        }
        let scoped = if !env_id.is_empty() {
            Some(format!("env:{env_id}:{raw_project_key}"))
        } else {
            None
        };
        if let Some(ref sk) = scoped
            && self.pr_filter_project_ids.contains(sk)
        {
            return true;
        }
        // Only allow unscoped raw key to match when unambiguous (or when filter explicitly holds raw).
        self.pr_filter_project_ids.contains(raw_project_key)
    }

    /// Resolves which environment owns a selected project filter key.
    pub(crate) fn env_for_project_filter_key(&self, key: &str) -> Option<(String, String)> {
        let (explicit_env, raw_pid) = Self::parse_pr_project_filter_key(key);
        if raw_pid.is_empty() || raw_pid.starts_with("repo:") {
            return None;
        }
        if let Some(eid) = explicit_env {
            return Some((eid.to_owned(), raw_pid.to_owned()));
        }
        if self.projects.iter().any(|p| p.id == raw_pid) {
            return Some((self.environment.environment_id.clone(), raw_pid.to_owned()));
        }
        for o in self.other_servers.list() {
            if o.reach == Reach::Live && o.projects.iter().any(|p| p.id == raw_pid) {
                return Some((o.id.clone(), raw_pid.to_owned()));
            }
        }
        // Fallback to focused env (matches existing single-env unit test behavior).
        Some((self.environment.environment_id.clone(), raw_pid.to_owned()))
    }

    /// Sets the Pull Requests & Issues Server filter (`None` = All servers), matching Electron's
    /// `Filters -> Server` selector (clears project filter when switching server scope).
    pub fn set_pr_filter_env(&mut self, env_id: Option<String>) {
        self.note_user_activity();
        let normalized = env_id.filter(|id| !id.trim().is_empty());
        if self.pr_filter_env_id == normalized {
            return;
        }
        self.pr_filter_env_id = normalized.clone();
        self.pr_filter_project_ids.clear();
        self.reconcile_pr_merge_ui();
        // When scoping to a specific server whose repos overlapped another live server in "All"
        // mode (so they were deduplicated away), or when the newly scoped server(s) have not been
        // loaded yet, refresh only the active subtab.
        let needs_shared_fill = normalized
            .as_deref()
            .is_some_and(|eid| self.env_has_shared_repo_with_other_live_env(eid));
        if self.pr_issues_subtab == 1 {
            if needs_shared_fill || !self.any_env_has_issues() {
                self.refresh_issues();
            } else {
                self.refresh_issues_if_stale();
            }
        } else if needs_shared_fill || !self.any_env_has_prs() {
            self.refresh_pull_requests_opts(true, false, true);
        } else {
            self.refresh_prs_and_issues_if_stale();
        }
    }

    /// Looks up a PR by `key` across the currently scoped participating environments.
    pub fn find_env_pr_by_key(&self, key: &str) -> Option<(String, PullRequestEntry)> {
        for item in self.all_env_prs() {
            if item.pr.key() == key {
                return Some((item.env_id.to_owned(), item.pr.clone()));
            }
        }
        for item in self.all_live_env_prs() {
            if item.pr.key() == key {
                return Some((item.env_id.to_owned(), item.pr.clone()));
            }
        }
        None
    }

    /// Looks up a PR by `key` inside a specific environment (`None` = focused).
    pub fn find_env_pr_in(&self, env_id: Option<&str>, key: &str) -> Option<PullRequestEntry> {
        self.pull_requests_for_env(env_id)
            .iter()
            .find(|p| p.key() == key)
            .cloned()
    }

    /// Looks up an issue by `(scope, key)` across participating environments (or a specific env).
    pub fn find_env_issue(
        &self,
        env_id: Option<&str>,
        scope: &str,
        key: &str,
    ) -> Option<(String, IssueEntry)> {
        if let Some(eid) = env_id {
            return self
                .issues_for_env(Some(eid))
                .iter()
                .find(|i| i.scope == scope && i.key == key)
                .map(|i| (eid.to_owned(), i.clone()));
        }
        for item in self.all_env_issues() {
            if item.issue.scope == scope && item.issue.key == key {
                return Some((item.env_id.to_owned(), item.issue.clone()));
            }
        }
        for item in self.all_live_env_issues() {
            if item.issue.scope == scope && item.issue.key == key {
                return Some((item.env_id.to_owned(), item.issue.clone()));
            }
        }
        None
    }

    /// Finds the active or cached `OpenPullRequestView` matching both `env_id` and `key` so events
    /// from one server never mutate a same-repo PR view belonging to another server.
    pub(super) fn pr_view_for_env_mut(
        &mut self,
        env_id: Option<&str>,
        key: &str,
    ) -> Option<&mut OpenPullRequestView> {
        let want_focused = self.is_focused_env(env_id);
        let focused_id = self.environment.environment_id.clone();
        let matches = |v: &OpenPullRequestView| {
            if !v.key.eq_ignore_ascii_case(key) {
                return false;
            }
            let view_is_focused = match v.environment_id.as_deref() {
                None | Some("") => true,
                Some(ve) => ve == focused_id,
            };
            if want_focused {
                view_is_focused
            } else {
                !view_is_focused && v.environment_id.as_deref() == env_id
            }
        };
        if self.active_pr_view.as_ref().is_some_and(matches) {
            return self.active_pr_view.as_mut();
        }
        if self.cached_pr_views.get(key).is_some_and(matches) {
            return self.cached_pr_views.get_mut(key);
        }
        if let Some(view) = self.cached_pr_views.values_mut().find(|v| matches(v)) {
            return Some(view);
        }
        if !want_focused
            && let Some(eid) = env_id
            && let Some(server) = self.other_servers.get_mut_pub(eid)
        {
            if server
                .live
                .active_pr_view
                .as_ref()
                .is_some_and(|v| v.key.eq_ignore_ascii_case(key))
            {
                return server.live.active_pr_view.as_mut();
            }
            if server.live.cached_pr_views.contains_key(key) {
                return server.live.cached_pr_views.get_mut(key);
            }
            if let Some(view) = server
                .live
                .cached_pr_views
                .values_mut()
                .find(|v| v.key.eq_ignore_ascii_case(key))
            {
                return Some(view);
            }
        }
        None
    }

    /// The threads of `env_id` (`None` = focused) that a pull request may belong to.
    fn pr_threads_for_env(&self, env_id: Option<&str>) -> Option<PrThreads<'_>> {
        if self.is_focused_env(env_id) {
            return Some(PrThreads {
                listed: &self.threads,
                archived: &self.archived_threads,
                quick_fixes: &self.pr_quick_fix_threads,
            });
        }
        let server = self.other_servers.get(env_id?)?;
        Some(PrThreads {
            listed: &server.threads,
            archived: &server.live.archived_threads,
            quick_fixes: &server.live.pr_quick_fix_threads,
        })
    }

    /// Finds listed threads of `env_id` (`None` = focused) associated with a pull request (either
    /// via explicit PR link, active quick-fix fork link, or matching branch + project), excluding
    /// background Hub-feeder automations and ranking non-automation threads ahead of scheduled tasks.
    pub fn threads_linked_to_pr_in_env(
        &self,
        env_id: Option<&str>,
        pr: &PullRequestEntry,
    ) -> Vec<&ThreadShell> {
        self.threads_linked_to_pr_in_env_inner(env_id, pr, false)
    }

    fn threads_linked_to_pr_in_env_inner(
        &self,
        env_id: Option<&str>,
        pr: &PullRequestEntry,
        require_repo_project_for_branch: bool,
    ) -> Vec<&ThreadShell> {
        let Some(PrThreads { listed, archived, quick_fixes }) = self.pr_threads_for_env(env_id)
        else {
            return Vec::new();
        };
        let eid = env_id.unwrap_or(&self.environment.environment_id);
        let repo_lower = pr.repository.trim().to_ascii_lowercase();
        let repo_project_id = self.project_id_for_repo_in_env(eid, &pr.repository);
        let project_contradicts_repo = |pid: &str| {
            !repo_lower.is_empty()
                && self
                    .project_for_in_env(env_id, pid)
                    .and_then(Self::canonical_repo_name_for_project)
                    .is_some_and(|canon| canon != repo_lower)
        };
        let pr_pid_usable = !pr.project_id.is_empty()
            && !self.is_pr_catch_all_project_id_in_env(eid, &pr.project_id)
            && !project_contradicts_repo(&pr.project_id);
        let matches_branch_project = |pid: &str| {
            if let Some(rpid) = repo_project_id.as_deref() {
                pid == rpid || (pr_pid_usable && pid == pr.project_id)
            } else if require_repo_project_for_branch {
                false
            } else if pr_pid_usable {
                pid == pr.project_id
            } else {
                pr.project_id.is_empty() && !project_contradicts_repo(pid)
            }
        };
        let quick_fix_tid = quick_fixes
            .get(&(repo_lower.clone(), pr.number))
            .filter(|_| self.persisted.pr_thread_memory_version >= 2);
        let links_pr = |t: &ThreadShell| {
            t.active_pull_requests().iter().any(|linked| {
                linked.number == pr.number
                    && ((!pr.repository.is_empty()
                        && linked.repository.eq_ignore_ascii_case(&pr.repository))
                        || (!pr.url.is_empty() && linked.url == pr.url)
                        || (pr_pid_usable && linked.project_id == pr.project_id)
                        || (linked.repository.is_empty()
                            && repo_project_id.as_deref() == Some(linked.project_id.as_str())))
            })
        };
        let is_on_branch = |t: &ThreadShell| {
            !pr.head_branch.is_empty()
                && t.branch.as_deref() == Some(pr.head_branch.as_str())
                && matches_branch_project(&t.project_id)
        };
        let is_focused = self.is_focused_env(env_id);
        let mut matched: Vec<&ThreadShell> = listed
            .iter()
            .chain(archived)
            .filter(|t| t.is_listed() && !self.is_pr_excluded_automation_thread(eid, t))
            .filter(|t| quick_fix_tid == Some(&t.id) || links_pr(t) || is_on_branch(t))
            .collect();
        matched.sort_by(|a, b| {
            let a_auto = self.is_scheduled_automation_thread(eid, a);
            let b_auto = self.is_scheduled_automation_thread(eid, b);
            let a_qf = is_focused && quick_fix_tid == Some(&a.id);
            let b_qf = is_focused && quick_fix_tid == Some(&b.id);
            a_auto
                .cmp(&b_auto)
                .then_with(|| b_qf.cmp(&a_qf))
                .then_with(|| b.is_working_or_waiting().cmp(&a.is_working_or_waiting()))
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        matched
    }

    /// Finds threads linked to `pr`, starting with `preferred_env` (`None` = focused) and then
    /// checking other live environments so a PR opened from a Hub webhook/automation server or a
    /// deduplicated multi-server PR list still locates its actual working thread on another server.
    pub(crate) fn threads_linked_to_pr_across_envs(
        &self,
        preferred_env: Option<&str>,
        pr: &PullRequestEntry,
    ) -> Vec<EnvLinkedThread<'_>> {
        let pref_norm = self.normalize_env_id(preferred_env);
        let mut out: Vec<EnvLinkedThread<'_>> = self
            .threads_linked_to_pr_in_env(preferred_env, pr)
            .into_iter()
            .map(|thread| EnvLinkedThread {
                env_id: pref_norm.clone(),
                thread,
            })
            .collect();
        if pr.repository.is_empty() && pr.url.is_empty() {
            return out;
        }
        let probe = PullRequestEntry {
            project_id: String::new(),
            host: pr.host.clone(),
            repository: pr.repository.clone(),
            number: pr.number,
            url: pr.url.clone(),
            head_branch: pr.head_branch.clone(),
            ..PullRequestEntry::default()
        };
        let mut other_envs: Vec<Option<String>> = Vec::new();
        if !self.is_focused_env(preferred_env) {
            other_envs.push(None);
        }
        for idx in self.sorted_live_pooled_indices() {
            let server = &self.other_servers.list()[idx];
            if !self.same_view_env(Some(server.id.as_str()), preferred_env) {
                other_envs.push(Some(server.id.clone()));
            }
        }
        let initial_len = out.len();
        for other_env in other_envs {
            for thread in
                self.threads_linked_to_pr_in_env_inner(other_env.as_deref(), &probe, true)
            {
                let already = out.iter().any(|existing| {
                    existing.thread.id == thread.id
                        && self.same_view_env(existing.env_id.as_deref(), other_env.as_deref())
                });
                if !already {
                    out.push(EnvLinkedThread {
                        env_id: other_env.clone(),
                        thread,
                    });
                }
            }
        }
        if out.len() > initial_len {
            let repo_lower = pr.repository.trim().to_ascii_lowercase();
            let focused_qf = self
                .pr_quick_fix_threads
                .get(&(repo_lower, pr.number))
                .filter(|_| self.persisted.pr_thread_memory_version >= 2)
                .map(String::as_str);
            out.sort_by(|a, b| {
                let a_eid = a.env_id.as_deref().unwrap_or(&self.environment.environment_id);
                let b_eid = b.env_id.as_deref().unwrap_or(&self.environment.environment_id);
                let a_auto = self.is_scheduled_automation_thread(a_eid, a.thread);
                let b_auto = self.is_scheduled_automation_thread(b_eid, b.thread);
                let a_pref = self.same_view_env(a.env_id.as_deref(), pref_norm.as_deref());
                let b_pref = self.same_view_env(b.env_id.as_deref(), pref_norm.as_deref());
                let a_qf = a.env_id.is_none() && focused_qf == Some(a.thread.id.as_str());
                let b_qf = b.env_id.is_none() && focused_qf == Some(b.thread.id.as_str());
                a_auto
                    .cmp(&b_auto)
                    .then_with(|| b_pref.cmp(&a_pref))
                    .then_with(|| b_qf.cmp(&a_qf))
                    .then_with(|| {
                        b.thread
                            .is_working_or_waiting()
                            .cmp(&a.thread.is_working_or_waiting())
                    })
                    .then_with(|| b.thread.updated_at.cmp(&a.thread.updated_at))
                    .then_with(|| a.thread.id.cmp(&b.thread.id))
            });
        }
        out
    }

    /// Returns ONLY an existing dedicated PR action thread of `env_id` (`None` = focused) for this
    /// pull request:
    /// 1. Explicitly recorded in `pr_quick_fix_threads` / `persisted.pr_thread_memory` (v2+) when
    ///    forked or created by the PR magic action button (never a multi-PR parent thread).
    /// 2. Or a linked single-PR thread forked from another thread on this PR (or titled via
    ///    `pr_quick_action_thread_title`), so cross-device / post-restart sessions still find it.
    ///
    /// Original parent threads that merely authored or mentioned the PR (whether single-PR or
    /// multi-PR) are intentionally excluded so clicking the PR magic button always forks a clean
    /// dedicated PR thread, and when nothing needs action the magic button stays hidden until a
    /// dedicated PR thread exists.
    pub fn pr_action_thread_for_pr_in_env(
        &self,
        env_id: Option<&str>,
        pr: &PullRequestEntry,
    ) -> Option<&ThreadShell> {
        let PrThreads { listed, quick_fixes, .. } = self.pr_threads_for_env(env_id)?;
        let eid = env_id.unwrap_or(&self.environment.environment_id);
        let linked = self.threads_linked_to_pr_in_env(env_id, pr);
        let is_dedicated = |t: &ThreadShell| {
            Self::is_dedicated_pr_action_thread(t, pr, &linked)
                && !self.is_pr_excluded_automation_thread(eid, t)
        };
        let is_active = |t: &ThreadShell| t.is_working_or_waiting() || t.needs_attention();
        let remembered = quick_fixes
            .get(&(pr.repository.to_ascii_lowercase(), pr.number))
            .and_then(|tid| {
                listed.iter().find(|t| {
                    t.id == *tid
                        && Self::is_eligible_pr_action_thread(t)
                        && !self.is_pr_excluded_automation_thread(eid, t)
                })
            })
            .filter(|thr| {
                // v2 only records threads freshly forked/created by the PR magic button; keep
                // them even if a rebase agent inspected a sibling PR in a stack.
                self.persisted.pr_thread_memory_version >= 2 || is_dedicated(thr)
            });
        let dedicated = || linked.iter().copied().filter(|t| is_dedicated(t));
        // If a remembered dedicated PR thread is actively working/waiting or needs attention,
        // return it right away; otherwise prefer any actively running dedicated PR thread first.
        remembered
            .filter(|t| is_active(t))
            .or_else(|| dedicated().find(|t| is_active(t)))
            .or(remembered)
            .or_else(|| dedicated().find(|t| !t.is_settled()))
            .or_else(|| dedicated().next())
    }

    pub(crate) fn pr_action_thread_for_pr_across_envs(
        &self,
        preferred_env: Option<&str>,
        pr: &PullRequestEntry,
    ) -> Option<EnvLinkedThread<'_>> {
        if let Some(thread) = self.pr_action_thread_for_pr_in_env(preferred_env, pr) {
            return Some(EnvLinkedThread {
                env_id: self.normalize_env_id(preferred_env),
                thread,
            });
        }
        if pr.repository.is_empty() && pr.url.is_empty() {
            return None;
        }
        let probe = PullRequestEntry {
            project_id: String::new(),
            host: pr.host.clone(),
            repository: pr.repository.clone(),
            number: pr.number,
            url: pr.url.clone(),
            head_branch: pr.head_branch.clone(),
            ..PullRequestEntry::default()
        };
        if !self.is_focused_env(preferred_env)
            && let Some(thread) = self.pr_action_thread_for_pr_in_env(None, &probe)
        {
            return Some(EnvLinkedThread {
                env_id: None,
                thread,
            });
        }
        for idx in self.sorted_live_pooled_indices() {
            let server = &self.other_servers.list()[idx];
            if self.same_view_env(Some(server.id.as_str()), preferred_env) {
                continue;
            }
            if let Some(thread) =
                self.pr_action_thread_for_pr_in_env(Some(server.id.as_str()), &probe)
            {
                return Some(EnvLinkedThread {
                    env_id: Some(server.id.clone()),
                    thread,
                });
            }
        }
        None
    }

    /// Whether the page lists what the focused environment has (respecting `pr_filter_env_id`).
    pub(super) fn lists_focused_env(&self) -> bool {
        self.pr_filter_env_id.as_deref().is_none_or(|eid| self.is_focused_env(Some(eid)))
    }

    /// The other live environments that the page lists (respecting `pr_filter_env_id`).
    fn listed_pooled_servers(&self) -> impl Iterator<Item = &OtherServer> {
        let picked = self.pr_filter_env_id.as_deref();
        self.other_servers
            .list()
            .iter()
            .filter(move |o| o.reach == Reach::Live && picked.is_none_or(|eid| eid == o.id))
    }

    /// The ids of those that can be asked for something, and that `wanted` picks.
    pub(super) fn listed_pooled_env_ids(
        &self,
        wanted: impl Fn(&OtherServer) -> bool,
    ) -> Vec<String> {
        self.listed_pooled_servers()
            .filter(|o| o.bridge.is_some() && wanted(o))
            .map(|o| o.id.clone())
            .collect()
    }

    /// Whether any participating pooled environment is currently loading PR batches.
    pub(crate) fn pooled_pull_requests_loading(&self) -> bool {
        self.listed_pooled_servers()
            .any(|o| o.live.pr_refresh_received_batches < o.live.pr_refresh_expected_batches)
    }

    /// Whether any participating pooled environment is currently loading issues.
    pub(crate) fn pooled_issues_loading(&self) -> bool {
        self.listed_pooled_servers()
            .any(|o| o.live.issue_refresh_settled < o.live.issue_refresh_epoch)
    }

    /// First refresh error among participating environments (focused first, then pooled).
    pub(crate) fn any_pr_refresh_error(&self) -> Option<&str> {
        let focused = self.pr_refresh_error.as_deref().filter(|_| self.lists_focused_env());
        focused.or_else(|| {
            self.listed_pooled_servers().find_map(|o| o.live.pr_refresh_error.as_deref())
        })
    }

    /// First issue refresh error among participating environments (focused first, then pooled).
    pub(crate) fn any_issue_refresh_error(&self) -> Option<&str> {
        let focused = self.issue_refresh_error.as_deref().filter(|_| self.lists_focused_env());
        focused.or_else(|| {
            self.listed_pooled_servers().find_map(|o| o.live.issue_refresh_error.as_deref())
        })
    }

    /// Live environments with active bridges in deterministic priority order: focused env first
    /// (`None`), followed by live pooled envs in `sorted_live_pooled_indices()` order.
    fn ordered_live_pr_envs(&self) -> Vec<Option<String>> {
        let mut envs = Vec::new();
        if self.connection.is_live() && self.bridge.is_some() {
            envs.push(None);
        }
        for idx in self.sorted_live_pooled_indices() {
            let server = &self.other_servers.list()[idx];
            if server.bridge.is_some() {
                envs.push(Some(server.id.clone()));
            }
        }
        envs
    }

    pub(crate) fn canonical_repo_key_for_project(project: &ProjectShell) -> Option<String> {
        project
            .repository_identity
            .as_deref()
            .map(|id| id.canonical_key.trim())
            .filter(|k| !k.is_empty())
            .map(str::to_ascii_lowercase)
    }

    /// Extracts lowercased `owner/repo` from a `RepositoryIdentity::canonical_key` such as
    /// `"github.com/owner/repo"` or `"owner/repo"`.
    pub(crate) fn canonical_repo_name_for_project(project: &ProjectShell) -> Option<String> {
        let raw = Self::canonical_repo_key_for_project(project)?;
        let trimmed = raw.trim_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = trimmed.splitn(3, '/');
        let first = parts.next()?;
        let second = parts.next()?;
        if let Some(rest) = parts.next()
            && (first.contains('.') || first.contains(':') || first == "localhost")
            && !rest.is_empty()
        {
            return Some(format!("{second}/{rest}"));
        }
        Some(trimmed.to_owned())
    }

    /// Whether `env_id` has at least one active tracked project sharing a `canonical_key` with
    /// another live environment.
    fn env_has_shared_repo_with_other_live_env(&self, env_id: &str) -> bool {
        let target_is_focused = self.is_focused_env(Some(env_id));
        let target_keys: HashSet<String> = self
            .projects_for_env(Some(env_id))
            .iter()
            .filter(|p| p.archived_at.is_none())
            .filter_map(Self::canonical_repo_key_for_project)
            .collect();
        if target_keys.is_empty() {
            return false;
        }
        for other in self.ordered_live_pr_envs() {
            let other_is_focused = other.is_none();
            if other_is_focused == target_is_focused
                && (other_is_focused || other.as_deref() == Some(env_id))
            {
                continue;
            }
            if self
                .projects_for_env(other.as_deref())
                .iter()
                .filter(|p| p.archived_at.is_none())
                .filter_map(Self::canonical_repo_key_for_project)
                .any(|k| target_keys.contains(&k))
            {
                return true;
            }
        }
        false
    }

    /// Assigns each repository (`canonical_key`) to at most one live environment when viewing
    /// "All servers" (`pr_filter_env_id.is_none()`), matching Electron's
    /// `assignProjectsToEnvironments` so shared checkouts across servers never duplicate GitHub
    /// `pullRequests.list` calls.
    ///
    /// Returns `None` when `env_id` had tracked projects and EVERY ONE of them is already covered
    /// by a higher-priority live environment (caller skips querying that server).
    pub(super) fn assigned_pr_projects_for_env(&self, env_id: Option<&str>) -> Option<Vec<String>> {
        let target_is_focused = self.is_focused_env(env_id);
        let tracked = self.tracked_pr_project_ids_in_env(env_id.unwrap_or_default());
        if self.pr_filter_env_id.is_some() || tracked.is_empty() {
            return Some(tracked);
        }
        let envs = self.ordered_live_pr_envs();
        if envs.len() < 2 {
            return Some(tracked);
        }
        let mut claimed: HashSet<String> = HashSet::new();
        for env in envs {
            let is_target = match (&env, target_is_focused) {
                (None, true) => true,
                (Some(eid), false) => Some(eid.as_str()) == env_id,
                _ => false,
            };
            let env_tracked =
                self.tracked_pr_project_ids_in_env(env.as_deref().unwrap_or_default());
            let projects = self.projects_for_env(env.as_deref());
            let mut assigned = Vec::with_capacity(env_tracked.len());
            for pid in env_tracked {
                let canonical = projects
                    .iter()
                    .find(|p| p.id == pid)
                    .and_then(Self::canonical_repo_key_for_project);
                match canonical {
                    Some(ck) => {
                        if claimed.insert(ck) && is_target {
                            assigned.push(pid);
                        }
                    }
                    None => {
                        if is_target {
                            assigned.push(pid);
                        }
                    }
                }
            }
            if is_target {
                return (!assigned.is_empty()).then_some(assigned);
            }
        }
        Some(tracked)
    }

    /// Computes `excludeProjectIds` for `issues.list` on `env_id` when viewing "All servers" so
    /// repositories already owned by a higher-priority live environment are not queried twice.
    ///
    /// Returns `None` when `env_id` had active projects and EVERY ONE of them is excluded (caller
    /// skips querying `issues.list` on that server entirely).
    pub(super) fn excluded_issue_projects_for_env(
        &self,
        env_id: Option<&str>,
    ) -> Option<Vec<String>> {
        if self.pr_filter_env_id.is_some() {
            return Some(Vec::new());
        }
        let envs = self.ordered_live_pr_envs();
        if envs.len() < 2 {
            return Some(Vec::new());
        }
        let target_is_focused = self.is_focused_env(env_id);
        let mut claimed: HashSet<String> = HashSet::new();
        for env in envs {
            let is_target = match (&env, target_is_focused) {
                (None, true) => true,
                (Some(eid), false) => Some(eid.as_str()) == env_id,
                _ => false,
            };
            let env_key = env.as_deref().unwrap_or_default();
            let mut excluded = Vec::new();
            let mut kept = 0usize;
            for p in self.projects_for_env(env.as_deref()) {
                if p.archived_at.is_none()
                    && !p.id.trim().is_empty()
                    && !self.is_umbrella_or_scratch_project_in_env(env_key, p)
                {
                    if let Some(ck) = Self::canonical_repo_key_for_project(p) {
                        if claimed.insert(ck) {
                            kept += 1;
                        } else if is_target {
                            excluded.push(p.id.clone());
                        }
                    } else {
                        kept += 1;
                    }
                }
            }
            if is_target {
                if !excluded.is_empty() && kept == 0 {
                    return None;
                }
                return Some(excluded);
            }
        }
        Some(Vec::new())
    }

    /// Dispatches a PR refresh to pooled environment `env_id`.
    /// Uses `limit: 99` on every state so upstream `GitHubPullRequestLists` uses its 3× cheaper
    /// delta-search cache, skips merged/closed when fresh (`PR_DONE_STALE_SECS`), only queries
    /// `"open"` for per-project filters, and skips repos already owned by another live server.
    pub(super) fn refresh_pooled_pull_requests_opts(
        &mut self,
        env_id: &str,
        include_done: bool,
        force_done: bool,
        respect_backoff: bool,
    ) {
        let now = Instant::now();
        if respect_backoff && self.is_pr_env_rate_limited(Some(env_id), now) {
            return;
        }
        let assigned = self.assigned_pr_projects_for_env(Some(env_id));
        let active_projs: Vec<String> = self
            .pr_filter_project_ids
            .iter()
            .filter_map(|key| {
                let (owner, pid) = self.env_for_project_filter_key(key)?;
                (owner == env_id).then_some(pid)
            })
            .collect();
        let Some(server) = self.other_servers.get_mut_pub(env_id) else {
            return;
        };
        if server.reach != Reach::Live || server.bridge.is_none() {
            return;
        }
        if assigned.is_none() && active_projs.is_empty() {
            server.live.prs_loaded_once = true;
            server.live.pr_last_refreshed_at = Some(now);
            server.live.pr_refresh_expected_batches = 0;
            server.live.pr_refresh_received_batches = 0;
            server.live.pr_refresh_error = None;
            self.pr_follow.reads_lists_for_env(Some(env_id), now);
            return;
        }
        let done_stale = server
            .live
            .pr_done_last_refreshed_at
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(super::panels::PR_DONE_STALE_SECS));
        let fetch_done = force_done || (include_done && done_stale);
        let global_states: &[&str] = if fetch_done {
            &["open", "merged", "closed"]
        } else {
            &["open"]
        };
        let single_matches_tracked = match assigned.as_deref() {
            Some([only]) => active_projs.len() == 1 && active_projs[0] == *only,
            _ => false,
        };
        let run_global = assigned.is_some() && !single_matches_tracked;
        let per_proj_states: &[&str] = if run_global {
            &["open"]
        } else {
            global_states
        };
        let global_batches = if run_global { global_states.len() } else { 0 };
        server.live.pr_refresh_epoch = server.live.pr_refresh_epoch.saturating_add(1);
        let pr_epoch = server.live.pr_refresh_epoch;
        server.live.pr_refresh_expected_batches =
            global_batches + active_projs.len() * per_proj_states.len();
        server.live.pr_refresh_received_batches = 0;
        server.live.pr_refresh_seen_keys.clear();
        server.live.pr_refresh_error = None;
        server.live.pr_refresh_includes_done = fetch_done;
        server.live.pr_refresh_incomplete = false;
        server.live.pr_refresh_errored_projects.clear();
        server.live.pr_refresh_covered_projects = {
            let mut covered = assigned.clone().unwrap_or_default();
            for pid in &active_projs {
                if !covered.iter().any(|existing| existing == pid) {
                    covered.push(pid.clone());
                }
            }
            covered
        };
        server.live.prs_loaded_once = true;
        server.live.pr_last_refreshed_at = Some(now);
        if fetch_done {
            server.live.pr_done_last_refreshed_at = Some(now);
        }
        if let Some(bridge) = server.bridge.as_ref() {
            if run_global && let Some(tracked_ids) = assigned {
                for &state in global_states {
                    bridge.send(ClientCommand::LoadPullRequests {
                        state: state.to_owned(),
                        project_id: None,
                        project_ids: tracked_ids.clone(),
                        limit: 99,
                        cursors: HashMap::new(),
                        page: 0,
                        merge: true,
                        refresh_epoch: pr_epoch,
                    });
                }
            }
            for pid in active_projs {
                for &state in per_proj_states {
                    bridge.send(ClientCommand::LoadPullRequests {
                        state: state.to_owned(),
                        project_id: Some(pid.clone()),
                        project_ids: Vec::new(),
                        limit: 99,
                        cursors: HashMap::new(),
                        page: 0,
                        merge: true,
                        refresh_epoch: pr_epoch,
                    });
                }
            }
        }
        self.pr_follow.reads_lists_for_env(Some(env_id), now);
    }

    /// Dispatches an issues refresh to pooled environment `env_id` (skipping repositories already
    /// owned by a higher-priority live environment when viewing "All servers").
    pub(super) fn refresh_pooled_issues(&mut self, env_id: &str) {
        let now = Instant::now();
        let active_projs: Vec<String> = self
            .pr_filter_project_ids
            .iter()
            .filter_map(|key| {
                let (owner, pid) = self.env_for_project_filter_key(key)?;
                (owner == env_id).then_some(pid)
            })
            .collect();
        let project_id = if active_projs.len() == 1 {
            active_projs.into_iter().next()
        } else {
            None
        };
        let exclude_project_ids = if project_id.is_some() {
            Some(Vec::new())
        } else {
            self.excluded_issue_projects_for_env(Some(env_id))
        };
        let state = self.pr_filter_state.clone();
        let Some(server) = self.other_servers.get_mut_pub(env_id) else {
            return;
        };
        if server.reach != Reach::Live || server.bridge.is_none() {
            return;
        }
        let Some(exclude_project_ids) = exclude_project_ids else {
            server.live.issues_loaded_once = true;
            server.live.issue_last_refreshed_at = Some(now);
            server.live.issue_refresh_error = None;
            return;
        };
        server.live.issue_refresh_epoch = server.live.issue_refresh_epoch.saturating_add(1);
        server.live.issue_refresh_error = None;
        server.live.issues_loaded_once = true;
        server.live.issue_last_refreshed_at = Some(now);
        let epoch = server.live.issue_refresh_epoch;
        if let Some(bridge) = server.bridge.as_ref() {
            bridge.send(ClientCommand::LoadIssues {
                state,
                project_id,
                exclude_project_ids,
                limit: 99,
                merge: true,
                refresh_epoch: epoch,
            });
        }
    }

    /// Quietly fetches PRs (and warms unloaded issues on the PRs & Issues tab) when a pooled
    /// environment receives its project shell while the Pull Requests & Issues page or Hub is open.
    pub(super) fn prime_pooled_prs_and_issues(&mut self, env_id: &str) {
        if !matches!(
            self.active_tab,
            WorkspaceTab::PullRequests | WorkspaceTab::Master
        ) {
            return;
        }
        let now = Instant::now();
        let pr_fresh = self.other_servers.get(env_id).is_some_and(|o| {
            o.live.prs_loaded_once
                && o.live
                    .pr_last_refreshed_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        });
        if self.active_tab == WorkspaceTab::Master {
            if !pr_fresh {
                self.refresh_pooled_pull_requests_opts(env_id, false, false, true);
            }
            return;
        }
        if self.pr_issues_subtab == 0 && !pr_fresh {
            self.refresh_pooled_pull_requests_opts(env_id, true, false, true);
        }
        let issue_loaded_once = self
            .other_servers
            .get(env_id)
            .is_some_and(|o| o.live.issues_loaded_once);
        let issue_fresh = self.other_servers.get(env_id).is_some_and(|o| {
            o.live.issues_loaded_once
                && o.live.issue_last_refreshed_at.is_some_and(|t| {
                    t.elapsed() < Duration::from_secs(super::panels::ISSUE_VIEW_STALE_SECS)
                })
        });
        if (self.pr_issues_subtab == 1 && !issue_fresh || !issue_loaded_once)
            && !self.is_issue_env_rate_limited(Some(env_id), now)
        {
            self.refresh_pooled_issues(env_id);
        }
    }

    /// Opens a pull request entry owned by `env_id` (`None` = focused).
    pub fn open_pull_request_entry_in_env(
        &mut self,
        env_id: Option<String>,
        entry: &PullRequestEntry,
    ) {
        self.open_thread_pr_in_env(None, env_id, make_resolved_pr_link(entry));
    }

    /// Hover-intent prefetch for a pull request entry owned by `env_id` (`None` = focused).
    pub fn prefetch_pull_request_entry_in_env(
        &mut self,
        env_id: Option<String>,
        entry: &PullRequestEntry,
    ) {
        let norm_env = self.normalize_env_id(env_id.as_deref());
        let env_ref = norm_env.as_deref();
        if !self.env_is_live(env_ref) || self.is_pr_env_rate_limited(env_ref, Instant::now()) {
            return;
        }
        let already_cached = self
            .pr_view(&entry.key())
            .is_some_and(|v| self.same_view_env(v.environment_id.as_deref(), env_ref));
        if !already_cached {
            self.load_pull_request_entry_in_env(norm_env, entry, false);
        }
    }

    pub(crate) fn same_view_env(&self, a: Option<&str>, b: Option<&str>) -> bool {
        let af = self.is_focused_env(a);
        let bf = self.is_focused_env(b);
        if af && bf {
            true
        } else if af || bf {
            false
        } else {
            a == b
        }
    }

    /// Resolves the live data sources and authoritative state/draft flags for a focused-environment
    /// thread PR so bucketing (`resolved_live_thread_pr`) and visual badges (`pr_health_visual`)
    /// always agree and never let a stale cached view or list entry regress a merged PR.
    pub(crate) fn resolve_live_thread_pr_sources<'a>(
        &'a self,
        thread: Option<&'a ThreadShell>,
        pr: &'a ResolvedThreadPr,
    ) -> LiveThreadPrSources<'a> {
        self.resolve_live_thread_pr_sources_in_env(None, thread, pr)
    }

    /// Environment-aware version of `resolve_live_thread_pr_sources` supporting both the focused
    /// server (`None` or focused ID) and pooled `OtherServer` environments, with cross-environment
    /// fallback for shared repositories and merged PR views.
    pub(crate) fn resolve_live_thread_pr_sources_in_env<'a>(
        &'a self,
        env_id: Option<&str>,
        thread: Option<&'a ThreadShell>,
        pr: &'a ResolvedThreadPr,
    ) -> LiveThreadPrSources<'a> {
        let want_focused = self.is_focused_env(env_id);
        let key = pr.key();
        let matches_pr_view = |v: &OpenPullRequestView| {
            v.key.eq_ignore_ascii_case(&key)
                || (v.number == pr.number
                    && !pr.repository.is_empty()
                    && v.repository.eq_ignore_ascii_case(&pr.repository)
                    && match (v.host.as_deref(), pr.host.as_deref()) {
                        (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => {
                            a.eq_ignore_ascii_case(b)
                        }
                        _ => true,
                    })
        };
        let matches_env_view = |v: &OpenPullRequestView| {
            matches_pr_view(v)
                && if want_focused {
                    self.is_focused_env(v.environment_id.as_deref())
                } else {
                    !self.is_focused_env(v.environment_id.as_deref())
                        && v.environment_id.as_deref() == env_id
                }
        };

        let env_view = if want_focused {
            if self.active_pr_view.is_some() || !self.cached_pr_views.is_empty() {
                self.active_pr_view
                    .as_ref()
                    .filter(|v| matches_env_view(v))
                    .or_else(|| {
                        self.cached_pr_views
                            .get(&key)
                            .filter(|v| matches_env_view(v))
                            .or_else(|| self.cached_pr_views.values().find(|v| matches_env_view(v)))
                    })
            } else {
                None
            }
        } else {
            self.active_pr_view
                .as_ref()
                .filter(|v| matches_env_view(v))
                .or_else(|| {
                    self.cached_pr_views
                        .get(&key)
                        .filter(|v| matches_env_view(v))
                        .or_else(|| self.cached_pr_views.values().find(|v| matches_env_view(v)))
                })
                .or_else(|| {
                    env_id
                        .and_then(|eid| self.other_servers.get(eid))
                        .and_then(|o| {
                            o.live
                                .active_pr_view
                                .as_ref()
                                .filter(|v| matches_pr_view(v))
                                .or_else(|| {
                                    o.live
                                        .cached_pr_views
                                        .get(&key)
                                        .filter(|v| matches_pr_view(v))
                                        .or_else(|| {
                                            o.live
                                                .cached_pr_views
                                                .values()
                                                .find(|v| matches_pr_view(v))
                                        })
                                })
                        })
                })
        };
        let view = env_view.or_else(|| {
            self.active_pr_view
                .as_ref()
                .filter(|v| matches_pr_view(v))
                .or_else(|| self.cached_pr_views.values().find(|v| matches_pr_view(v)))
                .or_else(|| {
                    self.other_servers.list().iter().find_map(|o| {
                        o.live
                            .active_pr_view
                            .as_ref()
                            .filter(|v| matches_pr_view(v))
                            .or_else(|| {
                                o.live
                                    .cached_pr_views
                                    .values()
                                    .find(|v| matches_pr_view(v))
                            })
                    })
                })
        });
        let detail = view.and_then(|v| v.detail.as_ref());
        let view_fallback_state = view
            .and_then(|v| v.fallback_state.as_deref())
            .filter(|st| !st.is_empty());
        let view_invalidated = view.is_some_and(|v| v.invalidated);
        let entry = if want_focused {
            self.pr_entry_for(&pr.repository, &pr.project_id, pr.number)
                .or_else(|| {
                    (!pr.repository.is_empty()).then(|| {
                        self.live_pr_entry(
                            &self.environment.environment_id,
                            &pr.repository,
                            pr.number,
                        )
                    })?
                })
        } else {
            let eid = env_id.unwrap_or(&self.environment.environment_id);
            (!pr.repository.is_empty())
                .then(|| self.live_pr_entry(eid, &pr.repository, pr.number))
                .flatten()
        };
        let link_snap = thread
            .into_iter()
            .flat_map(|t| t.pull_requests.iter())
            .find(|l| {
                l.number == pr.number
                    && (pr.repository.is_empty()
                        || l.repository.is_empty()
                        || l.repository.eq_ignore_ascii_case(&pr.repository))
            })
            .and_then(|l| l.snapshot.as_deref());

        let snap_state = link_snap
            .and_then(|sn| sn.state.as_deref())
            .filter(|st| !st.is_empty())
            .or_else(|| pr.state.as_deref().filter(|st| !st.is_empty()));
        let is_merged = |st: Option<&str>| st.is_some_and(|s| s.eq_ignore_ascii_case("merged"));
        let any_merged = is_merged(detail.map(|d| d.state.as_str()))
            || is_merged(view_fallback_state)
            || is_merged(entry.map(|e| e.state.as_str()))
            || is_merged(snap_state)
            || (!pr.repository.is_empty()
                && self.is_pr_known_merged_globally(&pr.repository, pr.number));

        if any_merged {
            return LiveThreadPrSources {
                detail: detail.filter(|d| d.state.eq_ignore_ascii_case("merged")),
                entry: entry.filter(|e| e.state.eq_ignore_ascii_case("merged")),
                link_snap,
                prefer_entry: false,
                state: Some("merged"),
                is_draft: false,
            };
        }

        let prefer_entry = match (detail, entry) {
            (Some(d), Some(e)) => {
                super::events::is_stale_pr_update(&e.state, &e.updated_at, &d.state, &d.updated_at)
                    || (view_invalidated
                        && !super::events::is_stale_pr_update(
                            &d.state,
                            &d.updated_at,
                            &e.state,
                            &e.updated_at,
                        ))
            }
            _ => false,
        };
        let detail_state = detail
            .map(|d| d.state.as_str())
            .filter(|st| !st.is_empty())
            .or(view_fallback_state);
        let entry_state = entry.map(|e| e.state.as_str()).filter(|st| !st.is_empty());
        let state = if prefer_entry {
            entry_state.or(detail_state).or(snap_state)
        } else {
            detail_state.or(entry_state).or(snap_state)
        };
        let is_draft = if prefer_entry {
            entry
                .map(|e| e.is_draft)
                .or_else(|| detail.map(|d| d.is_draft))
        } else {
            detail
                .map(|d| d.is_draft)
                .or_else(|| entry.map(|e| e.is_draft))
        }
        .or_else(|| link_snap.and_then(|sn| sn.is_draft))
        .unwrap_or(pr.is_draft);

        LiveThreadPrSources {
            detail,
            entry,
            link_snap,
            prefer_entry,
            state,
            is_draft,
        }
    }

    /// Resolves a thread's linked PR against the freshest live state available in memory
    /// (`active_pr_view` / `cached_pr_views` -> `pull_requests` list -> thread link snapshot -> `pr`),
    /// so bucketing, sorting, badges, and tooltips never stay stuck on stale DB snapshots.
    pub(crate) fn resolved_live_thread_pr(
        &self,
        thread: Option<&ThreadShell>,
        pr: &ResolvedThreadPr,
    ) -> ResolvedThreadPr {
        self.resolved_live_thread_pr_in_env(None, thread, pr)
    }

    pub(crate) fn resolved_live_thread_pr_in_env(
        &self,
        env_id: Option<&str>,
        thread: Option<&ThreadShell>,
        pr: &ResolvedThreadPr,
    ) -> ResolvedThreadPr {
        let mut out = pr.clone();
        let src = self.resolve_live_thread_pr_sources_in_env(env_id, thread, pr);
        if let Some(st) = src.state {
            out.state = Some(st.to_owned());
        }
        out.is_draft = src.is_draft;
        let target_env = env_id.unwrap_or(&self.environment.environment_id);
        let is_done = out.state.as_deref().is_some_and(|st| {
            st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed")
        });
        if !is_done
            && !out.repository.is_empty()
            && self.is_pr_known_closed_or_merged(target_env, thread, &out.repository, out.number)
        {
            let next_state = if self.is_pr_known_merged_globally(&out.repository, out.number) {
                "merged"
            } else {
                "closed"
            };
            out.state = Some(next_state.to_owned());
            out.is_draft = false;
        }

        let detail_title = src
            .detail
            .map(|d| d.title.as_str())
            .filter(|t| !t.trim().is_empty());
        let entry_title = src
            .entry
            .map(|e| e.title.as_str())
            .filter(|t| !t.trim().is_empty());
        let title = if src.prefer_entry {
            entry_title.or(detail_title)
        } else {
            detail_title.or(entry_title)
        }
        .or_else(|| {
            src.link_snap
                .and_then(|sn| sn.title.as_deref())
                .filter(|t| !t.trim().is_empty())
        });
        if let Some(t) = title {
            out.title = Some(t.to_owned());
        }

        let detail_checks = src.detail.and_then(|d| PullRequestCheck::overall(&d.checks));
        let entry_checks = src.entry.and_then(|e| e.checks_state.as_deref());
        if let Some(checks) = if src.prefer_entry {
            entry_checks.or(detail_checks)
        } else {
            detail_checks.or(entry_checks)
        }
        .or_else(|| src.link_snap.and_then(|sn| sn.checks_state.as_deref()))
        {
            out.checks_state = Some(checks.to_owned());
        }

        let detail_review = src.detail.and_then(|d| d.review_decision.as_deref());
        let entry_review = src.entry.and_then(|e| e.review_decision.as_deref());
        if let Some(review) = if src.prefer_entry {
            entry_review.or(detail_review)
        } else {
            detail_review.or(entry_review)
        }
        .or_else(|| src.link_snap.and_then(|sn| sn.review_decision.as_deref()))
        {
            out.review_decision = Some(review.to_owned());
        }

        let detail_mergeability = src
            .detail
            .and_then(|d| {
                pr_mergeability_is_known(Some(&d.mergeability))
                    .then_some(d.mergeability.as_str())
                    .or_else(|| {
                        d.merge_state_status
                            .as_deref()
                            .filter(|s| pr_mergeability_is_known(Some(s)))
                    })
            });
        let entry_mergeability = src
            .entry
            .map(|e| e.mergeability.as_str())
            .filter(|m| pr_mergeability_is_known(Some(m)));
        let snap_mergeability = src
            .link_snap
            .and_then(|sn| sn.mergeability.as_deref())
            .filter(|m| pr_mergeability_is_known(Some(m)));
        if let Some(mergeability) = if src.prefer_entry {
            entry_mergeability.or(detail_mergeability)
        } else {
            detail_mergeability.or(entry_mergeability)
        }
        .or(snap_mergeability)
        {
            out.mergeability = Some(mergeability.to_owned());
        }

        let detail_rebase = src.detail.and_then(|d| {
            d.rebase_required.or_else(|| {
                d.base_comparison
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case("behind"))
                    .then_some(true)
            })
        });
        let entry_rebase = src.entry.and_then(|e| e.rebase_required);
        if let Some(rebase) = if src.prefer_entry {
            entry_rebase.or(detail_rebase)
        } else {
            detail_rebase.or(entry_rebase)
        }
        .or_else(|| src.link_snap.and_then(|sn| sn.rebase_required))
        {
            out.rebase_required = Some(rebase);
        }
        out
    }

    /// Computes a thread's sidebar PR badge reconciled against live PR lists, cached PR views,
    /// and completed open-PR refresh absence tracking so merged/closed PRs never stay stuck green.
    pub(crate) fn resolved_thread_pr_badge(
        &self,
        env_id: Option<&str>,
        thread: &ThreadShell,
    ) -> Option<ThreadPrBadge> {
        let mut badge = thread.pr_badge()?;
        let prs = thread.active_pull_requests();
        if prs.is_empty() {
            return Some(badge);
        }
        let target_env = env_id.unwrap_or(&self.environment.environment_id);
        let state_rank = |state: Option<&str>, is_draft: bool| -> u8 {
            if state.is_some_and(|s| s.eq_ignore_ascii_case("merged")) {
                2
            } else if state.is_some_and(|s| s.eq_ignore_ascii_case("closed")) {
                1
            } else if is_draft {
                3
            } else {
                4
            }
        };
        let rank_name = |rank: u8| -> &'static str {
            match rank {
                4 => "open",
                3 => "draft",
                2 => "merged",
                _ => "closed",
            }
        };
        let mut best_rank: u8 = 0;
        let mut primary_resolved: Option<ResolvedThreadPr> = None;
        for raw in &prs {
            let mut live = self.resolved_live_thread_pr_in_env(env_id, Some(thread), raw);
            let is_done = live.state.as_deref().is_some_and(|st| {
                st.eq_ignore_ascii_case("merged") || st.eq_ignore_ascii_case("closed")
            });
            if !is_done
                && !live.repository.is_empty()
                && self.is_pr_known_closed_or_merged(target_env, Some(thread), &live.repository, live.number)
            {
                let next_state = if self.is_pr_known_merged_globally(&live.repository, live.number) {
                    "merged"
                } else {
                    "closed"
                };
                live.state = Some(next_state.to_owned());
                live.is_draft = false;
            }
            best_rank = best_rank.max(state_rank(live.state.as_deref(), live.is_draft));
            if primary_resolved.is_none() {
                primary_resolved = Some(live);
            }
        }
        if best_rank > 0 {
            badge.state = rank_name(best_rank).to_owned();
        }
        if let Some(primary) = primary_resolved {
            badge.primary = primary;
        }
        Some(badge)
    }

    /// Focuses `env_id` before launching/opening a thread from a pooled PR or Issue.
    /// When `stay_on_prs` is true (background `⌘`-click), preserves the active PR/Issue detail view
    /// on the Pull Requests & Issues page so the user stays right where they were.
    pub(crate) fn ensure_pr_env_focused_for_thread_action(
        &mut self,
        env_id: Option<&str>,
        target_thread_id: Option<String>,
        stay_on_prs: bool,
    ) -> bool {
        let Some(eid) = env_id.filter(|id| !id.is_empty()) else {
            return true;
        };
        if self.is_focused_env(Some(eid)) {
            if let Some(tid) = target_thread_id {
                self.select_thread(tid);
            }
            return true;
        }
        let saved_pr_view = stay_on_prs.then(|| self.active_pr_view.take()).flatten();
        let saved_pr_page_key = stay_on_prs.then(|| self.pr_page_key.clone()).flatten();
        let saved_pr_detail_open = self.pr_page_detail_open;
        let saved_issue_view = stay_on_prs.then(|| self.issue_view.take()).flatten();
        let saved_issue_details = if stay_on_prs {
            saved_issue_view
                .as_ref()
                .and_then(|v| self.issue_details.remove(&v.key).map(|d| (v.key.clone(), d)))
        } else {
            None
        };

        let prev_focused = self.environment.environment_id.clone();
        let ok = self.focus_environment(eid, target_thread_id);
        if stay_on_prs {
            if let Some(mut view) = saved_pr_view {
                if ok {
                    if view.environment_id.is_none()
                        && !prev_focused.is_empty()
                        && prev_focused != self.environment.environment_id
                    {
                        view.environment_id = Some(prev_focused.clone());
                    } else if view.environment_id.as_deref()
                        == Some(self.environment.environment_id.as_str())
                    {
                        view.environment_id = None;
                    }
                }
                self.active_pr_view = Some(view);
            }
            if let Some(key) = saved_pr_page_key {
                self.pr_page_key = Some(key);
            }
            self.pr_page_detail_open = saved_pr_detail_open;
            if let Some(view) = saved_issue_view {
                self.issue_view = Some(view);
            }
            if let Some((k, d)) = saved_issue_details {
                self.issue_details.insert(k, d);
            }
        }
        ok
    }
}

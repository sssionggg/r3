#![forbid(unsafe_code)]

//! Which project of a server a pull request or an issue belongs to.
//!
//! A server may file pull requests under a project that isn't theirs: the scratch folder, a home
//! folder that other projects are in, or a folder with several repositories. r3 doesn't show those
//! "catch-all" projects, and goes by the repository instead. What is sent to the server keeps the
//! project id that the server gave.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use super::AppState;
use crate::protocol::{IssueEntry, ProjectShell, PullRequestEntry, single_line_title};

/// How many projects the server lists pull requests of at once (`PULL_REQUEST_LIST_PROJECT_LIMIT`).
const LISTED_PROJECTS: usize = 100;

/// Lookup tables of one server, so that drawing the page doesn't go through all of its pull
/// requests again for each of them.
pub(crate) struct PrProjectIndex {
    catch_all_ids: HashSet<String>,
    /// The titles of the other projects that aren't archived, by id.
    active_projects: HashMap<String, String>,
    /// Ids and titles of active projects, by the repositories (in lowercase) of their pull requests.
    repo_to_project: HashMap<String, (String, String)>,
    /// The same by title in lowercase, which often is the name of the repository.
    title_to_project: HashMap<String, (String, String)>,
}

/// Keeps the [`PrProjectIndex`]es as they are while a page is drawn.
pub struct PrProjectIndexPin<'a> {
    app: &'a AppState,
    prev: bool,
}

impl Drop for PrProjectIndexPin<'_> {
    fn drop(&mut self) {
        self.app.pr_project_index_pinned.set(self.prev);
    }
}

/// `repo` of `owner/repo`.
fn short_repo_name(repo: &str) -> &str {
    let repo = repo.trim();
    repo.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(repo)
}

/// Whether `project` is the server's scratch folder.
pub(super) fn is_scratch_root(scratch_root: Option<&str>, project: &ProjectShell) -> bool {
    scratch_root.is_some_and(|root| {
        let root = root.trim_end_matches(['/', '\\']);
        !root.is_empty() && root == project.workspace_root.trim_end_matches(['/', '\\'])
    })
}

/// Whether `project` is the scratch folder, or one that other projects are in (`/Users/demo` with
/// `/Users/demo/r3` in it), rather than a repository.
fn is_umbrella_or_scratch(
    project: &ProjectShell,
    projects: &[ProjectShell],
    scratch_root: Option<&str>,
) -> bool {
    if is_scratch_root(scratch_root, project) {
        return true;
    }
    let root = project.workspace_root.trim_end_matches(['/', '\\']);
    !root.is_empty()
        && projects.iter().any(|other| {
            other.id != project.id
                && other.workspace_root.starts_with(root)
                && matches!(other.workspace_root.as_bytes().get(root.len()), Some(b'/' | b'\\'))
        })
}

impl PrProjectIndex {
    fn build(
        projects: &[ProjectShell],
        prs: &[PullRequestEntry],
        scratch_root: Option<&str>,
    ) -> Self {
        let mut catch_all_ids: HashSet<String> = projects
            .iter()
            .filter(|p| is_umbrella_or_scratch(p, projects, scratch_root))
            .map(|p| p.id.trim().to_owned())
            .collect();
        let filed = || {
            prs.iter()
                .map(|pr| (pr.project_id.trim(), pr.repository.trim()))
                .filter(|(pid, repo)| !pid.is_empty() && !repo.is_empty())
        };
        let mut first_repo_by_pid: HashMap<&str, &str> = HashMap::new();
        for (pid, repo) in filed() {
            // Without the owner, so that forks of one repository (`t3tools/t3code` and
            // `pingdotgg/t3code`) don't make their project a catch-all one.
            let short = short_repo_name(repo);
            if !first_repo_by_pid.entry(pid).or_insert(short).eq_ignore_ascii_case(short) {
                catch_all_ids.insert(pid.to_owned());
            }
        }
        let mut active_projects = HashMap::new();
        let mut title_to_project = HashMap::new();
        for p in projects {
            let pid = p.id.trim();
            if p.archived_at.is_some() || pid.is_empty() || catch_all_ids.contains(pid) {
                continue;
            }
            let title = single_line_title(&p.title);
            active_projects.insert(pid.to_owned(), title.clone());
            title_to_project
                .entry(p.title.trim().to_ascii_lowercase())
                .or_insert_with(|| (p.id.clone(), title));
        }
        let mut repo_to_project = HashMap::new();
        for p in projects {
            let pid = p.id.trim();
            if p.archived_at.is_some() || pid.is_empty() || catch_all_ids.contains(pid) {
                continue;
            }
            if let Some(title) = active_projects.get(pid)
                && let Some(repo) = AppState::canonical_repo_name_for_project(p)
            {
                repo_to_project
                    .entry(repo)
                    .or_insert_with(|| (pid.to_owned(), title.clone()));
            }
        }
        for (pid, repo) in filed() {
            if let Some(title) = active_projects.get(pid) {
                repo_to_project
                    .entry(repo.to_ascii_lowercase())
                    .or_insert_with(|| (pid.to_owned(), title.clone()));
            }
        }
        Self { catch_all_ids, active_projects, repo_to_project, title_to_project }
    }

    fn resolve(&self, pr: &PullRequestEntry) -> (String, String, bool) {
        let pid = pr.project_id.trim();
        if let Some(title) = self.active_projects.get(pid) {
            return (pid.to_owned(), title.clone(), true);
        }
        let repo = pr.repository.trim();
        if !repo.is_empty() {
            let short = short_repo_name(repo);
            let project = self
                .repo_to_project
                .get(&repo.to_ascii_lowercase())
                .or_else(|| self.title_to_project.get(&short.to_ascii_lowercase()));
            return match project {
                Some((id, title)) => (id.clone(), title.clone(), true),
                None => (format!("repo:{repo}"), short.to_owned(), false),
            };
        }
        if !pr.project_title.trim().is_empty() && !pid.is_empty() && !self.catch_all_ids.contains(pid)
        {
            let label = single_line_title(&pr.project_title);
            return (format!("repo:{label}"), label, false);
        }
        ("repo:other".to_owned(), "Other".to_owned(), false)
    }
}

/// `env_id` is the server that has the project. An empty one means the server that is open.
impl AppState {
    /// Keeps the lookup tables as they are until what this returns is dropped. Without it, each
    /// lookup checks first whether the projects or pull requests changed.
    pub fn pin_pr_project_index(&self) -> PrProjectIndexPin<'_> {
        self.pr_project_indexes
            .borrow_mut()
            .retain(|env, (fingerprint, _)| *fingerprint == self.pr_project_fingerprint(env));
        PrProjectIndexPin { app: self, prev: self.pr_project_index_pinned.replace(true) }
    }

    fn pr_project_fingerprint(&self, env_id: &str) -> u64 {
        let projects = self.projects_for_env(Some(env_id));
        let prs = self.pull_requests_for_env(Some(env_id));
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.scratch_root_for_env(Some(env_id)).hash(&mut h);
        projects.len().hash(&mut h);
        for p in projects {
            (
                &p.id,
                &p.title,
                &p.workspace_root,
                p.archived_at.is_some(),
                p.repository_identity
                    .as_deref()
                    .map(|id| id.canonical_key.as_str()),
            )
                .hash(&mut h);
        }
        prs.len().hash(&mut h);
        for pr in prs {
            (&pr.project_id, &pr.repository).hash(&mut h);
        }
        h.finish()
    }

    fn with_pr_project_index<R>(&self, env_id: &str, f: impl FnOnce(&PrProjectIndex) -> R) -> R {
        let env_id = if self.is_focused_env(Some(env_id)) { "" } else { env_id };
        let mut indexes = self.pr_project_indexes.borrow_mut();
        let is_pinned = self.pr_project_index_pinned.get() && indexes.contains_key(env_id);
        if !is_pinned {
            let fingerprint = self.pr_project_fingerprint(env_id);
            if indexes.get(env_id).is_none_or(|(cached, _)| *cached != fingerprint) {
                let index = PrProjectIndex::build(
                    self.projects_for_env(Some(env_id)),
                    self.pull_requests_for_env(Some(env_id)),
                    self.scratch_root_for_env(Some(env_id)),
                );
                indexes.insert(env_id.to_owned(), (fingerprint, index));
            }
        }
        f(&indexes[env_id].1)
    }

    pub fn is_umbrella_or_scratch_project_in_env(
        &self,
        env_id: &str,
        project: &ProjectShell,
    ) -> bool {
        is_umbrella_or_scratch(
            project,
            self.projects_for_env(Some(env_id)),
            self.scratch_root_for_env(Some(env_id)),
        )
    }

    /// Whether the project stands for pull requests of unrelated repositories.
    pub fn is_pr_catch_all_project_id_in_env(&self, env_id: &str, project_id: &str) -> bool {
        let pid = project_id.trim();
        pid.is_empty() || self.with_pr_project_index(env_id, |idx| idx.catch_all_ids.contains(pid))
    }

    /// Whether there is a project to ask for pull requests of: one that isn't archived nor a
    /// catch-all.
    pub fn has_tracked_pr_projects_in_env(&self, env_id: &str) -> bool {
        self.with_pr_project_index(env_id, |idx| !idx.active_projects.is_empty())
    }

    /// The projects to ask for pull requests of, which leaves out archived ones and catch-alls.
    pub fn tracked_pr_project_ids_in_env(&self, env_id: &str) -> Vec<String> {
        self.with_pr_project_index(env_id, |idx| {
            self.projects_for_env(Some(env_id))
                .iter()
                .filter(|p| p.archived_at.is_none() && idx.active_projects.contains_key(p.id.trim()))
                .map(|p| p.id.clone())
                .take(LISTED_PROJECTS)
                .collect()
        })
    }

    /// The key to group and filter a pull request by, what to call it, and whether that is a
    /// project of the server.
    pub fn resolved_pr_project_in_env(
        &self,
        env_id: &str,
        pr: &PullRequestEntry,
    ) -> (String, String, bool) {
        self.with_pr_project_index(env_id, |idx| idx.resolve(pr))
    }

    /// Resolves a tracked, non-catch-all project id for `repository` (`"owner/repo"`) on `env_id`,
    /// using canonical repository identity, previously seen PRs, or matching project title.
    pub(crate) fn project_id_for_repo_in_env(
        &self,
        env_id: &str,
        repository: &str,
    ) -> Option<String> {
        let repo = repository.trim();
        if repo.is_empty() {
            return None;
        }
        let probe = PullRequestEntry {
            repository: repo.to_owned(),
            ..PullRequestEntry::default()
        };
        let (pid, _, tracked) = self.resolved_pr_project_in_env(env_id, &probe);
        tracked.then_some(pid)
    }

    /// The key to group and filter an issue by, and what to call it.
    pub fn resolved_issue_project_in_env(
        &self,
        env_id: &str,
        issue: &IssueEntry,
    ) -> (String, String) {
        let pid = issue.project_id.trim();
        let project = self.project_for_in_env(Some(env_id), pid);
        if !pid.is_empty()
            && !project.is_some_and(|p| self.is_umbrella_or_scratch_project_in_env(env_id, p))
        {
            let label = project
                .map(|p| single_line_title(&p.title))
                .filter(|t| !t.is_empty())
                .or_else(|| {
                    (!issue.project_title.trim().is_empty())
                        .then(|| single_line_title(&issue.project_title))
                })
                .unwrap_or_else(|| issue.scope.clone());
            return (pid.to_owned(), label);
        }
        let scope = issue.scope.trim();
        let label = match short_repo_name(scope) {
            "" => "Other",
            label => label,
        };
        (format!("repo:{scope}"), label.to_owned())
    }
}

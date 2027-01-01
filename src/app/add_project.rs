#![forbid(unsafe_code)]

//! Electron-parity "Add project" flow:
//! - Sources picker (`New project`, `Local folder`, `Git URL`, `GitHub` / `GitLab` repositories)
//! - `New project` (folder slug preview under `newProjectsRoot` + optional private remote publish)
//! - `Local folder` host directory browser via `filesystem.browse` (`..`, live filter, `Add` / `Create & Add`)
//! - Remote clone (`Git URL` or provider lookup via `sourceControl.lookupRepository` -> destination browser -> `projectClone.start`)

use std::collections::HashMap;

use rune::{Key, KeyEvent, TextEdit, Tx};
use uuid::Uuid;

use super::{ActiveModal, AppState};
use crate::client::ClientCommand;
use crate::protocol::{
    FilesystemBrowseEntry, FilesystemBrowseErrorInfo, ProjectShell, SourceControlDiscoveryResult,
    SourceControlProviderDiscoveryItem, SourceControlRepositoryInfo, now_iso8601_utc,
};

pub const ADD_PROJECT_INPUT_KEY: &str = "add-project-input";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AddProjectStep {
    #[default]
    Sources,
    NewProject,
    LocalBrowse,
    CloneRepository {
        source: String,
    },
    CloneDestination {
        source: String,
        repository_input: String,
        repository: Option<SourceControlRepositoryInfo>,
        remote_url: String,
        clone_leaf: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddProjectSourceAction {
    NewProject,
    LocalFolder,
    Clone(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddProjectSourceRow {
    pub id: String,
    pub title: String,
    pub description: String,
    pub action: AddProjectSourceAction,
    pub ready: bool,
    pub setup_hint: Option<String>,
}

impl AddProjectSourceRow {
    fn ready(id: &str, title: &str, description: &str, action: AddProjectSourceAction) -> Self {
        Self {
            id: id.to_owned(),
            title: title.to_owned(),
            description: description.to_owned(),
            action,
            ready: true,
            setup_hint: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewProjectPublishTarget {
    pub kind: String,
    pub label: String,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct AddProjectState {
    pub step: AddProjectStep,
    pub input: TextEdit,
    pub selected_idx: Option<usize>,
    pub browse_dir_requested: String,
    pub browse_request_id: u64,
    pub browse_loading: bool,
    pub browse_parent_path: Option<String>,
    pub browse_entries: Vec<FilesystemBrowseEntry>,
    pub browse_error: Option<FilesystemBrowseErrorInfo>,
    pub new_project_publishes: bool,
    pub new_project_publish_kind: Option<String>,
    pub submitting: bool,
    pub submit_request_id: u64,
    pub clone_lookup_loading: bool,
    pub clone_lookup_request_id: u64,
    pub inline_error: Option<String>,
    /// Draft thread that opened the Add Project flow from its project picker, if any.
    pub for_draft_id: Option<String>,
    /// Project ID we are waiting to appear in `self.projects` so we can open a draft on it.
    pub pending_open_project_id: Option<String>,
    /// Optional draft ID captured at submit time so opening the project updates that draft.
    pub pending_open_for_draft_id: Option<String>,
}

impl AddProjectState {
    pub fn reset_for_open(&mut self, for_draft_id: Option<String>) {
        self.step = AddProjectStep::Sources;
        self.input = TextEdit::new("");
        self.input.focused = true;
        self.selected_idx = Some(0);
        self.clear_browse_state();
        self.new_project_publishes = false;
        self.new_project_publish_kind = None;
        self.submitting = false;
        self.clone_lookup_loading = false;
        self.inline_error = None;
        self.for_draft_id = for_draft_id;
    }

    fn clear_browse_state(&mut self) {
        self.browse_dir_requested.clear();
        self.browse_loading = false;
        self.browse_parent_path = None;
        self.browse_entries.clear();
        self.browse_error = None;
    }

    fn bump_id(slot: &mut u64) -> u64 {
        *slot = slot.wrapping_add(1).max(1);
        *slot
    }

    pub fn next_browse_id(&mut self) -> u64 {
        Self::bump_id(&mut self.browse_request_id)
    }

    pub fn next_submit_id(&mut self) -> u64 {
        Self::bump_id(&mut self.submit_request_id)
    }

    pub fn next_lookup_id(&mut self) -> u64 {
        Self::bump_id(&mut self.clone_lookup_request_id)
    }
}

// ── Path, slug, and clone URL helpers (matching Electron `packages/client-runtime/src/operations/projects.ts`) ──

fn is_windows_reserved_name(slug: &str) -> bool {
    matches!(slug, "con" | "prn" | "aux" | "nul")
        || matches!(
            slug.as_bytes(),
            [b'c', b'o', b'm', b'1'..=b'9'] | [b'l', b'p', b't', b'1'..=b'9']
        )
}

pub fn new_project_folder_name(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in name.chars() {
        let folded = match ch {
            'À'..='Å' | 'à'..='å' => 'a',
            'Ç' | 'ç' => 'c',
            'È'..='Ë' | 'è'..='ë' => 'e',
            'Ì'..='Ï' | 'ì'..='ï' => 'i',
            'Ñ' | 'ñ' => 'n',
            'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' => 'o',
            'Ù'..='Ü' | 'ù'..='ü' => 'u',
            'Ý' | 'ý' | 'ÿ' => 'y',
            'Ł' | 'ł' => 'l',
            'Đ' | 'đ' => 'd',
            other => other.to_ascii_lowercase(),
        };
        if folded.is_ascii_alphanumeric() {
            slug.push(folded);
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 64 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "project".to_owned()
    } else if is_windows_reserved_name(slug) {
        format!("{slug}-project")
    } else {
        slug.to_owned()
    }
}

pub fn ensure_browse_directory_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.ends_with('/') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}/")
    }
}

pub fn add_project_initial_query(base_dir: Option<&str>) -> String {
    let trimmed = base_dir.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return "~/".to_owned();
    }
    let anchored = matches!(trimmed, "~" | "." | "..")
        || trimmed.starts_with('/')
        || trimmed.starts_with("~/")
        || trimmed.starts_with("./")
        || trimmed.starts_with("../");
    if anchored {
        ensure_browse_directory_path(trimmed)
    } else {
        ensure_browse_directory_path(&format!("~/{trimmed}"))
    }
}

pub fn is_filesystem_browse_query(value: &str) -> bool {
    value.starts_with('/')
        || value.starts_with("~/")
        || value.starts_with("./")
        || value.starts_with("../")
}

pub fn get_browse_directory_path(path: &str) -> String {
    if path.ends_with('/') {
        return path.to_owned();
    }
    match path.rfind('/') {
        Some(idx) => path[..=idx].to_owned(),
        None => path.to_owned(),
    }
}

pub fn get_browse_leaf_segment(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[idx + 1..],
        None => path,
    }
}

pub fn normalize_project_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed == "/" {
        return "/".to_owned();
    }
    let stripped = trimmed.trim_end_matches('/');
    if stripped.is_empty() {
        trimmed.to_owned()
    } else {
        stripped.to_owned()
    }
}

pub fn get_browse_parent_path(path: &str) -> Option<String> {
    let norm = normalize_project_path(path);
    if norm.is_empty() || norm == "/" {
        return None;
    }
    if norm == "~" {
        return Some("~/../".to_owned());
    }
    if let Some(rest) = norm.strip_prefix("~/") {
        let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        return Some(match segs.as_slice() {
            [] => "~/../".to_owned(),
            [".."] => "~/../../".to_owned(),
            [_] => "~/".to_owned(),
            _ => format!("~/{}/", segs[..segs.len() - 1].join("/")),
        });
    }
    if let Some(rest) = norm.strip_prefix('/') {
        let segs: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
        return match segs.as_slice() {
            [] => None,
            [_] => Some("/".to_owned()),
            _ => Some(format!("/{}/", segs[..segs.len() - 1].join("/"))),
        };
    }
    norm.rfind('/').map(|idx| norm[..=idx].to_owned())
}

pub fn can_navigate_up(path: &str) -> bool {
    path.ends_with('/') && get_browse_parent_path(path).is_some()
}

pub fn append_browse_segment(current: &str, segment: &str) -> String {
    format!("{}{segment}/", get_browse_directory_path(current))
}

pub fn infer_project_title_from_path(path: &str) -> String {
    let norm = normalize_project_path(path);
    norm.rsplit('/')
        .find(|s| !s.is_empty() && *s != "~")
        .unwrap_or("Project")
        .to_owned()
}

pub fn new_project_path_preview(root: &str, name: &str) -> String {
    format!(
        "{}{}",
        ensure_browse_directory_path(root),
        new_project_folder_name(name)
    )
}

pub fn new_project_repository_name(owner: Option<&str>, workspace_root: &str) -> String {
    let folder = infer_project_title_from_path(workspace_root);
    match owner.map(str::trim).filter(|o| !o.is_empty()) {
        Some(o) => format!("{o}/{folder}"),
        None => folder,
    }
}

pub fn github_incomplete_owner_message(source: &str, input: &str) -> Option<&'static str> {
    if source != "github" {
        return None;
    }
    let prefix = input.trim().strip_suffix('/')?.trim_end_matches('/');
    let valid = !prefix.is_empty()
        && !prefix.contains('/')
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    valid.then_some("Enter the full owner/repository name.")
}

fn strip_url_query(s: &str) -> &str {
    s.split(['?', '#']).next().unwrap_or(s)
}

fn is_repo_shorthand(s: &str) -> bool {
    let Some((owner, repo)) = s.split_once('/') else {
        return false;
    };
    !owner.is_empty()
        && owner.len() <= 39
        && !repo.is_empty()
        && !repo.contains('/')
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn normalize_pasted_clone_url(input: &str) -> String {
    let trimmed = input.trim();
    if is_repo_shorthand(trimmed) {
        let suffix = if trimmed.ends_with(".git") { "" } else { ".git" };
        return format!("https://github.com/{trimmed}{suffix}");
    }
    // Strip GitHub / GitLab web page suffixes (`/tree/...`, `/blob/...`, `/pull/...`, `/issues/...`).
    if let Some(rest) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
    {
        let clean = strip_url_query(rest).trim_matches('/');
        let mut parts = clean.split('/');
        if let (Some(owner), Some(repo)) = (parts.next(), parts.next())
            && !owner.is_empty()
            && !repo.is_empty()
        {
            let repo_clean = repo.strip_suffix(".git").unwrap_or(repo);
            return format!("https://github.com/{owner}/{repo_clean}.git");
        }
    }
    trimmed.to_owned()
}

pub fn get_clone_directory_name(repo_or_url: &str) -> String {
    let without_query = strip_url_query(repo_or_url.trim());
    let path_part = without_query
        .split_once("://")
        .map_or(without_query, |(_, rest)| rest);
    let last = path_part
        .split(['/', '\\', ':'])
        .rfind(|s| !s.trim().is_empty())
        .unwrap_or("");
    let name = last.strip_suffix(".git").unwrap_or(last);
    if matches!(name, "." | "..") {
        String::new()
    } else {
        name.to_owned()
    }
}

pub fn get_clone_directory_path(
    remote_url: &str,
    ghq_layout: bool,
    repository: Option<&str>,
) -> String {
    if ghq_layout {
        let no_query = strip_url_query(remote_url.trim());
        let host_and_path = if let Some((_, rest)) = no_query.split_once("://") {
            rest.split_once('@').map_or(rest, |(_, r)| r)
        } else if let Some((_, rest)) = no_query.split_once('@') {
            rest
        } else {
            ""
        };
        let normalized = host_and_path.replace(':', "/");
        let segs: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
        if segs.len() >= 3 {
            let joined = segs.join("/");
            return joined.strip_suffix(".git").unwrap_or(&joined).to_owned();
        }
    }
    let candidate = repository
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(remote_url);
    get_clone_directory_name(candidate)
}

pub fn get_clone_destination_path(directory_path: &str, directory_name: &str) -> String {
    let name = directory_name.trim();
    if name.is_empty() {
        return directory_path.to_owned();
    }
    format!("{}{name}", ensure_browse_directory_path(directory_path))
}

pub fn get_clone_destination_browse_path(
    browse_dir: &str,
    selected_dir: &str,
    clone_leaf: &str,
) -> String {
    let selected_path = append_browse_segment(browse_dir, selected_dir);
    if !clone_leaf.is_empty() && selected_dir == clone_leaf {
        selected_path
    } else {
        get_clone_destination_path(&selected_path, clone_leaf)
    }
}

pub fn source_control_provider_label(kind: &str) -> &str {
    match kind {
        "github" => "GitHub",
        "gitlab" => "GitLab",
        "url" => "Git URL",
        other => other,
    }
}

pub fn source_control_provider_hint(kind: &str) -> &str {
    match kind {
        "github" => "owner/repo",
        "gitlab" => "group/project",
        "url" => "URL",
        _ => "owner/repo",
    }
}

fn discovered_provider<'a>(
    discovery: Option<&'a SourceControlDiscoveryResult>,
    kind: &str,
) -> Option<&'a SourceControlProviderDiscoveryItem> {
    discovery.and_then(|d| d.source_control_providers.iter().find(|p| p.kind == kind))
}

fn provider_display_label(
    provider: Option<&SourceControlProviderDiscoveryItem>,
    kind: &str,
) -> String {
    provider
        .map(|p| p.label.as_str())
        .filter(|l| !l.trim().is_empty())
        .unwrap_or_else(|| source_control_provider_label(kind))
        .to_owned()
}

fn provider_readiness(
    discovery: Option<&SourceControlDiscoveryResult>,
    kind: &str,
) -> (bool, Option<String>) {
    if kind == "url" {
        return (true, None);
    }
    let Some(provider) = discovered_provider(discovery, kind) else {
        return (
            false,
            Some("Provider status unavailable. Check Source Control settings.".to_owned()),
        );
    };
    if provider.status != "available" {
        let hint = if !provider.install_hint.trim().is_empty() {
            provider.install_hint.clone()
        } else {
            format!(
                "{} CLI is not installed on the connected server.",
                provider.label
            )
        };
        return (false, Some(hint));
    }
    if provider.auth.status == "unauthenticated" {
        let hint = provider.auth.detail.clone().unwrap_or_else(|| {
            format!(
                "{} is not authenticated on the connected server.",
                provider.label
            )
        });
        return (false, Some(hint));
    }
    (true, None)
}

fn is_provider_offered(offered: &HashMap<String, bool>, kind: &str) -> bool {
    offered.get(kind).copied().unwrap_or(kind == "github")
}

// ── AppState integration ────────────────────────────────────────────────────────────────────────────

impl AppState {
    /// Shows why a project couldn't be added, in the dialog if it is still open.
    pub(super) fn fail_adding_project(&mut self, err: String) {
        self.add_project.pending_open_project_id = None;
        self.add_project.pending_open_for_draft_id = None;
        if self.active_modal == ActiveModal::AddProject {
            self.add_project.inline_error = Some(err);
        } else {
            self.set_error_banner(err);
        }
    }

    fn is_add_project_browse_step(&self) -> bool {
        matches!(
            self.add_project.step,
            AddProjectStep::LocalBrowse | AddProjectStep::CloneDestination { .. }
        )
    }

    fn add_project_browse_has_up(&self) -> bool {
        can_navigate_up(&get_browse_directory_path(&self.add_project.input.text))
    }

    fn has_active_project_id(&self, project_id: &str) -> bool {
        self.projects
            .iter()
            .any(|p| p.id == project_id && p.archived_at.is_none())
    }

    fn set_add_project_input(&mut self, value: &str, selected_idx: Option<usize>) {
        self.add_project.input = TextEdit::new(value);
        self.add_project.input.focused = true;
        self.add_project.selected_idx = selected_idx;
        self.add_project.inline_error = None;
        self.pending_focus_key = Some(ADD_PROJECT_INPUT_KEY.to_owned());
    }

    fn set_add_project_step(
        &mut self,
        step: AddProjectStep,
        input: &str,
        selected_idx: Option<usize>,
    ) {
        self.add_project.step = step;
        self.set_add_project_input(input, selected_idx);
    }

    fn navigate_add_project_browse(&mut self, next: String) {
        self.set_add_project_input(&next, None);
        self.request_add_project_browse(&next, true);
    }

    fn track_pending_open(&mut self, project_id: &str) {
        self.add_project.pending_open_project_id = Some(project_id.to_owned());
        self.add_project.pending_open_for_draft_id = self.add_project.for_draft_id.clone();
    }

    /// Dispatches a live add-project RPC via [`Self::send_live`], opens Connect when a bridge is
    /// disconnected, or returns `false` in bridge-less demo/fixture mode for offline handling.
    fn dispatch_add_project_live(&mut self, build: impl FnOnce(&mut Self) -> ClientCommand) -> bool {
        if self.connection.is_live() {
            if self.bridge.is_some() {
                let cmd = build(self);
                self.send_live(cmd);
            }
            true
        } else if self.bridge.is_some() {
            self.open_modal(ActiveModal::Connect);
            true
        } else {
            false
        }
    }

    fn finish_demo_project(
        &mut self,
        project_id: String,
        title: String,
        workspace_root: String,
        created_at: String,
        notice: String,
    ) {
        self.projects.push(ProjectShell {
            id: project_id.clone(),
            title,
            workspace_root,
            created_at: created_at.clone(),
            updated_at: created_at,
            ..ProjectShell::default()
        });
        let for_draft = self.add_project.for_draft_id.take();
        self.active_modal = ActiveModal::None;
        self.set_notice_banner(notice);
        self.open_added_project_draft(project_id, for_draft);
    }

    pub fn open_add_project_modal(&mut self, for_draft_id: Option<String>) {
        if !self.can("orchestration:operate") {
            if self.connection.is_live() {
                self.set_notice_banner(
                    "This session is read-only. You need write access to add a project.",
                );
            } else {
                self.open_modal(ActiveModal::Connect);
            }
            return;
        }
        self.clear_active_tooltip();
        self.active_modal = ActiveModal::AddProject;
        self.model_picker_open = false;
        self.composer.focused = false;
        self.pending_focus_composer = false;
        self.pending_focus_composer_passes = 0;
        self.add_project.reset_for_open(for_draft_id);
        self.pending_focus_key = Some(ADD_PROJECT_INPUT_KEY.to_owned());

        if !self.source_control_discovery_loading
            && self.send_live(ClientCommand::DiscoverSourceControl)
        {
            self.source_control_discovery_loading = true;
        }
    }

    pub fn add_project_effective_new_root(&self) -> Option<&str> {
        if let Some(root) = self
            .new_projects_root
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return Some(root);
        }
        // In demo/offline fixture mode (no bridge), still allow trying the New project flow.
        self.bridge.is_none().then_some("~/Projects")
    }

    pub fn add_project_source_rows(&self) -> Vec<AddProjectSourceRow> {
        let mut rows = Vec::new();
        if self.add_project_effective_new_root().is_some() {
            rows.push(AddProjectSourceRow::ready(
                "new",
                "New project",
                "Start a new Git repository from a name",
                AddProjectSourceAction::NewProject,
            ));
        }
        rows.push(AddProjectSourceRow::ready(
            "local",
            "Local folder",
            "Browse a folder on disk",
            AddProjectSourceAction::LocalFolder,
        ));
        rows.push(AddProjectSourceRow::ready(
            "url",
            "Git URL",
            "Clone from a remote URL",
            AddProjectSourceAction::Clone("url".to_owned()),
        ));

        let mut provider_kinds: Vec<String> = Vec::new();
        if let Some(disc) = self.source_control_discovery.as_ref() {
            for item in &disc.source_control_providers {
                if is_provider_offered(&self.offered_source_control_providers, &item.kind)
                    && !provider_kinds.contains(&item.kind)
                {
                    provider_kinds.push(item.kind.clone());
                }
            }
        }
        for default_kind in ["github", "gitlab"] {
            if is_provider_offered(&self.offered_source_control_providers, default_kind)
                && !provider_kinds.iter().any(|k| k == default_kind)
            {
                provider_kinds.push(default_kind.to_owned());
            }
        }

        let disc = self.source_control_discovery.as_ref();
        let mut provider_rows: Vec<(bool, String, AddProjectSourceRow)> = provider_kinds
            .into_iter()
            .map(|kind| {
                let (ready, hint) = if self.bridge.is_none() && disc.is_none() {
                    (true, None)
                } else {
                    provider_readiness(disc, &kind)
                };
                let label = provider_display_label(discovered_provider(disc, &kind), &kind);
                let hint_path = source_control_provider_hint(&kind);
                let row = AddProjectSourceRow {
                    id: kind.clone(),
                    title: format!("{label} repository"),
                    description: format!("Clone {label} {hint_path}"),
                    action: AddProjectSourceAction::Clone(kind),
                    ready,
                    setup_hint: hint,
                };
                (ready, label, row)
            })
            .collect();
        provider_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        rows.extend(provider_rows.into_iter().map(|(_, _, r)| r));

        let q = self.add_project.input.text.trim().to_ascii_lowercase();
        if q.is_empty() {
            rows
        } else {
            rows.into_iter()
                .filter(|r| {
                    r.title.to_ascii_lowercase().contains(&q)
                        || r.description.to_ascii_lowercase().contains(&q)
                        || r.id.to_ascii_lowercase().contains(&q)
                })
                .collect()
        }
    }

    pub fn new_project_publish_targets(&self) -> Vec<NewProjectPublishTarget> {
        let Some(disc) = self.source_control_discovery.as_ref() else {
            return Vec::new();
        };
        disc.source_control_providers
            .iter()
            .filter(|p| {
                is_provider_offered(&self.offered_source_control_providers, &p.kind)
                    && p.status == "available"
                    && p.auth.status != "unauthenticated"
            })
            .map(|p| NewProjectPublishTarget {
                kind: p.kind.clone(),
                label: provider_display_label(Some(p), &p.kind),
                owner: p.auth.account.clone(),
            })
            .collect()
    }

    pub fn selected_new_project_publish_target(&self) -> Option<NewProjectPublishTarget> {
        let targets = self.new_project_publish_targets();
        if let Some(kind) = self.add_project.new_project_publish_kind.as_deref()
            && let Some(found) = targets.iter().find(|t| t.kind == kind)
        {
            return Some(found.clone());
        }
        targets.into_iter().next()
    }

    pub fn cycle_new_project_publish_target(&mut self) {
        let targets = self.new_project_publish_targets();
        if targets.len() <= 1 {
            return;
        }
        let cur = self
            .add_project
            .new_project_publish_kind
            .as_deref()
            .and_then(|k| targets.iter().position(|t| t.kind == k))
            .unwrap_or(0);
        let next = (cur + 1) % targets.len();
        self.add_project.new_project_publish_kind = Some(targets[next].kind.clone());
    }

    pub fn add_project_visible_browse_entries(&self) -> Vec<&FilesystemBrowseEntry> {
        let raw = get_browse_leaf_segment(&self.add_project.input.text);
        let leaf = match &self.add_project.step {
            AddProjectStep::CloneDestination { clone_leaf, .. }
                if !clone_leaf.is_empty() && raw == clone_leaf.as_str() =>
            {
                ""
            }
            _ => raw,
        };
        let leaf_lower = leaf.to_ascii_lowercase();
        self.add_project
            .browse_entries
            .iter()
            .filter(|e| leaf_lower.is_empty() || e.name.to_ascii_lowercase().contains(&leaf_lower))
            .collect()
    }

    pub fn add_project_will_create_path(&self) -> bool {
        if !self.is_add_project_browse_step()
            || self.add_project.browse_loading
            || self.add_project.selected_idx.is_some()
        {
            return false;
        }
        let raw = self.add_project.input.text.trim();
        if raw.is_empty() {
            return false;
        }
        if self
            .add_project
            .browse_error
            .as_ref()
            .is_some_and(|e| e.path_missing)
        {
            return true;
        }
        if raw.ends_with('/') {
            return self.add_project.browse_parent_path.is_none();
        }
        let leaf = get_browse_leaf_segment(raw);
        !self.add_project.browse_entries.iter().any(|e| e.name == leaf)
    }

    fn resolved_add_project_browse_path(&self) -> String {
        let raw = self.add_project.input.text.trim();
        if raw.ends_with('/') {
            return self
                .add_project
                .browse_parent_path
                .clone()
                .unwrap_or_else(|| normalize_project_path(raw));
        }
        let leaf = get_browse_leaf_segment(raw);
        if let Some(exact) = self.add_project.browse_entries.iter().find(|e| e.name == leaf) {
            return exact.full_path.clone();
        }
        normalize_project_path(raw)
    }

    pub fn add_project_start_new_project(&mut self) {
        self.add_project.new_project_publishes = false;
        self.set_add_project_step(AddProjectStep::NewProject, "", None);
    }

    pub fn add_project_start_local_browse(&mut self, initial_query: Option<String>) {
        let query = initial_query
            .unwrap_or_else(|| add_project_initial_query(self.add_project_base_directory.as_deref()));
        self.add_project.step = AddProjectStep::LocalBrowse;
        self.navigate_add_project_browse(query);
    }

    pub fn add_project_start_clone(&mut self, source: String) {
        self.add_project.clone_lookup_loading = false;
        self.set_add_project_step(AddProjectStep::CloneRepository { source }, "", None);
    }

    pub fn add_project_go_back(&mut self) -> bool {
        self.add_project.inline_error = None;
        self.add_project.clone_lookup_loading = false;
        match &self.add_project.step {
            AddProjectStep::Sources => false,
            AddProjectStep::CloneDestination {
                source,
                repository_input,
                ..
            } => {
                let (source, repo_in) = (source.clone(), repository_input.clone());
                self.set_add_project_step(
                    AddProjectStep::CloneRepository { source },
                    &repo_in,
                    None,
                );
                true
            }
            AddProjectStep::NewProject
            | AddProjectStep::LocalBrowse
            | AddProjectStep::CloneRepository { .. } => {
                self.set_add_project_step(AddProjectStep::Sources, "", Some(0));
                true
            }
        }
    }

    pub fn add_project_on_input_change(&mut self) {
        self.add_project.inline_error = None;
        let text = self.add_project.input.text.to_string();
        match &self.add_project.step {
            AddProjectStep::Sources => {
                if is_filesystem_browse_query(&text) {
                    self.add_project_start_local_browse(Some(text));
                    return;
                }
                let count = self.add_project_source_rows().len();
                self.add_project.selected_idx = (count > 0).then_some(0);
            }
            AddProjectStep::NewProject => {
                self.add_project.selected_idx = None;
            }
            AddProjectStep::LocalBrowse | AddProjectStep::CloneDestination { .. } => {
                self.add_project.selected_idx = None;
                self.request_add_project_browse(&text, false);
            }
            AddProjectStep::CloneRepository { .. } => {
                self.add_project.clone_lookup_loading = false;
                let _ = self.add_project.next_lookup_id();
            }
        }
    }

    fn request_add_project_browse(&mut self, query: &str, force: bool) {
        let dir = get_browse_directory_path(query);
        if dir.trim().is_empty() {
            self.add_project.clear_browse_state();
            return;
        }
        if !force && dir == self.add_project.browse_dir_requested {
            return;
        }
        self.add_project.browse_dir_requested = dir.clone();
        self.add_project.browse_error = None;

        if self.connection.is_live() && self.bridge.is_some() {
            let request_id = self.add_project.next_browse_id();
            self.add_project.browse_loading = true;
            let cwd = self.active_workspace_cwd();
            self.send_live(ClientCommand::BrowseFilesystem {
                request_id,
                partial_path: dir,
                cwd,
            });
        } else {
            self.add_project.browse_loading = false;
            self.add_project.browse_parent_path = Some(normalize_project_path(&dir));
            self.add_project.browse_entries.clear();
        }
    }

    pub fn add_project_browse_to(&mut self, folder_name: &str) {
        let next = match &self.add_project.step {
            AddProjectStep::CloneDestination { clone_leaf, .. } => {
                let base_dir = get_browse_directory_path(&self.add_project.input.text);
                get_clone_destination_browse_path(&base_dir, folder_name, clone_leaf)
            }
            _ => append_browse_segment(&self.add_project.input.text, folder_name),
        };
        self.navigate_add_project_browse(next);
    }

    pub fn add_project_browse_up(&mut self) {
        let cur_dir = get_browse_directory_path(&self.add_project.input.text);
        let Some(parent) = get_browse_parent_path(&cur_dir) else {
            return;
        };
        let next = match &self.add_project.step {
            AddProjectStep::CloneDestination { clone_leaf, .. } => {
                get_clone_destination_path(&parent, clone_leaf)
            }
            _ => parent,
        };
        self.navigate_add_project_browse(next);
    }

    pub fn add_project_activate_source(&mut self, action: AddProjectSourceAction) {
        match action {
            AddProjectSourceAction::NewProject => self.add_project_start_new_project(),
            AddProjectSourceAction::LocalFolder => self.add_project_start_local_browse(None),
            AddProjectSourceAction::Clone(source) => self.add_project_start_clone(source),
        }
    }

    pub fn add_project_submit_primary(&mut self) {
        if !self.can("orchestration:operate") || self.add_project.submitting {
            return;
        }
        match &self.add_project.step {
            AddProjectStep::Sources => {
                let rows = self.add_project_source_rows();
                let idx = self.add_project.selected_idx.unwrap_or(0);
                if let Some(row) = rows.get(idx)
                    && row.ready
                {
                    self.add_project_activate_source(row.action.clone());
                }
            }
            AddProjectStep::NewProject => self.submit_new_project(),
            AddProjectStep::LocalBrowse => self.submit_local_browse_project(),
            AddProjectStep::CloneRepository { source } => {
                let source = source.clone();
                self.submit_clone_repository(&source);
            }
            AddProjectStep::CloneDestination { remote_url, .. } => {
                let remote_url = remote_url.clone();
                self.submit_clone_destination(&remote_url);
            }
        }
    }

    fn submit_new_project(&mut self) {
        let name = self.add_project.input.text.trim().to_owned();
        if name.is_empty() {
            self.add_project.inline_error = Some("Enter a project name.".to_owned());
            return;
        }
        let publish = self
            .add_project
            .new_project_publishes
            .then(|| self.selected_new_project_publish_target())
            .flatten();
        let publish_provider = publish.as_ref().map(|t| t.kind.clone());
        let publish_owner = publish.and_then(|t| t.owner);
        self.add_project.inline_error = None;

        if self.dispatch_add_project_live(|s| {
            let request_id = s.add_project.next_submit_id();
            s.add_project.submitting = true;
            ClientCommand::CreateNewProject {
                request_id,
                name: name.clone(),
                publish_provider,
                publish_owner,
            }
        }) {
            return;
        }
        let root = self
            .add_project_effective_new_root()
            .unwrap_or("~/Projects");
        let workspace_root = new_project_path_preview(root, &name);
        let notice = format!("Created \"{name}\"");
        self.finish_demo_project(
            format!("proj-{}", Uuid::new_v4()),
            name,
            workspace_root,
            now_iso8601_utc(),
            notice,
        );
    }

    fn submit_local_browse_project(&mut self) {
        let workspace_root = self.resolved_add_project_browse_path();
        if workspace_root.is_empty() {
            self.add_project.inline_error = Some("Enter a folder path.".to_owned());
            return;
        }
        // If this path is already a project, just open it directly (matching Electron).
        let norm_target = normalize_project_path(&workspace_root);
        if let Some(existing) = self.projects.iter().find(|p| {
            p.archived_at.is_none() && normalize_project_path(&p.workspace_root) == norm_target
        }) {
            let pid = existing.id.clone();
            let for_draft = self.add_project.for_draft_id.take();
            self.active_modal = ActiveModal::None;
            self.open_added_project_draft(pid, for_draft);
            return;
        }

        let title = infer_project_title_from_path(&norm_target);
        let project_id = format!("proj-{}", Uuid::new_v4());
        self.add_project.inline_error = None;

        if self.dispatch_add_project_live(|s| {
            s.add_project.submitting = true;
            s.track_pending_open(&project_id);
            ClientCommand::CreateProject {
                project_id: project_id.clone(),
                title: title.clone(),
                workspace_root: norm_target.clone(),
                create_workspace_root_if_missing: true,
            }
        }) {
            return;
        }
        let notice = format!("Added project \"{title}\"");
        self.finish_demo_project(project_id, title, norm_target, now_iso8601_utc(), notice);
    }

    fn submit_clone_repository(&mut self, source: &str) {
        let raw = self.add_project.input.text.trim().to_owned();
        if raw.is_empty() || self.add_project.clone_lookup_loading {
            return;
        }
        if let Some(msg) = github_incomplete_owner_message(source, &raw) {
            self.add_project.inline_error = Some(msg.to_owned());
            return;
        }
        self.add_project.inline_error = None;

        if source == "url" {
            let remote_url = normalize_pasted_clone_url(&raw);
            self.enter_clone_destination(source.to_owned(), raw, None, remote_url);
            return;
        }

        if self.dispatch_add_project_live(|s| {
            let request_id = s.add_project.next_lookup_id();
            s.add_project.clone_lookup_loading = true;
            ClientCommand::LookupSourceControlRepository {
                request_id,
                provider: source.to_owned(),
                repository: raw.clone(),
            }
        }) {
            return;
        }
        let remote_url = normalize_pasted_clone_url(&raw);
        let repo = SourceControlRepositoryInfo {
            provider: source.to_owned(),
            name_with_owner: raw.clone(),
            url: remote_url.clone(),
            ssh_url: remote_url.clone(),
        };
        self.enter_clone_destination(source.to_owned(), raw, Some(repo), remote_url);
    }

    pub fn enter_clone_destination(
        &mut self,
        source: String,
        repository_input: String,
        repository: Option<SourceControlRepositoryInfo>,
        remote_url: String,
    ) {
        let base = add_project_initial_query(self.add_project_base_directory.as_deref());
        let repo_name = repository.as_ref().map(|r| r.name_with_owner.as_str());
        let dir_rel = get_clone_directory_path(&remote_url, self.ghq_clone_layout, repo_name);
        let clone_leaf = dir_rel.rsplit('/').next().unwrap_or("").to_owned();
        let dest = get_clone_destination_path(&base, &dir_rel);
        self.add_project.step = AddProjectStep::CloneDestination {
            source,
            repository_input,
            repository,
            remote_url,
            clone_leaf,
        };
        self.navigate_add_project_browse(dest);
    }

    fn submit_clone_destination(&mut self, remote_url: &str) {
        let destination_path = self.resolved_add_project_browse_path();
        if destination_path.is_empty() {
            self.add_project.inline_error = Some("Enter a destination folder path.".to_owned());
            return;
        }
        let title = infer_project_title_from_path(&destination_path);
        let project_id = format!("proj-{}", Uuid::new_v4());
        let created_at = now_iso8601_utc();
        self.add_project.inline_error = None;

        if self.dispatch_add_project_live(|s| {
            let request_id = s.add_project.next_submit_id();
            s.add_project.submitting = true;
            s.track_pending_open(&project_id);
            ClientCommand::StartProjectClone {
                request_id,
                project_id: project_id.clone(),
                title: title.clone(),
                created_at: created_at.clone(),
                remote_url: remote_url.to_owned(),
                destination_path: destination_path.clone(),
            }
        }) {
            return;
        }
        let notice = format!("Cloning \"{title}\"");
        self.finish_demo_project(project_id, title, destination_path, created_at, notice);
    }

    /// Opens a draft thread on the newly added/created project (or moves the originating draft
    /// to it). Because empty prompt-less drafts are hidden from the sidebar, nothing appears in
    /// the sidebar until the user writes/sends a prompt.
    pub fn open_added_project_draft(&mut self, project_id: String, for_draft_id: Option<String>) {
        if !self.has_active_project_id(&project_id) {
            self.add_project.pending_open_project_id = Some(project_id);
            self.add_project.pending_open_for_draft_id = for_draft_id;
            return;
        }
        self.add_project.pending_open_project_id = None;
        self.add_project.pending_open_for_draft_id = None;
        if for_draft_id.as_deref() == Some(super::MASTER_NEW_WORK_MODEL_TARGET)
            && matches!(
                self.master_feed.composer_mode,
                super::MasterComposerMode::NewWork(_)
            )
        {
            self.set_master_new_work_project(Some(project_id));
            return;
        }
        if let Some(draft_id) = for_draft_id
            && self.selected_thread.as_deref() == Some(draft_id.as_str())
            && self.draft_threads.contains(&draft_id)
        {
            self.set_draft_thread_project(Some(project_id));
            self.request_focus_composer();
            return;
        }
        self.start_new_draft_thread_for_project(Some(project_id), false);
    }

    pub fn try_complete_pending_added_project(&mut self) {
        let Some(pid) = self.add_project.pending_open_project_id.clone() else {
            return;
        };
        if self.has_active_project_id(&pid) {
            let for_draft = self.add_project.pending_open_for_draft_id.take();
            self.open_added_project_draft(pid, for_draft);
        }
    }

    /// Activates the highlighted browse row (`..` or folder), or the first folder when
    /// `fallback_first` is true (`Tab`). Returns `true` if navigation happened.
    fn activate_add_project_browse_row(&mut self, fallback_first: bool) -> bool {
        let has_up = self.add_project_browse_has_up();
        let name = match self.add_project.selected_idx {
            Some(0) if has_up => {
                self.add_project_browse_up();
                return true;
            }
            Some(idx) => self
                .add_project_visible_browse_entries()
                .get(idx - usize::from(has_up))
                .map(|e| e.name.clone()),
            None if fallback_first => self
                .add_project_visible_browse_entries()
                .first()
                .map(|e| e.name.clone()),
            None => None,
        };
        if let Some(name) = name {
            self.add_project_browse_to(&name);
            true
        } else {
            false
        }
    }

    /// Keyboard handler when `ActiveModal::AddProject` is open.
    pub fn add_project_modal_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == Key::Enter && (ev.mods.cmd || ev.mods.ctrl) {
            if !tx.key_repeat() {
                self.add_project_submit_primary();
                self.apply_pending_layout_effects(tx);
            }
            return true;
        }
        match ev.key {
            Key::Backspace
                if !tx.key_repeat()
                    && self.add_project.input.text.is_empty()
                    && !matches!(self.add_project.step, AddProjectStep::Sources) =>
            {
                if self.add_project_go_back() {
                    self.apply_pending_layout_effects(tx);
                    return true;
                }
                false
            }
            Key::Escape => {
                if !self.add_project_go_back() {
                    self.close_modals();
                }
                self.apply_pending_layout_effects(tx);
                true
            }
            Key::Up | Key::Down => {
                let delta: isize = if ev.key == Key::Down { 1 } else { -1 };
                self.step_add_project_selection(delta, tx);
                true
            }
            Key::Tab => {
                if self.is_add_project_browse_step() {
                    if self.activate_add_project_browse_row(true) {
                        self.apply_pending_layout_effects(tx);
                    }
                    return true;
                }
                false
            }
            Key::Enter => {
                if tx.key_repeat() {
                    return true;
                }
                match &self.add_project.step {
                    AddProjectStep::NewProject => {
                        let has_publish = self.selected_new_project_publish_target().is_some();
                        match self.add_project.selected_idx {
                            Some(0) if has_publish => {
                                self.add_project.new_project_publishes =
                                    !self.add_project.new_project_publishes;
                            }
                            Some(idx) if idx == usize::from(has_publish) => {
                                self.add_project_go_back();
                            }
                            _ => self.add_project_submit_primary(),
                        }
                    }
                    AddProjectStep::LocalBrowse | AddProjectStep::CloneDestination { .. } => {
                        if !self.activate_add_project_browse_row(false) {
                            self.add_project_submit_primary();
                        }
                    }
                    AddProjectStep::Sources | AddProjectStep::CloneRepository { .. } => {
                        self.add_project_submit_primary();
                    }
                }
                self.apply_pending_layout_effects(tx);
                true
            }
            _ => false,
        }
    }

    fn step_add_project_selection(&mut self, delta: isize, tx: &mut Tx) {
        let (total, allow_none, scroll_prefix) = match &self.add_project.step {
            AddProjectStep::Sources => {
                (self.add_project_source_rows().len(), false, "add-proj-src/")
            }
            AddProjectStep::NewProject => {
                let has_publish = self.selected_new_project_publish_target().is_some();
                (usize::from(has_publish) + 1, true, "add-proj-new-opt/")
            }
            AddProjectStep::LocalBrowse | AddProjectStep::CloneDestination { .. } => {
                let count = self.add_project_visible_browse_entries().len()
                    + usize::from(self.add_project_browse_has_up());
                (count, true, "add-proj-dir/")
            }
            AddProjectStep::CloneRepository { .. } => (0, true, ""),
        };
        if total == 0 {
            self.add_project.selected_idx = None;
            return;
        }
        let next = match self.add_project.selected_idx {
            None => Some(if delta > 0 { 0 } else { total - 1 }),
            Some(cur) if delta > 0 => {
                if cur + 1 < total {
                    Some(cur + 1)
                } else {
                    (!allow_none).then_some(0)
                }
            }
            Some(cur) => {
                if cur > 0 {
                    Some(cur - 1)
                } else {
                    (!allow_none).then_some(total - 1)
                }
            }
        };
        self.add_project.selected_idx = next;
        if let Some(i) = next
            && !scroll_prefix.is_empty()
        {
            tx.scroll_into_view(format!("{scroll_prefix}{i}"));
        }
    }
}

/// Applies `settings.addProjectBaseDirectory`, `settings.ghqCloneLayout`, and
/// `settings.offeredSourceControlProviders` from `ServerConfigSnapshot::settings`.
pub(super) fn read_add_project_settings(
    settings: &serde_json::Value,
) -> (Option<String>, bool, HashMap<String, bool>) {
    let base_dir = settings
        .get("addProjectBaseDirectory")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let ghq = settings
        .get("ghqCloneLayout")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let offered = settings
        .get("offeredSourceControlProviders")
        .and_then(serde_json::Value::as_object)
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_bool()?)))
                .collect()
        })
        .unwrap_or_default();
    (base_dir, ghq, offered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_project_folder_name_matches_electron_slug_rules() {
        assert_eq!(new_project_folder_name("My Cool App!"), "my-cool-app");
        assert_eq!(new_project_folder_name("  Café  API "), "cafe-api");
        assert_eq!(new_project_folder_name("   "), "project");
        assert_eq!(new_project_folder_name("CON"), "con-project");
        assert_eq!(
            new_project_path_preview("~/Projects", "Demo App"),
            "~/Projects/demo-app"
        );
    }

    #[test]
    fn clone_url_and_destination_helpers_match_electron() {
        assert_eq!(
            normalize_pasted_clone_url("anomalyco/rune"),
            "https://github.com/anomalyco/rune.git"
        );
        assert_eq!(
            normalize_pasted_clone_url("https://github.com/anomalyco/rune/tree/main"),
            "https://github.com/anomalyco/rune.git"
        );
        assert_eq!(
            get_clone_directory_path("https://github.com/anomalyco/rune.git", false, None),
            "rune"
        );
        assert_eq!(
            get_clone_directory_path("https://github.com/anomalyco/rune.git", true, None),
            "github.com/anomalyco/rune"
        );
        assert_eq!(
            get_clone_destination_browse_path("~/src/", "rune", "rune"),
            "~/src/rune/"
        );
        assert_eq!(
            get_clone_destination_browse_path("~/src/", "work", "rune"),
            "~/src/work/rune"
        );
        assert!(github_incomplete_owner_message("github", "octocat/").is_some());
        assert!(github_incomplete_owner_message("github", "octocat/r3").is_none());
    }
}

#![forbid(unsafe_code)]

//! The menu a message box shows while `/`, `$`, `:`, `#` or `@` is typed: what opened it, and the
//! rows that match. Threads, Hub and its New Work popup fill it from their own lists.

use std::collections::HashSet;

use rune::TextEdit;

use super::types::{
    ComposerMenuAction, ComposerMenuItem, ComposerTrigger, ComposerTriggerKind,
    contains_ignore_ascii_case,
};
use crate::protocol::{
    ProjectEntry, PullRequestEntry, ResolvedThreadPr, ServerProvider, ServerProviderSkill,
};

/// The most rows a menu lists.
const MAX_ITEMS: usize = 48;

/// The most paths the `@` menu ranks.
const MAX_PATH_MATCHES: usize = 80;

/// One of the app's own slash commands.
pub(super) struct AppCommand {
    pub name: &'static str,
    pub description: &'static str,
    /// Whether picking it leaves `/name ` in the message, to type more after.
    pub takes_text: bool,
}

impl AppCommand {
    /// Runs as soon as it is picked.
    pub const fn now(name: &'static str, description: &'static str) -> Self {
        Self { name, description, takes_text: false }
    }

    pub const fn with_text(name: &'static str, description: &'static str) -> Self {
        Self { name, description, takes_text: true }
    }
}

impl ComposerMenuItem {
    /// What picking it puts in the message. Empty for a command that runs right away.
    pub(super) fn inserted_text(&self) -> String {
        match &self.action {
            ComposerMenuAction::Builtin(_) => String::new(),
            ComposerMenuAction::InsertText(text) => text.clone(),
            ComposerMenuAction::InsertPr(pr) if pr.url.is_empty() => format!("#{} ", pr.number),
            ComposerMenuAction::InsertPr(pr) => format!("{} ", pr.url),
        }
    }

    /// The slash command it puts in the message, and whether it is the app's own rather than the
    /// provider's.
    pub(super) fn slash_command(&self) -> (String, bool) {
        let name = self.inserted_text().trim().trim_start_matches('/').to_ascii_lowercase();
        (name, self.id.starts_with("builtin/"))
    }
}

/// The word at `caret`, if it starts with a character that opens a menu.
pub(super) fn trigger_at(text: &str, caret: usize) -> Option<ComposerTrigger> {
    let mut caret = caret.min(text.len());
    while caret > 0 && !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let before = &text[..caret];
    let token_start = before
        .rfind(|c: char| c.is_whitespace())
        .map(|idx| idx + before[idx..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let mut chars = before[token_start..].chars();
    let trigger_ch = chars.next()?;
    let query = chars.as_str();
    let kind = match trigger_ch {
        // Only match slash commands at the start of the prompt (no paths like `/usr/bin`).
        '/' if !before[..token_start].trim().is_empty() || query.contains('/') => return None,
        '/' => ComposerTriggerKind::SlashCommand,
        // Ignore currency amounts like `$10k` or `$25`.
        '$' if query.starts_with(|c: char| c.is_ascii_digit()) => return None,
        '$' | ':' => ComposerTriggerKind::Skill,
        '#' => ComposerTriggerKind::PullRequest,
        '@' => ComposerTriggerKind::Path,
        _ => return None,
    };
    Some(ComposerTrigger {
        kind,
        query: query.to_owned(),
        range_start: token_start,
        range_end: caret,
    })
}

/// Detects an active composer trigger token (`/`, `$`, `:`, `#`, `@`) at the current caret
/// position in `edit`, matching `packages/shared/src/composerTrigger.ts`.
pub(super) fn detect_trigger_in_edit(
    edit: &TextEdit,
    dismissed_text: Option<&str>,
) -> Option<ComposerTrigger> {
    let text = edit.text.as_str();
    if text.is_empty() || edit.anchor != edit.focus || dismissed_text == Some(text) {
        return None;
    }
    trigger_at(text, edit.focus)
        .filter(|trigger| !crate::composer_md::is_in_code_fence(text, trigger.range_end))
}

/// The rows of a menu while they are collected, each at most once.
pub(super) struct ComposerMenu {
    trigger: ComposerTrigger,
    query: String,
    seen: HashSet<String>,
    items: Vec<ComposerMenuItem>,
}

impl ComposerMenu {
    pub fn new(trigger: ComposerTrigger) -> Self {
        let query = trigger.query.trim().to_ascii_lowercase();
        Self { trigger, query, seen: HashSet::new(), items: Vec::new() }
    }

    pub fn kind(&self) -> ComposerTriggerKind {
        self.trigger.kind
    }

    fn matches(&self, name: &str, description: &str) -> bool {
        self.query.is_empty()
            || name.to_ascii_lowercase().contains(&self.query)
            || description.to_ascii_lowercase().contains(&self.query)
    }

    /// Keeps the provider's command called `name` out of the menu.
    pub fn reserve(&mut self, name: &str) {
        self.seen.insert(name.to_owned());
    }

    fn push_app_command(&mut self, command: &AppCommand, badge: Option<&str>) {
        let &AppCommand { name, description, takes_text } = command;
        if !self.matches(name, description) {
            return;
        }
        self.items.push(ComposerMenuItem {
            id: format!("builtin/{name}"),
            label: format!("/{name}"),
            description: description.to_owned(),
            badge: badge.map(str::to_owned),
            action: if takes_text {
                ComposerMenuAction::InsertText(format!("/{name} "))
            } else {
                ComposerMenuAction::Builtin(name.to_owned())
            },
        });
    }

    /// The app's own commands, then the provider's with its skills, then `shortcuts` of the app
    /// that the provider has no command for.
    pub fn push_slash_commands(
        &mut self,
        core: &[AppCommand],
        provider: Option<&ServerProvider>,
        cwd: &str,
        shortcuts: &[AppCommand],
    ) {
        for command in core {
            self.push_app_command(command, None);
        }
        if let Some(provider) = provider {
            self.push_provider_commands(provider, cwd);
            // User-invocable provider skills also appear in `/` menu as `/skill:<name>` (Electron parity).
            self.push_skills(provider.skills_for_cwd(cwd), true);
        }
        for command in shortcuts {
            if self.seen.insert(command.name.to_owned()) {
                self.push_app_command(command, Some("App"));
            }
        }
    }

    fn push_provider_commands(&mut self, provider: &ServerProvider, cwd: &str) {
        for cmd in provider.slash_commands_for_cwd(cwd) {
            let clean = cmd.name.trim().trim_start_matches('/');
            if clean.is_empty() || !self.seen.insert(clean.to_ascii_lowercase()) {
                continue;
            }
            let arguments = || {
                let hint = cmd.input.as_ref().map(|i| i.hint.as_str());
                hint.filter(|h| !h.trim().is_empty()).map(|h| format!("Args: {h}"))
            };
            let description = cmd
                .description
                .clone()
                .filter(|d| !d.trim().is_empty())
                .or_else(arguments)
                .unwrap_or_else(|| format!("Run /{clean}"));
            if self.matches(clean, &description) {
                self.items.push(ComposerMenuItem {
                    id: format!("prov-cmd/{clean}"),
                    label: format!("/{clean}"),
                    description,
                    badge: Some(provider.label().to_owned()),
                    action: ComposerMenuAction::InsertText(format!("/{clean} ")),
                });
            }
        }
    }

    /// The skills of the provider the message goes to, or of `all` when none is picked.
    pub fn push_provider_skills(
        &mut self,
        provider: Option<&ServerProvider>,
        all: &[ServerProvider],
        cwd: &str,
    ) {
        for provider in provider.map_or(all, std::slice::from_ref) {
            self.push_skills(provider.skills_for_cwd(cwd), false);
        }
    }

    fn push_skills<'a>(
        &mut self,
        skills: impl IntoIterator<Item = &'a ServerProviderSkill>,
        as_slash: bool,
    ) {
        let q = self.query.as_str();
        let (skill_query, match_all) = if as_slash {
            (
                q.strip_prefix("skill:").unwrap_or(q),
                q.is_empty() || q == "skill" || "skill".starts_with(q),
            )
        } else {
            (q, q.is_empty())
        };
        for skill in skills {
            if !skill.enabled || skill.user_invocable == Some(false) {
                continue;
            }
            let clean = skill.name.trim().trim_start_matches(['/', '$', ':']);
            if clean.is_empty() {
                continue;
            }
            let seen_key = if as_slash {
                format!("skill:{clean}").to_ascii_lowercase()
            } else {
                clean.to_ascii_lowercase()
            };
            if !self.seen.insert(seen_key) {
                continue;
            }
            let desc = skill
                .short_description
                .clone()
                .or_else(|| skill.description.clone())
                .unwrap_or_else(|| skill.path.clone());
            let display_match = skill
                .display_name
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains(skill_query));
            if match_all
                || clean.to_ascii_lowercase().contains(skill_query)
                || display_match
                || desc.to_ascii_lowercase().contains(skill_query)
            {
                let (label, insert) = if as_slash {
                    (format!("/skill:{clean}"), format!("/{clean} "))
                } else {
                    (format!("${clean}"), format!("${clean} "))
                };
                self.items.push(ComposerMenuItem {
                    id: format!("skill/{clean}"),
                    label,
                    description: desc,
                    badge: skill.scope.clone().or_else(|| Some("Skill".to_owned())),
                    action: ComposerMenuAction::InsertText(insert),
                });
            }
        }
    }

    pub fn push_linked_pr(&mut self, pr: ResolvedThreadPr) {
        let title = pr.title.clone().unwrap_or_else(|| format!("Pull Request #{}", pr.number));
        let badge = pr.state.clone();
        self.push_pr(&pr.repository.clone(), pr.number, &title, badge, || pr);
    }

    pub fn push_pr_entry(&mut self, entry: &PullRequestEntry) {
        let badge = Some(entry.state.clone());
        self.push_pr(&entry.repository, entry.number, &entry.title, badge, || {
            crate::ui::prs_issues_view::make_resolved_pr_link(entry)
        });
    }

    fn push_pr(
        &mut self,
        repository: &str,
        number: u64,
        title: &str,
        badge: Option<String>,
        link: impl FnOnce() -> ResolvedThreadPr,
    ) {
        if self.seen.insert(format!("{repository}#{number}"))
            && self.matches(&number.to_string(), title)
        {
            self.items.push(ComposerMenuItem {
                id: format!("pr/{repository}/{number}"),
                label: format!("#{number}"),
                description: title.to_owned(),
                badge,
                action: ComposerMenuAction::InsertPr(Box::new(link())),
            });
        }
    }

    pub fn push_paths(&mut self, entries: &[ProjectEntry]) {
        self.items.extend(matching_paths(entries, &self.query).into_iter().map(|entry| {
            let kind = if entry.kind == "directory" { "Folder" } else { "File" };
            ComposerMenuItem {
                id: format!("path/{}", entry.path),
                label: format!("@{}", entry.path),
                description: kind.to_owned(),
                badge: None,
                action: ComposerMenuAction::InsertText(format!("@{} ", entry.path)),
            }
        }));
    }

    /// The rows, those whose name matches best first.
    pub fn finish(self) -> (ComposerTrigger, Vec<ComposerMenuItem>) {
        let Self { trigger, query, mut items, .. } = self;
        // Paths are in order already, by file name rather than by the folder they start with.
        if !query.is_empty() && trigger.kind != ComposerTriggerKind::Path {
            items.sort_by_key(|item| {
                let label = item.label.to_ascii_lowercase();
                let bare = label.trim_start_matches(['/', '$', ':', '#', '@']);
                if bare == query {
                    0
                } else if bare.starts_with(&query) {
                    1
                } else if bare.contains(&query) {
                    2
                } else {
                    3
                }
            });
        }
        items.truncate(MAX_ITEMS);
        (trigger, items)
    }
}

/// The paths that match `query`, those whose file name does first. One with a folder in it is
/// matched from the start of the path.
fn matching_paths<'a>(entries: &'a [ProjectEntry], query: &str) -> Vec<&'a ProjectEntry> {
    if query.is_empty() {
        return entries.iter().take(MAX_PATH_MATCHES).collect();
    }
    let mut found: Vec<&ProjectEntry> =
        entries.iter().filter(|e| contains_ignore_ascii_case(&e.path, query)).collect();
    found.sort_by_key(|e| {
        let name = match query.contains('/') {
            true => &e.path,
            false => e.path.rsplit('/').next().unwrap_or(&e.path),
        };
        let starts = name
            .as_bytes()
            .get(..query.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(query.as_bytes()));
        match (starts, contains_ignore_ascii_case(name, query)) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        }
    });
    found.truncate(MAX_PATH_MATCHES);
    found
}

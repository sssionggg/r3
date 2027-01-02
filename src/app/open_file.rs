#![forbid(unsafe_code)]

//! Opening a file by its name (⌘P). The names that r3 knows match as they are typed. The server
//! is asked as well, since it knows of new files and of those a long list leaves out.

use rune::Tx;

use super::types::contains_ignore_ascii_case;
use super::{ActiveModal, AppState, PaletteAction, PaletteItem, PaletteScope};
use crate::client::ClientCommand;
use crate::protocol::ProjectEntry;

/// How many files the picker lists.
const MAX_FILES: usize = 64;
/// The server takes no longer names.
const MAX_QUERY: usize = 256;

/// What the server found for the name in the picker.
#[derive(Clone, Debug, Default)]
pub struct FileNameSearch {
    cwd: String,
    /// The name whose answer is on its way.
    asked: Option<String>,
    /// The name that `found` or `error` answers.
    answered: Option<String>,
    found: Vec<ProjectEntry>,
    error: Option<String>,
}

/// What was typed as a name, and the line after it: `main.rs:12`, or `main.rs:12:5` as compilers
/// write it.
pub fn name_and_line(typed: &str) -> (&str, Option<usize>) {
    let mut name = typed.trim().trim_start_matches("./");
    let mut line = None;
    for _ in 0..2 {
        let Some((before, digits)) = name.rsplit_once(':') else { break };
        match digits.parse::<usize>() {
            Ok(n) if !before.is_empty() => {
                name = before;
                line = Some(n.max(1));
            }
            _ if digits.is_empty() && !before.is_empty() => name = before,
            _ => break,
        }
    }
    (name, line)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Where `path` goes among the files that match: by its name before by its folders.
fn rank(path: &str, terms: &[&str]) -> (u8, usize) {
    let name = file_name(path);
    let first = terms.first().copied().unwrap_or_default();
    // A folder in it means the end of the path: `ui/mod.rs`.
    let tail = path.len().checked_sub(first.len()).and_then(|at| path.get(at..));
    let place = if name.eq_ignore_ascii_case(first)
        || first.contains('/') && tail.is_some_and(|tail| tail.eq_ignore_ascii_case(first))
    {
        0
    } else if name.get(..first.len()).is_some_and(|head| head.eq_ignore_ascii_case(first)) {
        1
    } else if terms.iter().all(|term| contains_ignore_ascii_case(name, term)) {
        2
    } else if terms.iter().all(|term| contains_ignore_ascii_case(path, term)) {
        3
    } else {
        4
    };
    (place, path.len())
}

impl AppState {
    /// ⌘P: opens the picker, or closes it again.
    pub fn toggle_file_picker(&mut self, tx: &mut Tx) {
        if self.active_modal == ActiveModal::CommandPalette {
            if self.effective_palette_scope() == PaletteScope::Files {
                self.close_picker(tx);
            } else {
                self.set_palette_scope(PaletteScope::Files, tx);
            }
            return;
        }
        self.open_modal(ActiveModal::CommandPalette);
        self.palette_scope = PaletteScope::Files;
        self.ensure_file_index();
    }

    /// Has the server look for the name in the picker. Called when it changes.
    pub fn look_for_files(&mut self) {
        if self.active_modal != ActiveModal::CommandPalette
            || self.effective_palette_scope() != PaletteScope::Files
        {
            return;
        }
        let Some(cwd) = self.active_workspace_cwd() else {
            return;
        };
        let (name, _) = name_and_line(&self.palette_query.text);
        let name = name.to_owned();
        if self.file_names.cwd != cwd {
            self.file_names = FileNameSearch { cwd: cwd.clone(), ..FileNameSearch::default() };
        }
        // One at a time: the answer asks for what was typed since.
        if name.is_empty()
            || name.encode_utf16().count() > MAX_QUERY
            || self.file_names.asked.is_some()
            || self.file_names.answered.as_deref() == Some(name.as_str())
        {
            return;
        }
        let search = ClientCommand::SearchProjectEntries {
            cwd,
            query: name.clone(),
            limit: MAX_FILES,
        };
        if self.send_live(search) {
            self.file_names.asked = Some(name);
        }
    }

    pub(super) fn file_names_found(
        &mut self,
        cwd: &str,
        query: String,
        result: Result<Vec<ProjectEntry>, String>,
    ) {
        if self.file_names.cwd != cwd || self.file_names.asked.as_ref() != Some(&query) {
            return;
        }
        self.file_names.asked = None;
        self.file_names.answered = Some(query);
        (self.file_names.found, self.file_names.error) = match result {
            Ok(found) => (found, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        self.look_for_files();
    }

    /// Whether the list of files is still being filled.
    pub fn is_looking_for_files(&self) -> bool {
        self.file_index_requested.is_some() || self.file_names.asked.is_some()
    }

    pub fn file_names_error(&self) -> Option<&str> {
        self.file_names.error.as_deref()
    }

    /// The files in the picker.
    pub(super) fn palette_files(&self) -> Vec<PaletteItem> {
        let Some(cwd) = self.active_workspace_cwd() else {
            return Vec::new();
        };
        let known: &[ProjectEntry] = if self.has_file_index() { &self.file_entries } else { &[] };
        let is_file = |entry: &&ProjectEntry| entry.kind != "directory";
        let (name, line) = name_and_line(&self.palette_query.text);
        let item = |group: &'static str, path: &str| PaletteItem {
            id: format!("palette-file/{path}"),
            group,
            title: file_name(path).to_owned(),
            subtitle: path[..path.len() - file_name(path).len()].trim_end_matches('/').to_owned(),
            project_title: None,
            badge: None,
            settled: false,
            shortcut: None,
            action: PaletteAction::OpenFile { path: path.to_owned(), line },
        };
        if name.is_empty() {
            // What is being worked on comes first.
            let mut changed: Vec<&str> = self
                .vcs_status
                .iter()
                .flat_map(|status| &status.working_tree.files)
                .map(|file| file.path.as_str())
                .collect();
            let there: std::collections::HashSet<&str> =
                known.iter().filter(is_file).map(|entry| entry.path.as_str()).collect();
            changed.retain(|path| there.contains(path));
            changed.truncate(MAX_FILES / 2);
            let rest = known
                .iter()
                .filter(is_file)
                .filter(|entry| !changed.contains(&entry.path.as_str()))
                .map(|entry| item("Files", &entry.path));
            let first = changed.iter().map(|path| item("Changed files", path));
            return first.chain(rest).take(MAX_FILES).collect();
        }
        let lower = name.to_ascii_lowercase();
        let terms: Vec<&str> = lower.split_whitespace().collect();
        let mut paths: Vec<&str> = known
            .iter()
            .filter(is_file)
            .map(|entry| entry.path.as_str())
            .filter(|path| terms.iter().all(|term| contains_ignore_ascii_case(path, term)))
            .collect();
        if self.file_names.cwd == cwd && self.file_names.answered.as_deref() == Some(name) {
            let new: Vec<&str> = self
                .file_names
                .found
                .iter()
                .filter(is_file)
                .map(|entry| entry.path.as_str())
                .filter(|path| !paths.contains(path))
                .collect();
            paths.extend(new);
        }
        paths.sort_by_cached_key(|path| rank(path, &terms));
        paths.truncate(MAX_FILES);
        paths.into_iter().map(|path| item("Files", path)).collect()
    }

    /// Opens a file from the picker beside the thread.
    pub(super) fn open_picked_file(&mut self, path: String, line: Option<usize>) {
        if let Some(cwd) = self.active_workspace_cwd() {
            self.open_workspace_file_at(cwd, path, line.map(|n| (n, n)), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_after_the_name_is_no_part_of_it() {
        assert_eq!(name_and_line("main.rs"), ("main.rs", None));
        assert_eq!(name_and_line(" ./src/main.rs:12 "), ("src/main.rs", Some(12)));
        assert_eq!(name_and_line("src/main.rs:12:5"), ("src/main.rs", Some(12)));
        assert_eq!(name_and_line("main.rs:"), ("main.rs", None));
        assert_eq!(name_and_line("main.rs:0"), ("main.rs", Some(1)));
        assert_eq!(name_and_line(":12"), (":12", None));
        assert_eq!(name_and_line("a:b"), ("a:b", None));
    }

    #[test]
    fn names_come_before_folders() {
        let mut paths = [
            "src/palette/deep/other.rs",
            "src/ui/dialogs/palette.rs",
            "src/app/palette.rs",
            "docs/the-palette.md",
            "src/pal.rs",
        ];
        paths.sort_by_key(|path| rank(path, &["palette"]));
        assert_eq!(paths[..3], ["src/app/palette.rs", "src/ui/dialogs/palette.rs", "docs/the-palette.md"]);
        assert_eq!(rank("src/app/palette.rs", &["app/palette.rs"]).0, 0);
        assert_eq!(rank("src/ui/mod.rs", &["mod", "ui"]).0, 1);
        // Letters of more than one byte don't line up with what was typed.
        assert_eq!(rank("src/é.rs", &["ab"]).0, 4);
    }
}

#![forbid(unsafe_code)]

//! The Files panel's folder tree. The server lists one folder per request, so a folder's contents
//! arrive after it is opened, and the tree is rebuilt from the listings that have arrived.

use std::collections::{HashMap, HashSet};

use rune::Tx;
use rune_kit::{TreeModel, natural_cmp};

use crate::protocol::ProjectEntry;

/// Element key of the tree; each row is keyed by its path inside it.
pub const FILE_TREE_KEY: &str = "files-tree";

/// What an open folder says beside its name while it has no contents to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderNote {
    Loading,
    Empty,
    Failed,
}

#[derive(Clone, Debug)]
pub struct FileTreeNode {
    pub name: String,
    pub dir: bool,
    pub ignored: bool,
    pub note: Option<FolderNote>,
}

impl FileTreeNode {
    pub fn label(&self) -> &str {
        &self.name
    }
}

pub struct WorkspaceTree {
    pub model: TreeModel<FileTreeNode>,
    /// The workspace folder on show. A listing of any other one is out of date.
    cwd: Option<String>,
    /// Folder path (`""` is the root) to its entries, in display order.
    listings: HashMap<String, Vec<ProjectEntry>>,
    open: HashSet<String>,
    loading: HashSet<String>,
    failed: HashSet<String>,
    /// A file to select and scroll to once its folders have loaded.
    reveal: Option<String>,
}

impl Default for WorkspaceTree {
    fn default() -> Self {
        Self {
            model: TreeModel::new().key(FILE_TREE_KEY),
            cwd: None,
            listings: HashMap::new(),
            open: HashSet::new(),
            loading: HashSet::new(),
            failed: HashSet::new(),
            reveal: None,
        }
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn name_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The folders above `path`, from the root down.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once("").chain(path.match_indices('/').map(|(at, _)| &path[..at]))
}

impl WorkspaceTree {
    /// Shows the workspace at `cwd`, starting over when that is another one than before.
    pub fn show(&mut self, cwd: &str) {
        if self.cwd.as_deref() != Some(cwd) {
            *self = Self { cwd: Some(cwd.to_owned()), ..Self::default() };
        }
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    /// The note for the root, which has no row of its own.
    pub fn root_note(&self) -> Option<FolderNote> {
        self.note("")
    }

    pub fn is_listed(&self, dir: &str) -> bool {
        self.listings.contains_key(dir)
    }

    pub fn is_loading(&self) -> bool {
        !self.loading.is_empty()
    }

    /// The folders on screen: the root and every open folder whose parents are open too.
    pub fn visible_folders(&self) -> Vec<String> {
        let mut dirs: Vec<String> = self
            .open
            .iter()
            .filter(|dir| ancestors(dir).skip(1).all(|parent| self.open.contains(parent)))
            .cloned()
            .collect();
        dirs.sort();
        dirs.insert(0, String::new());
        dirs
    }

    pub fn set_open(&mut self, dir: &str, open: bool) {
        if open {
            self.open.insert(dir.to_owned());
        } else {
            self.open.remove(dir);
            self.prune_closed_listings();
        }
        self.model.set_expanded(dir, open);
        self.refresh_note(dir);
    }

    /// Caps cached listings for collapsed folders so browsing deep trees doesn't retain
    /// unbounded directory snapshots in memory while keeping recent toggles instant.
    fn prune_closed_listings(&mut self) {
        const MAX_CLOSED_LISTINGS: usize = 64;
        let closed_count = self
            .listings
            .keys()
            .filter(|dir| !dir.is_empty() && !self.open.contains(dir.as_str()))
            .count();
        if closed_count <= MAX_CLOSED_LISTINGS {
            return;
        }
        let drop_n = closed_count - MAX_CLOSED_LISTINGS;
        let victims: Vec<String> = self
            .listings
            .keys()
            .filter(|dir| !dir.is_empty() && !self.open.contains(dir.as_str()))
            .take(drop_n)
            .cloned()
            .collect();
        for dir in victims {
            self.listings.remove(&dir);
        }
    }

    /// Opens the folders above `path`, then selects its row, now or once they have loaded.
    /// Returns the folders that still need a listing.
    pub fn reveal(&mut self, path: &str) -> Vec<String> {
        for dir in ancestors(path).skip(1) {
            self.set_open(dir, true);
        }
        self.reveal = Some(path.to_owned());
        ancestors(path).filter(|dir| !self.is_listed(dir)).map(str::to_owned).collect()
    }

    /// Selects and scrolls to the revealed file if its row exists by now.
    pub fn apply_reveal(&mut self, tx: &mut Tx) -> bool {
        let Some(path) = self.reveal.take_if(|path| self.model.contains(path)) else {
            return false;
        };
        self.model.reveal(&path, tx)
    }

    pub fn set_loading(&mut self, dir: &str) {
        self.failed.remove(dir);
        self.loading.insert(dir.to_owned());
        self.refresh_note(dir);
    }

    pub fn listing_failed(&mut self, cwd: &str, dir: &str) {
        if self.cwd.as_deref() != Some(cwd) {
            return;
        }
        self.loading.remove(dir);
        self.failed.insert(dir.to_owned());
        self.drop_reveal_below(dir);
        self.refresh_note(dir);
    }

    pub fn listing_loaded(&mut self, cwd: &str, dir: &str, entries: Vec<ProjectEntry>) {
        if self.cwd.as_deref() != Some(cwd) {
            return;
        }
        // A server that predates folder listings answers with the whole workspace.
        let mut entries: Vec<ProjectEntry> =
            entries.into_iter().filter(|e| parent_of(&e.path) == dir).collect();
        entries.sort_by(|a, b| {
            let by_kind = is_dir(b).cmp(&is_dir(a));
            by_kind.then_with(|| natural_cmp(name_of(&a.path), name_of(&b.path)))
        });
        self.loading.remove(dir);
        self.failed.remove(dir);
        if self.listings.get(dir) == Some(&entries) {
            self.refresh_note(dir);
            return;
        }
        self.listings.insert(dir.to_owned(), entries);
        self.forget_removed_folders();
        if self.reveal.as_deref().is_some_and(|path| parent_of(path) == dir) {
            let listed = |path: &str| self.listings[dir].iter().any(|e| e.path == path);
            if !self.reveal.as_deref().is_some_and(listed) {
                self.reveal = None;
            }
        }
        self.rebuild();
    }

    /// Drops what is known about folders their parent no longer lists.
    fn forget_removed_folders(&mut self) {
        let listings = &self.listings;
        let exists = |path: &str| {
            ancestors(path).skip(1).chain([path]).all(|dir| {
                listings
                    .get(parent_of(dir))
                    .is_none_or(|entries| entries.iter().any(|e| e.path == dir && is_dir(e)))
            })
        };
        let gone: Vec<String> = listings
            .keys()
            .chain(&self.open)
            .filter(|dir| !dir.is_empty() && !exists(dir))
            .cloned()
            .collect();
        for dir in gone {
            self.listings.remove(&dir);
            self.open.remove(&dir);
            self.loading.remove(&dir);
            self.failed.remove(&dir);
        }
    }

    fn drop_reveal_below(&mut self, dir: &str) {
        self.reveal.take_if(|path| ancestors(path).any(|parent| parent == dir));
    }

    fn rebuild(&mut self) {
        let selected = self.model.selected().next().map(str::to_owned);
        self.model.clear();
        let mut dirs = vec![""];
        while let Some(dir) = dirs.pop() {
            let parent = (!dir.is_empty()).then_some(dir);
            for entry in self.listings.get(dir).into_iter().flatten() {
                let path = entry.path.as_str();
                let node = FileTreeNode {
                    name: name_of(path).to_owned(),
                    dir: is_dir(entry),
                    ignored: entry.ignored == Some(true),
                    note: self.note(path),
                };
                if node.dir {
                    self.model.insert_branch(parent, path, node);
                    self.model.set_expanded(path, self.open.contains(path));
                    dirs.push(path);
                } else {
                    self.model.insert(parent, path, node);
                }
            }
        }
        if let Some(path) = selected.filter(|path| self.model.contains(path)) {
            self.model.select(&path);
        }
    }

    fn note(&self, dir: &str) -> Option<FolderNote> {
        if !dir.is_empty() && !self.open.contains(dir) {
            return None;
        }
        match self.listings.get(dir) {
            Some(entries) if entries.is_empty() => Some(FolderNote::Empty),
            Some(_) => None,
            None if self.loading.contains(dir) => Some(FolderNote::Loading),
            None if self.failed.contains(dir) => Some(FolderNote::Failed),
            None => None,
        }
    }

    fn refresh_note(&mut self, dir: &str) {
        let note = self.note(dir);
        if let Some(node) = self.model.get_mut(dir) {
            node.note = note;
        }
    }
}

fn is_dir(entry: &ProjectEntry) -> bool {
    entry.kind.is_dir()
}

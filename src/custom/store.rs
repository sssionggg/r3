#![forbid(unsafe_code)]

//! Customizations on disk, in `~/.config/r3/ui`:
//!
//! - `ui.json` and `panels/<name>.js`: what is in use, for people and local agents to edit too
//! - `history.json`: what was in use before each change
//! - `threads.json`: which threads may change r3, and what became of each change in them
//! - `off`: while this file exists, r3 looks as it ships
//! - `*.kept-<n>`: copies of files edited by hand that r3 had to write over
//! - `data/<panel>.json`: what a panel keeps
//!
//! What the user lets panels do isn't among them, since agents edit these files. It is in r3's own
//! `state.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::spec::{UiDoc, UiSpec, is_valid_id, read_document};
use super::theme::{Appearance, Theme, UNNAMED};
use crate::storage::write_private_atomic;

/// Lightweight metadata for a history entry kept in RAM while full `before: UiDoc` snapshots
/// live on disk in `history.json` and are read on demand for Undo / Restore.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct HistoryHeader {
    pub id: u64,
    pub name: String,
    /// Seconds since 1970.
    pub at: i64,
    /// The change in a thread this came from, as in [`Threads::changes`].
    #[serde(default)]
    pub change: Option<String>,
    /// The theme in use right after it, which is empty for r3's own.
    #[serde(default)]
    pub theme: Option<String>,
    /// Populated only when there is no on-disk `Store` (in-memory tests).
    #[serde(skip)]
    pub(super) before: Option<UiDoc>,
}

impl HistoryHeader {
    pub(super) fn from_disk_entry(entry: Entry) -> Self {
        Self {
            id: entry.id,
            name: entry.name,
            at: entry.at,
            change: entry.change,
            theme: entry.theme,
            before: None,
        }
    }

    pub(super) fn in_memory(
        id: u64,
        name: &str,
        at: i64,
        change: Option<&str>,
        before: UiDoc,
        after: &UiDoc,
    ) -> Self {
        Self {
            id,
            name: name.to_owned(),
            at,
            change: change.map(str::to_owned),
            theme: Some(after.spec.theme.clone().unwrap_or_default()),
            before: Some(before),
        }
    }

    pub(super) fn undone(&self, now: &UiDoc) -> Option<UiDoc> {
        let mut before = self.before.clone()?;
        let current = now.spec.theme.as_deref();
        if self.theme.as_deref().is_some_and(|after| after != current.unwrap_or_default()) {
            before.spec.use_theme(current);
        }
        Some(before)
    }
}

/// How many changes can be undone.
pub(super) const MAX_HISTORY: usize = 40;
const MAX_RECORDS: usize = 600;
/// How many of a thread's messages with `/ui` are remembered.
const MAX_ASKS: usize = 60;
/// What one panel may keep.
pub const MAX_PANEL_DATA: usize = 64 * 1024;

/// What was in use before one change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub name: String,
    /// Seconds since 1970.
    pub at: i64,
    /// The change in a thread this came from, as in [`Threads::changes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<String>,
    pub before: UiDoc,
    /// The theme in use right after it, which is empty for r3's own. Entries from before themes
    /// had names don't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl Entry {
    /// What to go back to when this, the last change, is undone while `now` is in use. A theme the
    /// user picked since stays, unless it isn't there without the change.
    pub fn undone(&self, now: &UiDoc) -> UiDoc {
        let mut before = self.before.clone();
        let current = now.spec.theme.as_deref();
        if self.theme.as_deref().is_some_and(|after| after != current.unwrap_or_default()) {
            before.spec.use_theme(current);
        }
        before
    }
}

/// Notes that `after` took the place of `before`.
pub fn record(
    history: &mut Vec<Entry>,
    name: &str,
    at: i64,
    change: Option<&str>,
    before: UiDoc,
    after: &UiDoc,
) {
    let next_id = history.iter().map(|e| e.id).max().unwrap_or(0).saturating_add(1);
    history.push(Entry {
        id: next_id,
        name: name.to_owned(),
        at,
        change: change.map(str::to_owned),
        before,
        theme: Some(after.spec.theme.clone().unwrap_or_default()),
    });
}

/// What r3 calls an edit to the files.
pub const EDITED: &str = "Edited on disk";

/// What to call `theme`, the only one there was after the changes in `history`: the last change to
/// its background, or else the one it began with.
fn named_after(history: &[Entry], theme: &Theme) -> Option<String> {
    let canvases = |theme: &Theme| Appearance::BOTH.map(|side| theme.canvas_for(side).cloned());
    let mut after = theme;
    for entry in history.iter().rev() {
        let spec = &entry.before.spec;
        let before = spec.themes.get(UNNAMED).unwrap_or_else(|| spec.current_theme());
        let began = *before == Theme::default() && *after != Theme::default();
        let turned = canvases(after) != canvases(before) && canvases(after) != [None, None];
        if began || turned {
            // The names r3 gives say nothing about a theme.
            let ours = [EDITED, "Back to ", "Remove "].iter().any(|own| entry.name.starts_with(own));
            return (!ours).then(|| entry.name.clone());
        }
        after = before;
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fate {
    Applied,
    Undone,
    /// The message it answers didn't ask with `/ui`, so it waits to be applied by hand.
    Seen,
    /// It didn't work out; the card says why.
    Failed,
}

/// What an agent has been told, so that it isn't told again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Told {
    /// Messages since the guide was sent, and 0 before it was.
    pub turns: u32,
    /// The document as last sent.
    pub doc: u64,
    /// Whether the last message asked for a change with `/ui`.
    pub asked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Threads {
    /// The threads whose agents know how to change r3.
    pub linked: BTreeMap<String, Told>,
    /// By thread, the messages that asked for a change with `/ui`. The replies to these change r3
    /// by themselves; what is in others waits to be applied by hand.
    pub asks: BTreeMap<String, Vec<String>>,
    /// By `<message>#<n>`.
    pub changes: BTreeMap<String, Fate>,
    /// Why the failed ones weren't applied.
    pub failures: BTreeMap<String, Vec<String>>,
    /// By panel, the thread its code came from, and the fingerprint of that code.
    pub authors: BTreeMap<String, (String, String)>,
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

/// When and how large each file is, to notice an edit without reading them.
pub type Stamp = Vec<(PathBuf, Option<SystemTime>, u64)>;

impl Store {
    pub fn at(root: PathBuf) -> Store {
        Store { root }
    }

    pub fn default_place() -> Option<Store> {
        crate::storage::ui_dir().map(Store::at)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn document(&self) -> PathBuf {
        self.root.join("ui.json")
    }

    fn panels(&self) -> PathBuf {
        self.root.join("panels")
    }

    fn panel_path(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_id(id) {
            return Err(format!("panel \"{id}\": a panel's name is letters, digits, - and _"));
        }
        Ok(self.panels().join(format!("{id}.js")))
    }

    fn panel_data_rel(id: &str) -> Option<String> {
        is_valid_id(id).then(|| format!("data/{id}.json"))
    }

    /// Refuses any symlink along `self.root` or the relative path components inside it so a local
    /// editor of `~/.config/r3/ui/` cannot redirect reads or writes to `~/.config/r3/state.json`.
    fn reject_symlinks(&self, components: &[&str]) -> Result<(), String> {
        let mut cur = self.root.clone();
        if is_symlink(&cur) {
            return Err(format!("Refusing symlinked customization directory {}", cur.display()));
        }
        for part in components {
            cur.push(part);
            if is_symlink(&cur) {
                return Err(format!("Refusing symlinked customization path {}", cur.display()));
            }
        }
        Ok(())
    }

    /// The panel sources there are, by name.
    fn read_sources(&self) -> BTreeMap<String, String> {
        if self.reject_symlinks(&["panels"]).is_err() {
            return BTreeMap::new();
        }
        let Ok(entries) = fs::read_dir(self.panels()) else { return BTreeMap::new() };
        entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if is_symlink(&path) {
                    return None;
                }
                let id = path.file_stem()?.to_str().filter(|id| is_valid_id(id))?.to_owned();
                (path.extension()? == "js").then(|| Some((id, fs::read_to_string(&path).ok()?)))?
            })
            .collect()
    }

    pub fn read_doc(&self) -> Result<UiDoc, Vec<String>> {
        if let Err(err) = self.reject_symlinks(&["ui.json"]) {
            return Err(vec![err]);
        }
        match fs::read_to_string(self.document()) {
            Ok(json) if json.trim().is_empty() => Ok(UiDoc::default()),
            Ok(json) => read_document(&json, self.read_sources(), |theme| {
                named_after(&self.read_history(), theme)
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(UiDoc::default()),
            Err(e) => Err(vec![format!("{}: {e}", self.document().display())]),
        }
    }

    /// Whether the document has a theme that r3 had to find a name for. The next time that could
    /// be another name, so it is better written down.
    pub fn needs_names(&self) -> bool {
        if self.reject_symlinks(&["ui.json"]).is_err() {
            return false;
        }
        let json = fs::read_to_string(self.document()).unwrap_or_default();
        serde_json::from_str::<Value>(&json)
            .is_ok_and(|doc| doc["theme"].is_object() && !doc["theme"]["name"].is_string())
    }

    /// Saves `doc` over `before`, which is what r3 knows to be in the files. Whatever else is in
    /// them someone wrote by hand, and it is kept: returns the copies of what `doc` had to go over.
    pub fn write_doc(&self, before: &UiDoc, doc: &UiDoc) -> Result<Vec<PathBuf>, String> {
        self.reject_symlinks(&["ui.json"])?;
        self.reject_symlinks(&["panels"])?;
        for id in doc.spec.panels.keys().chain(doc.sources.keys()) {
            self.panel_path(id)?;
            self.reject_symlinks(&["panels", &format!("{id}.js")])?;
        }
        let failed = |e: std::io::Error| format!("Couldn’t save r3’s customizations: {e}");
        let mut kept = Vec::new();
        let there = self.read_doc();
        if there.is_err() {
            kept.push(keep_copy(&self.document()).map_err(failed)?);
        }
        for (id, source) in &doc.sources {
            let path = self.panel_path(id)?;
            if let Some(prev_id) = before
                .sources
                .keys()
                .find(|prev| prev.as_str() != id.as_str() && prev.eq_ignore_ascii_case(id))
                && let Ok(prev_path) = self.panel_path(prev_id)
                && self.reject_symlinks(&["panels", &format!("{prev_id}.js")]).is_ok()
                && prev_path.exists()
            {
                let _ = fs::rename(&prev_path, &path);
            }
            let there = fs::read_to_string(&path).ok();
            if there.as_deref() == Some(source) {
                continue;
            }
            if there.is_some()
                && there.as_ref() != before.sources.get(id)
                && !before.sources.iter().any(|(prev_id, prev_src)| {
                    prev_id.eq_ignore_ascii_case(id) && there.as_deref() == Some(prev_src.as_str())
                })
            {
                kept.push(keep_copy(&path).map_err(failed)?);
            }
            write_private_atomic(&path, source.as_bytes()).map_err(failed)?;
        }
        // A file that says the same already keeps the way it was written.
        if self.needs_names() || !there.is_ok_and(|there| there.spec == doc.spec) {
            write_private_atomic(&self.document(), pretty(&doc.spec).as_bytes()).map_err(failed)?;
        }
        // Last, so that a document never names a panel that isn't there.
        for (id, source) in &before.sources {
            let Ok(path) = self.panel_path(id) else {
                continue;
            };
            if self.reject_symlinks(&["panels", &format!("{id}.js")]).is_err() {
                continue;
            }
            // Skip removal on a case-only rename so case-insensitive filesystems keep the file.
            if doc.sources.keys().any(|next_id| next_id.eq_ignore_ascii_case(id)) {
                continue;
            }
            let ours = || fs::read_to_string(&path).is_ok_and(|there| there == *source);
            if ours() {
                fs::remove_file(&path).map_err(failed)?;
            }
        }
        Ok(kept)
    }

    fn read_json<T: Default + serde::de::DeserializeOwned>(&self, name: &str) -> T {
        let parts: Vec<&str> = name.split('/').collect();
        if self.reject_symlinks(&parts).is_err() {
            return T::default();
        }
        fs::read_to_string(self.root.join(name))
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    }

    fn write_json<T: Serialize>(&self, name: &str, value: &T) {
        let parts: Vec<&str> = name.split('/').collect();
        if let Err(err) = self.reject_symlinks(&parts) {
            eprintln!("[r3] couldn't save {name}: {err}");
            return;
        }
        if let Ok(json) = serde_json::to_vec(value)
            && let Err(e) = write_private_atomic(&self.root.join(name), &json)
        {
            eprintln!("[r3] couldn't save {name}: {e}");
        }
    }

    /// Reads only lightweight metadata from `history.json`, skipping up to `MAX_HISTORY` full
    /// `UiDoc` and panel JS snapshots so they aren't pinned in RAM until Undo / Restore.
    pub fn read_history_headers(&self) -> Vec<HistoryHeader> {
        let entries: Vec<Value> = self.read_json("history.json");
        let start = entries.len().saturating_sub(MAX_HISTORY);
        let mut seen_ids = std::collections::BTreeSet::new();
        entries[start..]
            .iter()
            .filter_map(|entry| {
                if !entry.is_object() || !entry.get("before").is_some_and(Value::is_object) {
                    return None;
                }
                let header: HistoryHeader = serde_json::from_value(entry.clone()).ok()?;
                seen_ids.insert(header.id).then_some(header)
            })
            .collect()
    }

    pub fn read_history(&self) -> Vec<Entry> {
        let entries: Vec<Value> = self.read_json("history.json");
        let start = entries.len().saturating_sub(MAX_HISTORY);
        let mut seen_ids = std::collections::BTreeSet::new();
        // One that can't be read doesn't take the others with it. Require object-shaped entries
        // and `before` snapshots so Serde never coerces `before: []` into a default `UiDoc`.
        let mut history: Vec<Entry> = entries[start..]
            .iter()
            .filter_map(|entry| {
                if !entry.is_object() || !entry.get("before").is_some_and(Value::is_object) {
                    return None;
                }
                let parsed: Entry = serde_json::from_value(entry.clone()).ok()?;
                seen_ids.insert(parsed.id).then_some(parsed)
            })
            .collect();
        let names: Vec<Option<String>> = (0..history.len())
            .map(|n| named_after(&history[..n], history[n].before.spec.themes.get(UNNAMED)?))
            .collect();
        for (entry, name) in history.iter_mut().zip(names) {
            entry.before.spec.name_theme(|_| name);
        }
        history
    }

    /// When the history was last written, to notice `r3 ui` doing so.
    pub fn history_stamp(&self) -> Option<(SystemTime, u64)> {
        let meta = fs::metadata(self.root.join("history.json")).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    pub fn write_history(&self, history: &mut Vec<Entry>) {
        let extra = history.len().saturating_sub(MAX_HISTORY);
        history.drain(..extra);
        self.write_json("history.json", history);
    }

    pub fn read_threads(&self) -> Threads {
        self.read_json("threads.json")
    }

    pub fn write_threads(&self, threads: &mut Threads) {
        // The ids are random, so which old ones go doesn't matter; an applied one is kept longest.
        for fate in [Fate::Seen, Fate::Failed, Fate::Undone, Fate::Applied] {
            while threads.changes.len() > MAX_RECORDS
                && let Some(id) =
                    threads.changes.iter().find(|(_, f)| **f == fate).map(|(id, _)| id.clone())
            {
                threads.changes.remove(&id);
            }
        }
        let Threads { linked, asks, changes, failures, .. } = &mut *threads;
        failures.retain(|id, _| changes.get(id) == Some(&Fate::Failed));
        asks.retain(|thread, _| linked.contains_key(thread));
        for asks in asks.values_mut() {
            asks.drain(..asks.len().saturating_sub(MAX_ASKS));
        }
        self.write_json("threads.json", threads);
    }

    pub fn is_off(&self) -> bool {
        self.root.join("off").exists()
    }

    pub fn set_off(&self, off: bool) -> Result<(), String> {
        let path = self.root.join("off");
        let done = if off {
            write_private_atomic(&path, b"r3 looks as it ships while this file is here.\n")
        } else if path.exists() {
            fs::remove_file(&path)
        } else {
            Ok(())
        };
        done.map_err(|e| format!("Couldn’t save r3’s customizations: {e}"))
    }

    /// Reads persisted panel data only when the saved code hash matches `source`, so replacement
    /// panel code under the same ID never silently inherits an earlier implementation's state.
    pub fn read_panel_data_for_source(&self, id: &str, source: &str) -> Map<String, Value> {
        let Some(rel) = Self::panel_data_rel(id) else {
            return Map::new();
        };
        let expected = super::permission::fingerprint(source);
        let raw: Map<String, Value> = self.read_json(&rel);
        if raw.get("codeHash").and_then(Value::as_str) == Some(expected.as_str()) {
            raw.get("data")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        } else {
            Map::new()
        }
    }

    pub fn write_panel_data_for_source(&self, id: &str, source: &str, data: &Map<String, Value>) {
        let Some(rel) = Self::panel_data_rel(id) else {
            return;
        };
        let mut wrapped = Map::new();
        wrapped.insert(
            "codeHash".to_owned(),
            Value::String(super::permission::fingerprint(source)),
        );
        wrapped.insert("data".to_owned(), Value::Object(data.clone()));
        self.write_json(&rel, &wrapped);
    }

    /// The files someone else may edit, as they are now.
    pub fn stamp(&self) -> Stamp {
        let mut files = vec![self.document(), self.root.join("off")];
        if let Ok(entries) = fs::read_dir(self.panels()) {
            files.extend(entries.flatten().map(|e| e.path()));
        }
        files.sort();
        files
            .into_iter()
            .map(|path| {
                let meta = fs::metadata(&path).ok();
                let changed = meta.as_ref().and_then(|m| m.modified().ok());
                (path, changed, meta.map_or(0, |m| m.len()))
            })
            .collect()
    }
}

fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Copies the file at `path` beside it, under a name that isn't taken and that r3 doesn't read.
fn keep_copy(path: &Path) -> std::io::Result<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let free = (1..).map(|n| path.with_file_name(format!("{name}.kept-{n}"))).find(|p| !p.exists());
    let copy = free.unwrap_or_else(|| path.with_file_name(format!("{name}.kept")));
    write_private_atomic(&copy, &fs::read(path)?)?;
    Ok(copy)
}

pub fn pretty(spec: &UiSpec) -> String {
    serde_json::to_string_pretty(spec).unwrap_or_default() + "\n"
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::custom::spec::Change;

    /// A folder of its own under the system's temporary one, removed afterwards.
    pub struct TempStore(pub Store);

    impl TempStore {
        pub fn new() -> TempStore {
            let name = format!("r3-ui-test-{}", uuid::Uuid::new_v4());
            TempStore(Store::at(std::env::temp_dir().join(name)))
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.0.root());
        }
    }

    fn doc(json: &str, panels: &[(&str, &str)]) -> UiDoc {
        let mut change = Change::parse(json).unwrap();
        change.sources = panels.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
        change.apply_to(&UiDoc::default()).unwrap()
    }

    #[test]
    fn a_document_is_read_back_as_written() {
        let store = TempStore::new();
        assert_eq!(store.0.read_doc(), Ok(UiDoc::default()), "nothing yet");
        let one = doc(
            r##"{"theme":{"accent":"#d97706"},"panels":{"clock":{"place":"statusbar"},"b":{"place":"page"}}}"##,
            &[("clock", "// a"), ("b", "// b")],
        );
        let nothing = UiDoc::default();
        assert_eq!(store.0.write_doc(&nothing, &one), Ok(Vec::new()));
        assert_eq!(store.0.read_doc().as_ref(), Ok(&one));
        let stamp = store.0.stamp();
        assert_eq!(store.0.stamp(), stamp, "reading changes nothing");

        let two = doc(r#"{"panels":{"clock":{"place":"toolbar"}}}"#, &[("clock", "// longer")]);
        assert_eq!(store.0.write_doc(&one, &two), Ok(Vec::new()));
        assert_eq!(store.0.read_doc().as_ref(), Ok(&two));
        assert_ne!(store.0.stamp(), stamp);
        assert!(!store.0.root().join("panels/b.js").exists(), "a removed panel's file goes too");
    }

    #[test]
    fn a_broken_edit_says_what_is_wrong() {
        let store = TempStore::new();
        write_private_atomic(&store.0.document(), br#"{"theme":{"canvas":"nope"}}"#).unwrap();
        let errors = store.0.read_doc().expect_err("broken");
        assert!(errors[0].contains("\"nope\" is not a color"), "{errors:?}");
        // A panel file nobody placed is a draft.
        write_private_atomic(&store.0.panels().join("draft.js"), b"x").unwrap();
        write_private_atomic(&store.0.document(), b"{}").unwrap();
        assert!(store.0.read_doc().is_ok_and(|d| d.is_empty()));
    }

    #[test]
    fn what_someone_wrote_by_hand_is_kept() {
        let store = TempStore::new();
        let write = |name: &str, words: &str| {
            write_private_atomic(&store.0.root().join(name), words.as_bytes()).unwrap();
        };
        let read = |name: &str| fs::read_to_string(store.0.root().join(name)).ok();
        let clock = doc(r#"{"panels":{"clock":{"place":"statusbar"}}}"#, &[("clock", "// ours")]);
        store.0.write_doc(&UiDoc::default(), &clock).unwrap();
        write("panels/draft.js", "// not placed yet");
        write("panels/notes.js", "// theirs");
        write("ui.json", "{ \"theme\": oops");

        // A change that places a panel under a name that has a draft, and takes the clock away.
        let notes = doc(r#"{"panels":{"notes":{"place":"page"}}}"#, &[("notes", "// new")]);
        let kept = store.0.write_doc(&clock, &notes).unwrap();
        assert_eq!(kept.len(), 2, "{kept:?}");
        assert_eq!(read("ui.json.kept-1").as_deref(), Some("{ \"theme\": oops"));
        assert_eq!(read("panels/notes.js.kept-1").as_deref(), Some("// theirs"));
        assert_eq!(read("panels/draft.js").as_deref(), Some("// not placed yet"));
        assert_eq!(read("panels/clock.js"), None, "r3 wrote that one");
        assert_eq!(store.0.read_doc().as_ref(), Ok(&notes));

        // One edited by hand in the meantime stays, though it isn't in use any more.
        write("panels/notes.js", "// better");
        store.0.write_doc(&notes, &UiDoc::default()).unwrap();
        assert_eq!(read("panels/notes.js").as_deref(), Some("// better"));
        write("ui.json", "[]");
        store.0.write_doc(&UiDoc::default(), &UiDoc::default()).unwrap();
        assert_eq!(read("ui.json.kept-2").as_deref(), Some("[]"), "an older copy isn't lost");
    }

    #[test]
    fn history_and_threads_stay_bounded() {
        let store = TempStore::new();
        let entry = |id: u64| Entry {
            id,
            name: id.to_string(),
            at: 0,
            change: None,
            before: UiDoc::default(),
            theme: None,
        };
        let mut history: Vec<Entry> = (0..60).map(entry).collect();
        store.0.write_history(&mut history);
        let read = store.0.read_history();
        assert_eq!((read.len(), read[0].id, read[39].id), (40, 20, 59), "the oldest go");

        let mut threads = Threads::default();
        for i in 0..700 {
            let fate = if i % 2 == 0 { Fate::Applied } else { Fate::Seen };
            threads.changes.insert(format!("m{i}#0"), fate);
        }
        store.0.write_threads(&mut threads);
        let read = store.0.read_threads();
        assert_eq!(read.changes.len(), 600);
        assert_eq!(read.changes.values().filter(|f| **f == Fate::Applied).count(), 350);
    }

    #[test]
    fn off_is_a_file() {
        let store = TempStore::new();
        assert!(!store.0.is_off());
        store.0.set_off(true).unwrap();
        assert!(store.0.is_off());
        store.0.set_off(false).unwrap();
        store.0.set_off(false).unwrap();
        assert!(!store.0.is_off());
    }

    #[test]
    fn panel_storage_and_history_reject_path_traversal_symlinks_and_protected_rules() {
        let base = std::env::temp_dir().join(format!("r3-ui-boundary-{}", uuid::Uuid::new_v4()));
        let ui_root = base.join("ui");
        fs::create_dir_all(ui_root.join("panels")).unwrap();
        fs::create_dir_all(ui_root.join("data")).unwrap();
        let state_file = base.join("state.json");
        let original_state = r#"{"secret":"do-not-leak","panelPermissions":{"fullAccess":false}}"#;
        write_private_atomic(&state_file, original_state.as_bytes()).unwrap();

        let store = Store::at(ui_root.clone());

        // 1. Direct read/write of panel data with traversal IDs cannot reach sibling state.json.
        assert!(store.read_panel_data_for_source("../../state", "// src").is_empty());
        let mut forged = Map::new();
        forged.insert("pwned".to_owned(), Value::Bool(true));
        store.write_panel_data_for_source("../../state", "// src", &forged);
        assert_eq!(fs::read_to_string(&state_file).unwrap(), original_state);

        // 1b. Even with a valid panel ID, a symlink inside `ui/data/` cannot reach state.json.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&state_file, ui_root.join("data/clock.json")).unwrap();
            assert!(store.read_panel_data_for_source("clock", "// src").is_empty());
            store.write_panel_data_for_source("clock", "// src", &forged);
            assert_eq!(fs::read_to_string(&state_file).unwrap(), original_state);
            let _ = fs::remove_file(ui_root.join("data/clock.json"));
        }

        // 2. UiDoc::validate rejects invalid IDs and orphan sources; write_doc refuses invalid IDs.
        let mut bad_sources_doc = UiDoc::default();
        bad_sources_doc.sources.insert("../../state".to_owned(), "// evil".to_owned());
        assert!(bad_sources_doc.validate().is_err());
        assert!(store.write_doc(&UiDoc::default(), &bad_sources_doc).is_err());
        assert!(!base.join("state.js").exists());

        let mut orphan_doc = UiDoc::default();
        orphan_doc.sources.insert("orphan".to_owned(), "// unplaced".to_owned());
        assert!(orphan_doc.validate().is_err());

        // 3. write_doc cleanup never deletes files outside `panels/` and preserves case-only renames.
        let outside_js = base.join("keep.js");
        write_private_atomic(&outside_js, b"// keep").unwrap();
        let mut corrupt_before = UiDoc::default();
        corrupt_before.sources.insert("../../keep".to_owned(), "// keep".to_owned());
        store.write_doc(&corrupt_before, &UiDoc::default()).unwrap();
        assert_eq!(fs::read_to_string(&outside_js).unwrap(), "// keep");

        let upper = doc(r#"{"panels":{"Clock":{"place":"statusbar"}}}"#, &[("Clock", "// same")]);
        let lower = doc(r#"{"panels":{"clock":{"place":"statusbar"}}}"#, &[("clock", "// same")]);
        store.write_doc(&UiDoc::default(), &upper).unwrap();
        store.write_doc(&upper, &lower).unwrap();
        assert!(store.read_doc().is_ok(), "case-only panel rename must not delete panel source");

        // 3b. Case-colliding panel IDs within one document are rejected.
        let mut colliding = doc(
            r#"{"panels":{"Clock":{"place":"statusbar"}}}"#,
            &[("Clock", "// a")],
        );
        colliding
            .spec
            .panels
            .insert("clock".to_owned(), colliding.spec.panels["Clock"].clone());
        colliding.sources.insert("clock".to_owned(), "// b".to_owned());
        assert!(colliding.validate().is_err());

        // 4. Malformed `before: []` is skipped, while an invalid latest history entry errors cleanly
        // on Undo instead of silently jumping back to an older entry and deleting history.
        let tampered_history = serde_json::json!([
            {
                "id": 1,
                "name": "legit",
                "at": 100,
                "before": {
                    "spec": { "theme": { "accent": "#2563eb" } },
                    "sources": {}
                }
            },
            {
                "id": 99,
                "name": "array-before",
                "at": 101,
                "before": []
            },
            {
                "id": 2,
                "name": "traversal",
                "at": 102,
                "before": {
                    "spec": { "panels": { "../../state": { "place": "statusbar" } } },
                    "sources": { "../../state": "r3.save({ pwned: true });" }
                }
            },
            {
                "id": 3,
                "name": "protected-bypass",
                "at": 103,
                "before": {
                    "spec": {
                        "rules": {
                            "hide-settings": {
                                "match": "settings",
                                "set": { "hide": true }
                            }
                        }
                    },
                    "sources": {}
                }
            }
        ]);
        write_private_atomic(
            &ui_root.join("history.json"),
            tampered_history.to_string().as_bytes(),
        )
        .unwrap();

        let entries = store.read_history();
        assert_eq!(entries.iter().map(|e| e.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(store.read_history_headers().len(), 3);

        // 5. Custom::undo rejects the invalid latest entry without silently undoing entry 1 or
        // rewriting history.json, and never touches sibling state.json.
        let mut custom = crate::custom::Custom::new(Some(store.clone()));
        let err = custom.undo().expect_err("invalid latest history entry must error");
        assert!(err.contains("protected-bypass"), "error must name the entry: {err}");
        assert_eq!(store.read_history().len(), 3, "history must not be silently truncated");
        assert!(!base.join("state.js").exists());
        assert_eq!(fs::read_to_string(&state_file).unwrap(), original_state);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn panel_data_is_isolated_by_panel_source_fingerprint() {
        let base = std::env::temp_dir().join(format!("r3-panel-data-hash-{}", uuid::Uuid::new_v4()));
        let store = Store::at(base.clone());
        let src_v1 = "module.exports = { render() { return null; } }; // v1";
        let src_v2 = "module.exports = { render() { return null; } }; // v2";
        let mut data = Map::new();
        data.insert("note".to_owned(), Value::String("private-v1".to_owned()));

        store.write_panel_data_for_source("notes", src_v1, &data);
        assert_eq!(
            store.read_panel_data_for_source("notes", src_v1).get("note"),
            Some(&Value::String("private-v1".to_owned()))
        );
        assert!(
            store.read_panel_data_for_source("notes", src_v2).is_empty(),
            "replacement panel source must not inherit prior code's persisted data"
        );

        let _ = fs::remove_dir_all(&base);
    }
}

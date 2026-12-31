#![forbid(unsafe_code)]

//! Changing r3's own interface by asking an agent for it.
//!
//! The user asks with `/ui`. r3 adds a guide and what is on screen to the message ([`guide`]), the
//! agent answers with fenced blocks ([`fences`]), and the change in them is checked ([`spec`]),
//! applied to the running window (`ui::custom`) and saved ([`store`]). The change travels in the
//! reply itself, so it works the same when the agent runs on another machine.

pub mod cli;
pub mod color;
pub mod command;
#[cfg(any(test, debug_assertions))]
pub mod demo;
pub mod fences;
pub mod guide;
pub mod net;
pub mod pattern;
pub mod permission;
pub mod protect;
pub mod shortcut;
pub mod spec;
pub mod store;
pub mod theme;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime};

use rune::{TextEdit, Waker};

use crate::protocol::epoch_secs_now;
use crate::ui::custom::Look;
use crate::ui::custom::panels::Panels;
use shortcut::Shortcut;
use spec::UiDoc;
use store::{HistoryHeader, MAX_HISTORY, Stamp, Store, Threads};

/// The icons a customization can name.
pub use crate::ui::custom::icons::ICON_NAMES;

/// A request made in Settings that waits for its new thread.
pub struct PendingAsk {
    pub request: String,
    pub since: Instant,
    /// The draft it goes to, once there is one.
    pub thread: Option<String>,
}

/// The user's customizations, and what is needed to change them.
pub struct Custom {
    store: Option<Store>,
    pub doc: UiDoc,
    /// Whether r3 is to look as it ships for now.
    pub off: bool,
    /// What was in use before each change, oldest first. Full `before: UiDoc` snapshots stay on
    /// disk in `history.json` when a [`Store`] is attached, keeping only lightweight headers in RAM.
    pub history: Vec<HistoryHeader>,
    pub threads: Threads,
    /// `doc`, ready to be applied. Plain while `off`.
    pub look: Rc<Look>,
    pub panels: Panels,
    pub shortcuts: Vec<(Shortcut, String)>,
    /// Fingerprint of the active shortcut map; changes invalidate shortcut URL grants.
    pub shortcuts_fingerprint: String,
    /// What is wrong with the files, while an edit to them can't be used.
    pub disk_errors: Vec<String>,
    /// Copies of files edited by hand that a change was written over, until the user is told.
    pub kept: Vec<PathBuf>,
    /// How often `look` was made anew.
    pub looks: u64,
    /// The panel shown as a page.
    pub page: Option<String>,
    pub inputs: HashMap<String, TextEdit>,
    /// The field in Settings to ask for a change.
    pub ask: TextEdit,
    /// What r3 began that field with, for the user to finish.
    pub ask_began: String,
    pub pending_ask: Option<PendingAsk>,
    /// The theme that was just deleted in Settings, which offers to undo that.
    pub deleted_theme: Option<String>,
    pub picking: bool,
    /// The element the pointer is over while picking one: its key and where it is.
    pub picked: Option<(String, [f32; 4])>,
    /// What each page last showed, for the agent.
    pub outlines: RefCell<BTreeMap<&'static str, String>>,
    pub outline_at: Cell<Option<Instant>>,
    /// How far each thread was read for changes.
    pub read_to: HashMap<String, u64>,
    /// The replies whose changes are all in `threads`, and how long each was then.
    pub read: HashMap<String, usize>,
    /// What went wrong in each thread that its agent wasn't told yet.
    pub untold: HashMap<String, Vec<String>>,
    /// The keys each thread's agent was told of.
    pub told_keys: HashMap<String, HashSet<String>>,
    /// The changes whose source is shown in the timeline.
    pub opened: BTreeSet<String>,
    stamp: Stamp,
    /// When r3 last read or wrote the history.
    history_stamp: Option<(SystemTime, u64)>,
    watch: Option<Receiver<()>>,
    /// The theme font overrides last sent to the window, to notice changes without allocating.
    pub fonts: Option<(Option<String>, Option<String>)>,
    /// The widths asked of the thread list and the right panel, to notice when they change.
    pub widths: [Option<f32>; 2],
}

impl Custom {
    pub fn new(store: Option<Store>) -> Custom {
        let mut custom = Custom {
            doc: UiDoc::default(),
            off: false,
            history: Vec::new(),
            threads: Threads::default(),
            look: Rc::new(Look::plain()),
            panels: Panels::default(),
            shortcuts: Vec::new(),
            shortcuts_fingerprint: String::new(),
            disk_errors: Vec::new(),
            kept: Vec::new(),
            looks: 0,
            page: None,
            inputs: HashMap::new(),
            ask: TextEdit::new(""),
            ask_began: String::new(),
            pending_ask: None,
            deleted_theme: None,
            picking: false,
            picked: None,
            outlines: RefCell::default(),
            outline_at: Cell::new(None),
            read_to: HashMap::new(),
            read: HashMap::new(),
            untold: HashMap::new(),
            told_keys: HashMap::new(),
            opened: BTreeSet::new(),
            stamp: Stamp::new(),
            history_stamp: None,
            watch: None,
            fonts: None,
            widths: [None; 2],
            store,
        };
        if let Some(store) = &custom.store {
            custom.off = store.is_off();
            custom.history = store.read_history_headers();
            custom.threads = store.read_threads();
            match store.read_doc() {
                Ok(doc) => custom.doc = doc,
                Err(errors) => custom.disk_errors = errors,
            }
            if custom.disk_errors.is_empty()
                && store.needs_names()
                && let Err(why) = store.write_doc(&custom.doc, &custom.doc)
            {
                eprintln!("[r3] {why}");
            }
            custom.stamp = store.stamp();
            custom.history_stamp = store.history_stamp();
        }
        custom.refresh();
        custom
    }

    /// Has the window follow `doc` and `off`.
    pub fn refresh(&mut self) {
        let doc = if self.off { UiDoc::default() } else { self.doc.clone() };
        self.shortcuts = doc
            .spec
            .shortcuts
            .iter()
            .filter_map(|(keys, command)| Some((shortcut::parse(keys).ok()?, command.clone())))
            .collect();
        self.shortcuts_fingerprint = if doc.spec.shortcuts.is_empty() {
            String::new()
        } else {
            let serialized = serde_json::to_string(&doc.spec.shortcuts).unwrap_or_default();
            permission::fingerprint(&serialized)
        };
        self.panels.follow(&doc, self.store.as_ref());
        if self.page.as_ref().is_some_and(|id| !doc.spec.panels.contains_key(id)) {
            self.page = None;
        }
        self.looks += 1;
        self.look = Rc::new(if doc.is_plain() { Look::plain() } else { Look::new(doc.spec) });
    }

    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Writes `doc` to the files and has it take the place of what is in use, which is returned.
    fn put(&mut self, doc: UiDoc) -> Result<UiDoc, String> {
        if let Err(errors) = doc.validate() {
            return Err(format!("That can’t be done: {}.", errors.join("; ")));
        }
        if let Some(store) = &self.store {
            self.kept.extend(store.write_doc(&self.doc, &doc)?);
            self.stamp = store.stamp();
        }
        self.disk_errors.clear();
        Ok(std::mem::replace(&mut self.doc, doc))
    }

    /// Puts `doc` in use, keeping what was there so that it can be undone. `doc` has to be made of
    /// what is in the files, so [`Self::reread`] comes before.
    pub fn adopt(
        &mut self,
        doc: UiDoc,
        name: &str,
        change: Option<&str>,
        at: i64,
    ) -> Result<(), String> {
        let before = self.put(doc)?;
        if let Some(store) = &self.store {
            let mut full = store.read_history();
            store::record(&mut full, name, at, change, before, &self.doc);
            store.write_history(&mut full);
            self.history_stamp = store.history_stamp();
            self.history = full.into_iter().map(HistoryHeader::from_disk_entry).collect();
        } else {
            let id = self.history.last().map_or(1, |e| e.id + 1);
            self.history.push(HistoryHeader::in_memory(id, name, at, change, before, &self.doc));
            let extra = self.history.len().saturating_sub(MAX_HISTORY);
            if extra > 0 {
                self.history.drain(..extra);
            }
        }
        self.refresh();
        Ok(())
    }

    /// Loads the `UiDoc` that was in use before history entry `id` (from disk when backed by a
    /// [`Store`], or from the in-memory snapshot in tests).
    pub fn load_before(&self, id: u64) -> Option<UiDoc> {
        if let Some(store) = &self.store {
            store.read_history().into_iter().find(|e| e.id == id).map(|e| e.before)
        } else {
            self.history.iter().find(|e| e.id == id).and_then(|e| e.before.clone())
        }
    }

    /// Goes back to before the last change. Returns that change.
    pub fn undo(&mut self) -> Result<Option<HistoryHeader>, String> {
        // Files that can't be read don't say which theme is in use.
        let known = self.disk_errors.is_empty();
        let entry = if let Some(store) = self.store.clone() {
            let mut full = store.read_history();
            let Some(entry) = full.pop() else {
                self.history.clear();
                return Ok(None);
            };
            let target = if known { entry.undone(&self.doc) } else { entry.before.clone() };
            if let Err(errors) = target.validate() {
                return Err(format!("Couldn’t undo “{}”: {}.", entry.name, errors.join("; ")));
            }
            self.put(target)?;
            store.write_history(&mut full);
            self.history_stamp = store.history_stamp();
            self.history = full.into_iter().map(HistoryHeader::from_disk_entry).collect();
            HistoryHeader::from_disk_entry(entry)
        } else {
            let Some(entry) = self.history.last().cloned() else { return Ok(None) };
            let target = if known {
                entry.undone(&self.doc)
            } else {
                entry.before.clone()
            }
            .unwrap_or_default();
            self.put(target)?;
            self.history.pop();
            entry
        };
        if let Some(change) = &entry.change {
            self.threads.changes.insert(change.clone(), store::Fate::Undone);
            self.save_threads();
        }
        self.refresh();
        Ok(Some(entry))
    }

    /// Puts the saved theme `name` in use, or r3's own. Nothing about it is changed, so there is
    /// nothing to undo. Returns whether there is such a theme.
    pub fn use_theme(&mut self, name: Option<&str>) -> bool {
        self.reread(epoch_secs_now());
        let mut doc = self.doc.clone();
        if !doc.spec.use_theme(name) {
            return false;
        }
        if doc != self.doc {
            // An edit that can't be used yet isn't worth writing over for this.
            let written =
                if self.disk_errors.is_empty() { self.put(doc.clone()).map(drop) } else { Ok(()) };
            if let Err(why) = written {
                eprintln!("[r3] {why}");
            }
            self.doc = doc;
            self.refresh();
        }
        true
    }

    pub fn set_off(&mut self, off: bool) -> Result<(), String> {
        if let Some(store) = &self.store {
            store.set_off(off)?;
            self.stamp = store.stamp();
        }
        self.off = off;
        self.refresh();
        Ok(())
    }

    pub fn forget_thread(&mut self, thread_id: &str) {
        self.read_to.remove(thread_id);
        self.told_keys.remove(thread_id);
        self.untold.remove(thread_id);
    }

    pub fn save_threads(&mut self) {
        let panels = &self.doc.spec.panels;
        self.threads.authors.retain(|panel, _| panels.contains_key(panel));
        if let Some(store) = &self.store {
            store.write_threads(&mut self.threads);
        }
    }

    /// Notices edits to the files by someone else: the user, or an agent on this machine.
    pub fn watch(&mut self, waker: Waker) {
        let Some(store) = self.store.clone() else { return };
        let (tx, rx) = channel();
        self.watch = Some(rx);
        let spawned = std::thread::Builder::new().name("r3-ui-watch".to_owned()).spawn(move || {
            let look = || (store.stamp(), store.history_stamp());
            let mut last = look();
            loop {
                std::thread::sleep(Duration::from_millis(700));
                let mut now = look();
                if now != last {
                    // Whoever is at it may have more than one file to write.
                    loop {
                        std::thread::sleep(Duration::from_millis(120));
                        let then = std::mem::replace(&mut now, look());
                        if now == then {
                            break;
                        }
                    }
                    last = now;
                    if tx.send(()).is_err() {
                        return;
                    }
                    waker();
                }
            }
        });
        if let Err(e) = spawned {
            eprintln!("[r3] not watching the customization files: {e}");
        }
    }

    /// Takes up an edit to the files. Returns whether anything changed.
    pub fn take_edits(&mut self, at: i64) -> bool {
        let told = self.watch.as_ref().is_some_and(|rx| rx.try_iter().count() > 0);
        if !told {
            return false;
        }
        self.reread(at)
    }

    /// Reads the files if someone else wrote to them since r3 did.
    pub fn reread(&mut self, at: i64) -> bool {
        let Some(store) = self.store.clone() else { return false };
        let (stamp, history) = (store.stamp(), store.history_stamp());
        // `r3 ui` keeps the history itself, so what it did is in there already.
        let recorded = history.is_some() && history != self.history_stamp;
        if stamp == self.stamp && !recorded {
            return false;
        }
        self.stamp = stamp;
        if recorded {
            self.history_stamp = history;
            self.take_history(store.read_history_headers());
        }
        let off = store.is_off();
        let was_off = std::mem::replace(&mut self.off, off);
        match store.read_doc() {
            Ok(doc) if doc != self.doc => {
                if let Err(errors) = self.panels.check(&doc) {
                    self.disk_errors = errors;
                } else if recorded {
                    self.doc = doc;
                    self.disk_errors.clear();
                    self.refresh();
                } else if let Err(e) = self.adopt(doc, store::EDITED, None, at) {
                    self.disk_errors = vec![e];
                }
            }
            Ok(_) => self.disk_errors.clear(),
            // What was there stays in use.
            Err(errors) => self.disk_errors = errors,
        }
        if was_off != off {
            self.refresh();
        }
        true
    }

    /// Takes up a history someone else wrote. The changes that aren't in it any more were undone.
    fn take_history(&mut self, history: Vec<HistoryHeader>) {
        let first = history.first().map_or(0, |e| e.id);
        let before = std::mem::replace(&mut self.history, history);
        for entry in before.into_iter().filter(|e| e.id >= first) {
            let Some(change) = entry.change else { continue };
            if !self.history.iter().any(|e| e.change.as_ref() == Some(&change)) {
                self.threads.changes.insert(change, store::Fate::Undone);
            }
        }
        self.save_threads();
    }

    /// Whether the user is typing in a field of a panel.
    pub fn is_typing(&self) -> bool {
        self.inputs.iter().any(|(id, edit)| edit.focused && self.panels.shows_field(id))
    }

    pub fn is_linked(&self, thread: &str) -> bool {
        self.threads.linked.contains_key(thread)
    }

    /// Notes that the message `id` in `thread` asked for a change with `/ui`, so that the replies to
    /// it are applied. Any other message ends that.
    pub fn note_message(&mut self, thread: &str, id: &str, asked: bool) {
        let Some(told) = self.threads.linked.get_mut(thread) else { return };
        told.asked = asked;
        let asks = self.threads.asks.entry(thread.to_owned()).or_default();
        // A queued message can be edited into one that doesn't ask any more.
        asks.retain(|known| known != id);
        if asked && !id.is_empty() {
            asks.push(id.to_owned());
        }
    }

    /// Whether the message `id` in `thread` asked for a change with `/ui`.
    pub fn was_asked(&self, thread: &str, id: &str) -> bool {
        self.threads.asks.get(thread).is_some_and(|asks| asks.iter().any(|known| known == id))
    }

    /// Whether the agent in `thread` wrote the code the panel `id` runs now.
    pub fn wrote_panel(&self, thread: &str, id: &str) -> bool {
        let author = self.threads.authors.get(id);
        author.zip(self.doc.sources.get(id)).is_some_and(|((by, code), source)| {
            by == thread && *code == permission::fingerprint(source)
        })
    }

    /// Has the next message in `thread` bring everything along again.
    pub fn forget_told(&mut self, thread: &str) {
        if let Some(told) = self.threads.linked.get_mut(thread) {
            *told = store::Told::default();
        }
    }

    /// Changes whenever a card in the timeline would look different.
    pub fn cards_version(&self) -> u64 {
        if self.threads.changes.is_empty()
            && self.opened.is_empty()
            && self.threads.failures.is_empty()
            && !self.look.has_rules()
            && self.history.is_empty()
        {
            return 0;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (id, fate) in &self.threads.changes {
            (id, *fate as u8).hash(&mut h);
        }
        for id in &self.opened {
            id.hash(&mut h);
        }
        for (id, why) in &self.threads.failures {
            (id, why).hash(&mut h);
        }
        self.look.hash_unmet(&mut h);
        self.history.last().map(|e| e.id).hash(&mut h);
        h.finish()
    }
}

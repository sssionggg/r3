#![forbid(unsafe_code)]

//! A thread's terminals: which there are, the one on screen, the links in it, and the project's
//! scripts, which run in them.
//!
//! r3 draws one terminal at a time. Showing another one attaches to it, and the server sends what
//! it printed so far.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::Tx;
use uuid::Uuid;

use super::types::ParsedFileLink;
use super::{ActiveModal, AppState, TerminalCommand};
use crate::client::{ClientCommand, TerminalAttach};
use crate::protocol::{
    ProjectScript, TerminalListNews, TerminalSummary, address_to_open, terminal_label,
    terminal_number,
};
use crate::terminal_links::{LinkText, links_at};

/// The terminal a thread starts with.
const FIRST: &str = "term-1";
/// How long after a command was typed its terminal counts as busy. The server looks every second.
const STARTS_WITHIN: Duration = Duration::from_secs(3);
/// A press that moves less than this is a click.
const MIN_TRAVEL: f32 = 3.0;

#[derive(Debug, Default)]
pub struct Terminals {
    /// What the server lists, by thread. `None` until it has said, which older servers never do.
    listed: Option<HashMap<String, Vec<TerminalSummary>>>,
    /// The threads and terminals that were opened here and that the server doesn't list yet.
    opened: Vec<(String, String)>,
    /// Those that are being closed, until the server says they are gone.
    closing: HashSet<(String, String)>,
    /// The terminal last looked at in each thread.
    shown: HashMap<String, String>,
    /// Which terminal of `terminal_attached_thread` is attached.
    attached: Option<String>,
    /// The terminal that a command was typed into last, and when.
    typed: Option<(String, String, Instant)>,
    /// The cell under the pointer.
    pointer: Option<(u16, u16)>,
    link: Option<TerminalLink>,
    /// The key that opens links is held.
    follow: bool,
    /// The link that is being pressed.
    pressed: Option<TerminalLink>,
}

/// What pressing a link in the terminal opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalTarget {
    Url(String),
    File(ParsedFileLink),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLink {
    pub target: TerminalTarget,
    /// Its place on screen: a row, and the first and last column on it.
    pub cells: Vec<(u16, u16, u16)>,
}

impl TerminalLink {
    /// What it opens, in words. A program can print any text over a link.
    pub fn opens(&self) -> String {
        match &self.target {
            TerminalTarget::Url(url) => url.clone(),
            TerminalTarget::File(file) => match file.start_line {
                Some(line) => format!("{}:{line}", file.path),
                None => file.path.clone(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalTabState {
    /// Not heard of yet.
    Unknown,
    Idle,
    Busy,
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TerminalTab {
    pub id: String,
    pub label: String,
    pub state: TerminalTabState,
    pub on_screen: bool,
}

impl Terminals {
    fn summary(&self, thread: &str, id: &str) -> Option<&TerminalSummary> {
        self.listed.as_ref()?.get(thread)?.iter().find(|t| t.terminal_id == id)
    }

    fn is_closing(&self, thread: &str, id: &str) -> bool {
        self.closing.iter().any(|(t, i)| t == thread && i == id)
    }

    fn forget(&mut self, thread: &str, id: &str) {
        self.opened.retain(|(t, i)| t != thread || i != id);
        if self.shown.get(thread).is_some_and(|shown| shown == id) {
            self.shown.remove(thread);
        }
    }

    pub(super) fn forget_thread(&mut self, thread_id: &str) {
        if let Some(listed) = self.listed.as_mut() {
            listed.remove(thread_id);
        }
        self.opened.retain(|(t, _)| t != thread_id);
        self.closing.retain(|(t, _)| t != thread_id);
        self.shown.remove(thread_id);
    }

    fn hear(&mut self, news: TerminalListNews) {
        match news {
            TerminalListNews::All(all) => {
                let mut listed: HashMap<String, Vec<TerminalSummary>> = HashMap::new();
                for terminal in all {
                    listed.entry(terminal.thread_id.clone()).or_default().push(terminal);
                }
                self.listed = Some(listed);
                self.opened.clear();
                // It comes with a new connection, and one that is still there wasn't closed.
                self.closing.clear();
            }
            TerminalListNews::Changed(terminal) => {
                self.opened.retain(|(t, i)| *t != terminal.thread_id || *i != terminal.terminal_id);
                let listed = self.listed.get_or_insert_default();
                let of_thread = listed.entry(terminal.thread_id.clone()).or_default();
                match of_thread.iter_mut().find(|t| t.terminal_id == terminal.terminal_id) {
                    Some(known) => *known = terminal,
                    None => of_thread.push(terminal),
                }
            }
            TerminalListNews::Gone { thread_id, terminal_id } => {
                if let Some(listed) = self.listed.as_mut()
                    && let Some(of_thread) = listed.get_mut(&thread_id)
                {
                    of_thread.retain(|t| t.terminal_id != terminal_id);
                    if of_thread.is_empty() {
                        listed.remove(&thread_id);
                    }
                }
                self.forget(&thread_id, &terminal_id);
                self.closing.remove(&(thread_id, terminal_id));
            }
        }
    }
}

/// `path` as seen from `base`, without the `..` in it.
fn join_path(base: &str, path: &str) -> String {
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    // Neither `~` nor `C:` is in a folder.
    let root = if base.starts_with('/') { "/" } else { "" };
    format!("{root}{}", parts.join("/"))
}

impl AppState {
    /// The id of the terminal attached to, or last attached to.
    pub fn attached_terminal(&self) -> &str {
        self.terminals.attached.as_deref().unwrap_or(FIRST)
    }

    fn is_attached_to(&self, thread: &str, id: &str) -> bool {
        self.terminal_attached_thread.as_deref() == Some(thread) && self.attached_terminal() == id
    }

    fn terminal_ids(&self, thread: &str) -> Vec<String> {
        let listed = self.terminals.listed.as_ref().and_then(|l| l.get(thread)).into_iter().flatten();
        let opened = self.terminals.opened.iter().filter(|(t, _)| t == thread);
        let mut ids: Vec<String> = listed
            .map(|t| &t.terminal_id)
            .chain(opened.map(|(_, id)| id))
            .filter(|id| !self.terminals.is_closing(thread, id))
            .cloned()
            .collect();
        // One that another device closed stays as long as it is on screen.
        if self.terminal_attached_thread.as_deref() == Some(thread) {
            ids.push(self.attached_terminal().to_owned());
        }
        ids.sort_by(|a, b| {
            let place = |id: &str| terminal_number(id).unwrap_or(u32::MAX);
            place(a).cmp(&place(b)).then_with(|| a.cmp(b))
        });
        ids.dedup();
        ids
    }

    /// The terminal to show for a thread: the last one looked at, or one that still runs.
    fn pick_terminal_to_show(&self, thread: &str, ids: &[String]) -> String {
        if let Some(shown) = self.terminals.shown.get(thread)
            && ids.contains(shown)
        {
            return shown.clone();
        }
        let ended = |id: &String| self.terminals.summary(thread, id).is_some_and(|t| t.has_ended());
        ids.iter()
            .find(|id| !ended(id))
            .cloned()
            .unwrap_or_else(|| FIRST.to_owned())
    }

    fn terminal_to_show(&self, thread: &str) -> String {
        let ids = self.terminal_ids(thread);
        self.pick_terminal_to_show(thread, &ids)
    }

    /// The terminals of the open thread, in the order of their tabs.
    pub fn terminal_tabs(&self) -> Vec<TerminalTab> {
        let Some(thread) = self.selected_thread.as_deref() else {
            return Vec::new();
        };
        let mut ids = self.terminal_ids(thread);
        let on_screen = self.pick_terminal_to_show(thread, &ids);
        if !ids.contains(&on_screen) {
            ids.insert(0, on_screen.clone());
        }
        let tab = |id: String| {
            let summary = self.terminals.summary(thread, &id);
            let on_screen = id == on_screen;
            let state = match summary {
                _ if on_screen && self.terminal_has_ended() => TerminalTabState::Ended,
                Some(t) if t.has_ended() => TerminalTabState::Ended,
                Some(t) if t.has_running_subprocess => TerminalTabState::Busy,
                Some(t) if t.is_idle() => TerminalTabState::Idle,
                None if on_screen && self.terminal_status == "running" => TerminalTabState::Idle,
                _ => TerminalTabState::Unknown,
            };
            let label = summary.map(|t| t.label.trim()).filter(|label| !label.is_empty());
            let label = label.map_or_else(|| terminal_label(&id), str::to_owned);
            TerminalTab { id, label, state, on_screen }
        };
        ids.into_iter().map(tab).collect()
    }

    pub(super) fn terminals_listed(&mut self, news: Vec<TerminalListNews>) {
        for news in news {
            self.terminals.hear(news);
        }
    }

    /// Fills the terminal on screen with the session of the open thread that goes there. A shell
    /// that ended starts anew if `restart`. Otherwise what it left stays to be read.
    pub(super) fn attach_terminal(&mut self, restart: bool, stop_on_settle: Option<bool>) {
        if self.pending_terminal_command.as_ref().is_some_and(|cmd| {
            self.thread_folder(&cmd.thread_id) != Some(&cmd.expected_cwd)
        }) {
            self.pending_terminal_command = None;
        }
        if !self.connection.is_live() {
            return;
        }
        let Some(thread_id) = self.selected_thread.clone() else {
            return;
        };
        let terminal_id = self.terminal_to_show(&thread_id);
        if self.is_attached_to(&thread_id, &terminal_id) && !self.terminal_has_ended() {
            return;
        }
        let Some(cwd) = self.active_workspace_cwd() else {
            return;
        };
        self.terminal_vt.reset();
        self.leave_terminal_link();
        self.terminal_cwd = None;
        self.confirm_end_terminal = None;
        self.terminal_generation = self.terminal_generation.wrapping_add(1);
        self.terminal_attached_thread = Some(thread_id.clone());
        self.terminal_status = "attaching…".to_owned();
        self.terminals.closing.remove(&(thread_id.clone(), terminal_id.clone()));
        self.terminals.attached = Some(terminal_id.clone());
        self.terminals.shown.insert(thread_id.clone(), terminal_id.clone());
        let of_thread = (thread_id.clone(), terminal_id.clone());
        if self.terminals.summary(&thread_id, &terminal_id).is_none()
            && !self.terminals.opened.contains(&of_thread)
        {
            self.terminals.opened.push(of_thread);
        }
        let thread = self.thread_by_id(&thread_id);
        let project_root = thread
            .and_then(|t| self.project_for(&t.project_id))
            .map(|p| p.workspace_root.clone())
            .filter(|root| !root.is_empty());
        let worktree_path = thread
            .and_then(|t| t.worktree_path.as_deref())
            .filter(|p| !p.is_empty())
            .map(str::to_owned);
        self.send_live(ClientCommand::TerminalAttach(TerminalAttach {
            thread_id,
            terminal_id,
            cwd,
            project_root,
            worktree_path,
            cols: self.terminal_vt.cols(),
            rows: self.terminal_vt.rows(),
            restart,
            stop_on_settle,
        }));
    }

    /// Gives the terminal on screen the keyboard.
    pub(super) fn take_terminal_keyboard(&mut self) {
        self.terminal_vt.sync_theme(self.is_dark_theme());
        self.terminal_focused = true;
        self.pending_focus_key = Some("ghostty-terminal-surface".to_owned());
    }

    /// The fixtures have no shell, only a prompt.
    fn show_fixture_prompt(&mut self) {
        self.terminal_vt.reset();
        self.terminal_vt.feed(b"\x1b[32m$\x1b[0m ");
        self.terminal_status = "running".to_owned();
    }

    /// Shows another terminal of the open thread.
    pub fn show_terminal(&mut self, id: &str) {
        let Some(thread) = self.selected_thread.clone() else {
            return;
        };
        self.clear_active_tooltip();
        let moves = self.terminal_to_show(&thread) != id;
        self.terminals.shown.insert(thread, id.to_owned());
        self.take_terminal_keyboard();
        if moves {
            self.confirm_end_terminal = None;
            self.pending_terminal_command = None;
            if self.bridge.is_none() {
                self.show_fixture_prompt();
            }
        }
        if moves || self.terminal_attached_thread.is_none() {
            self.attach_terminal(false, None);
        }
    }

    /// Shows the next terminal, or the one before.
    pub fn cycle_terminal(&mut self, forward: bool) {
        let tabs = self.terminal_tabs();
        let Some(at) = tabs.iter().position(|tab| tab.on_screen).filter(|_| tabs.len() > 1) else {
            return;
        };
        let step = if forward { 1 } else { tabs.len() - 1 };
        let id = tabs[(at + step) % tabs.len()].id.clone();
        self.show_terminal(&id);
    }

    /// An id that no terminal of the thread has.
    fn free_terminal_id(&self, thread: &str) -> String {
        let taken = self.terminal_ids(thread);
        let is_free = |n: &u32| {
            !taken.iter().any(|id| terminal_number(id) == Some(*n))
                && !self.terminals.is_closing(thread, &format!("term-{n}"))
        };
        let id = format!("term-{}", (1..).find(is_free).unwrap_or(1));
        // Without the list there may be one with that number.
        if self.terminals.listed.is_some() || self.bridge.is_none() || taken.is_empty() {
            id
        } else {
            format!("{id}-{}", Uuid::new_v4().simple())
        }
    }

    /// Whether the open thread has a folder where a terminal can start.
    pub fn can_open_terminal(&self) -> bool {
        self.can("terminal:operate")
            && !self.is_active_thread_preparing_worktree()
            && self.active_workspace_cwd().is_some()
            && (self.bridge.is_none() || self.connection.is_live())
    }

    /// Opens one more terminal for the open thread, and shows it.
    pub fn new_terminal(&mut self) {
        self.open_new_terminal(None);
    }

    /// Whether there is a new one now.
    fn open_new_terminal(&mut self, stop_on_settle: Option<bool>) -> bool {
        let Some(thread) = self.selected_thread.clone().filter(|_| self.can_open_terminal()) else {
            return false;
        };
        self.clear_active_tooltip();
        let id = self.free_terminal_id(&thread);
        self.terminals.opened.push((thread.clone(), id.clone()));
        self.terminals.shown.insert(thread, id);
        self.confirm_end_terminal = None;
        self.pending_terminal_command = None;
        if self.terminal_host().is_none() {
            self.terminal_open = true;
        }
        self.take_terminal_keyboard();
        if self.bridge.is_none() {
            self.show_fixture_prompt();
        }
        self.attach_terminal(true, stop_on_settle);
        true
    }

    /// Closes the terminal currently on screen, asking first if it may still be running.
    pub fn ask_close_active_terminal(&mut self) {
        let Some(thread) = self.selected_thread.clone().filter(|_| self.can("terminal:operate"))
        else {
            self.hide_terminal();
            return;
        };
        let id = self.terminal_to_show(&thread);
        self.ask_close_terminal(&id);
    }

    /// Closes a tab. A shell that runs something is only ended after asking, with what it shows
    /// on screen.
    pub fn ask_close_terminal(&mut self, id: &str) {
        let Some(thread) = self.selected_thread.clone().filter(|_| self.can("terminal:operate"))
        else {
            return;
        };
        self.clear_active_tooltip();
        let is_done =
            self.terminals.summary(&thread, id).is_some_and(|t| t.is_idle() || t.has_ended());
        if is_done {
            self.end_terminal(id);
            return;
        }
        if self.terminal_to_show(&thread) != id {
            self.show_terminal(id);
        }
        self.ask_end_terminal();
    }

    /// Ends a terminal of the open thread, and shows the one beside it.
    pub(super) fn end_terminal(&mut self, id: &str) {
        let Some(thread) = self.selected_thread.clone() else {
            return;
        };
        let was_on_screen = self.terminal_to_show(&thread) == id;
        let tabs = self.terminal_tabs();
        let at = tabs.iter().position(|tab| tab.id == id).unwrap_or(0);
        let beside = tabs.get(at + 1).or_else(|| tabs.get(at.wrapping_sub(1))).map(|t| t.id.clone());
        self.terminals.forget(&thread, id);
        if self.terminals.listed.is_some() {
            self.terminals.closing.insert((thread.clone(), id.to_owned()));
        }
        if self.is_attached_to(&thread, id) {
            self.terminal_attached_thread = None;
        }
        if was_on_screen {
            self.confirm_end_terminal = None;
            self.pending_terminal_command = None;
            self.terminal_generation = self.terminal_generation.wrapping_add(1);
            self.terminal_status = "closed".to_owned();
        }
        self.send_live(ClientCommand::TerminalClose {
            thread_id: thread,
            terminal_id: id.to_owned(),
        });
        match beside.filter(|_| was_on_screen) {
            Some(beside) => {
                if self.bridge.is_none() {
                    self.show_fixture_prompt();
                }
                self.show_terminal(&beside);
            }
            None if was_on_screen => self.hide_terminal(),
            None => {}
        }
    }

    // Running commands

    /// The folder a thread works in, if commands may run there.
    pub(super) fn thread_folder(&self, thread: &str) -> Option<&str> {
        if !self.can("terminal:operate") || self.selected_thread.as_deref() != Some(thread) {
            return None;
        }
        let thread = self.thread_by_id(thread)?;
        let worktree = thread.worktree_path.as_deref().filter(|p| !p.is_empty());
        let folder = worktree.or_else(|| {
            self.project_for(&thread.project_id).map(|p| p.workspace_root.as_str())
        })?;
        (!folder.is_empty()).then_some(folder)
    }

    /// Whether the server says which terminals run something.
    pub(super) fn lists_terminals(&self) -> bool {
        self.terminals.listed.is_some()
    }

    /// A terminal of the thread that waits for a command in `folder`, the one on screen first.
    fn idle_terminal(&self, thread: &str, folder: &str) -> Option<String> {
        let shown = self.terminal_to_show(thread);
        let is_folder = |path: &str| path.trim_end_matches('/') == folder.trim_end_matches('/');
        let waits = |id: &String| {
            let summary = self.terminals.summary(thread, id);
            let starts = self.terminals.typed.as_ref().is_some_and(|(t, i, at)| {
                t == thread && i == id && at.elapsed() < STARTS_WITHIN
            });
            // The user may have gone elsewhere in it.
            let moved = self.is_attached_to(thread, id)
                && (self.terminal_has_ended()
                    || self.terminal_vt.snapshot().pwd.as_deref().is_some_and(|pwd| !is_folder(pwd)));
            summary.is_some_and(|t| t.is_idle() && is_folder(&t.cwd)) && !starts && !moved
        };
        let ids = self.terminal_ids(thread);
        ids.iter()
            .find(|id| **id == shown && waits(id))
            .or_else(|| ids.iter().find(|id| waits(id)))
            .cloned()
    }

    /// Types `cmd` into a terminal that waits for one, or into a new one.
    fn run_where_idle(&mut self, thread: &str, folder: &str, input: String, stop: Option<bool>) {
        // The server stops the whole terminal when the thread settles, so it gets its own.
        let idle = (stop != Some(true)).then(|| self.idle_terminal(thread, folder)).flatten();
        match idle {
            Some(id) => {
                if self.terminal_host().is_none() {
                    self.terminal_open = true;
                }
                self.show_terminal(&id);
            }
            None if self.open_new_terminal(stop) => {}
            None => return,
        }
        self.type_when_ready(TerminalCommand {
            thread_id: thread.to_owned(),
            expected_cwd: folder.to_owned(),
            input,
        });
    }

    /// Types it once the terminal on screen is there.
    fn type_when_ready(&mut self, cmd: TerminalCommand) {
        if self.connection.is_live() && self.terminal_cwd.is_none() {
            self.pending_terminal_command = Some(cmd);
        } else {
            self.write_terminal_command(cmd);
        }
    }

    pub(super) fn write_terminal_command(&mut self, cmd: TerminalCommand) {
        let is_there = self.bridge.is_none()
            || self.live_terminal_thread().as_ref() == Some(&cmd.thread_id)
                && self.terminal_cwd.as_ref() == Some(&cmd.expected_cwd);
        if !is_there || self.thread_folder(&cmd.thread_id) != Some(&cmd.expected_cwd) {
            self.set_error_banner("Command skipped because the terminal or workspace changed.");
            return;
        }
        self.terminals.typed =
            Some((cmd.thread_id, self.attached_terminal().to_owned(), Instant::now()));
        self.terminal_write_bytes(cmd.input.as_bytes());
    }

    pub fn run_command_in_terminal(&mut self, owner: &str, expected_cwd: &str, command: &str) {
        let trimmed = command.trim();
        if trimmed.is_empty() || self.terminal_command_cwd(owner) != Some(expected_cwd) {
            return;
        }
        let input = format!("{trimmed}\r");
        if self.lists_terminals() {
            self.run_where_idle(owner, expected_cwd, input, None);
            return;
        }
        if self.terminal_host().is_none() {
            self.terminal_open = true;
        }
        self.take_terminal_keyboard();
        self.attach_terminal(true, None);
        self.type_when_ready(TerminalCommand {
            thread_id: owner.to_owned(),
            expected_cwd: expected_cwd.to_owned(),
            input,
        });
    }

    // Project scripts

    /// The scripts of the open thread's project.
    pub fn project_scripts(&self) -> &[ProjectScript] {
        let project = self.active_thread().and_then(|t| self.project_for(&t.project_id));
        project.map_or(&[], |p| self.script_settings.scripts_of(&p.id, &p.scripts))
    }

    /// The script that one click runs: the last one that ran in this project, or its first.
    pub fn main_script(&self) -> Option<&ProjectScript> {
        let scripts = self.project_scripts();
        let last = self
            .active_thread()
            .and_then(|t| self.persisted.last_scripts.get(&t.project_id))
            .and_then(|id| scripts.iter().find(|s| s.id == *id));
        // Setting up a worktree has been done by itself.
        last.or_else(|| scripts.iter().find(|s| !s.run_on_worktree_create)).or(scripts.first())
    }

    /// Runs one of the project's scripts in the open thread's folder.
    pub fn run_script(&mut self, id: &str) {
        if self.active_modal != ActiveModal::None || !self.can_open_terminal() {
            return;
        }
        let Some(script) = self.project_scripts().iter().find(|s| s.id == id).cloned() else {
            return;
        };
        let Some(thread) = self.selected_thread.clone() else {
            return;
        };
        let Some(folder) = self.thread_folder(&thread).map(str::to_owned) else {
            return;
        };
        self.clear_active_tooltip();
        if let Some(project) = self.active_thread().map(|t| t.project_id.clone())
            && self.persisted.last_scripts.get(&project) != Some(&script.id)
        {
            self.persisted.last_scripts.insert(project, script.id.clone());
            self.save_persisted();
        }
        self.run_where_idle(&thread, &folder, script.terminal_input(), script.stop_on_settle);
        if script.auto_open_preview == Some(true)
            && let Some(Ok(url)) = script.preview_url.as_deref().map(address_to_open)
        {
            self.open_in_browser(&url);
        }
    }

    // Links

    /// The link under the pointer.
    pub fn terminal_link(&self) -> Option<&TerminalLink> {
        self.terminals.link.as_ref()
    }

    /// The file a link names, if it is known to be one or can only be meant as one.
    fn file_in_terminal(&self, mut file: ParsedFileLink, sure: bool) -> Option<ParsedFileLink> {
        let is_rooted = |path: &str| {
            path.starts_with('/') || path.starts_with("~/") || path.get(1..2) == Some(":")
        };
        if is_rooted(&file.path) {
            return Some(file);
        }
        let workspace = self.active_workspace_cwd()?;
        let shell = self.terminal_vt.snapshot().pwd.clone().or_else(|| self.terminal_cwd.clone());
        let from = shell.unwrap_or_else(|| workspace.clone());
        let known = |path: &str| {
            let entry = self.has_file_index().then(|| self.file_entries.iter().find(|e| e.path == path));
            entry.flatten().map(|entry| entry.kind != "directory")
        };
        let full = join_path(&from, &file.path);
        let inside = full
            .strip_prefix(workspace.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'));
        let Some(inside) = inside else {
            file.path = full;
            return sure.then_some(file);
        };
        // Git writes `a/` and `b/` before the names in a diff.
        let bare = inside.strip_prefix("a/").or_else(|| inside.strip_prefix("b/"));
        let is_file = known(inside);
        file.path = match bare {
            Some(bare) if is_file.is_none() && known(bare) == Some(true) => bare.to_owned(),
            _ if is_file.unwrap_or(sure) => inside.to_owned(),
            _ => return None,
        };
        Some(file)
    }

    fn terminal_link_at(&mut self, cell: (u16, u16)) -> Option<TerminalLink> {
        let line = self.terminal_vt.line_at(cell)?;
        if let Some((uri, span)) = &line.uri {
            let web = ["https://", "http://"].iter().any(|scheme| {
                uri.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            });
            let target = if web {
                TerminalTarget::Url(uri.clone())
            } else {
                let is_file = uri.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://"));
                // A host in it would be read as the first folder.
                let path = is_file.then(|| uri[7..].find('/').map(|at| &uri[7 + at..])).flatten()?;
                TerminalTarget::File(super::parse_markdown_file_link(&format!("file://{path}"))?)
            };
            return Some(TerminalLink { target, cells: line.cells(span.clone()) });
        }
        let here = links_at(&line.text, line.at);
        for link in here {
            let target = match link.what {
                LinkText::Url(url) => TerminalTarget::Url(url),
                LinkText::File { file, sure } => {
                    // Only the list of files tells whether a word is one.
                    self.ensure_file_index();
                    match self.file_in_terminal(file, sure) {
                        Some(file) => TerminalTarget::File(file),
                        None => continue,
                    }
                }
            };
            return Some(TerminalLink { target, cells: line.cells(link.span) });
        }
        None
    }

    /// Finds the link under the pointer again, after what is there changed.
    pub(super) fn refresh_terminal_link(&mut self) {
        self.terminals.link = self.terminals.pointer.and_then(|cell| self.terminal_link_at(cell));
    }

    /// Follows the pointer over the terminal, and says whether that changed what it shows.
    pub fn terminal_pointer_moved(&mut self, x: f32, y: f32, follow: bool) -> bool {
        let followed = self.follows_terminal_link();
        self.terminals.follow = follow;
        let cell = self.terminal_cell_at(x, y);
        if self.terminals.pointer == Some(cell) {
            return followed != self.follows_terminal_link();
        }
        self.terminals.pointer = Some(cell);
        let before = self.terminals.link.take();
        self.refresh_terminal_link();
        before != self.terminals.link || followed != self.follows_terminal_link()
    }

    /// Whether a click would open the link under the pointer.
    pub fn follows_terminal_link(&self) -> bool {
        self.terminals.follow && self.terminals.link.is_some()
    }

    pub fn leave_terminal_link(&mut self) {
        self.terminals.pointer = None;
        self.terminals.link = None;
        self.terminals.pressed = None;
    }

    /// Presses and drags on the terminal. `follow` is held to open the link under the pointer,
    /// and otherwise a drag selects text.
    pub fn terminal_press(&mut self, drag: &rune::Drag, follow: bool, tx: &mut Tx) {
        if drag.phase == rune::Phase::Down {
            self.terminals.pressed = None;
            if follow {
                self.terminals.pointer = Some(self.terminal_cell_at(drag.x, drag.y));
                self.refresh_terminal_link();
                self.terminals.pressed = self.terminals.link.clone();
            }
        }
        if self.terminals.pressed.is_none() {
            self.terminal_handle_drag(drag);
            return;
        }
        if drag.phase == rune::Phase::Up
            && let Some(link) = self.terminals.pressed.take()
            && drag.dx.hypot(drag.dy) < MIN_TRAVEL
        {
            match link.target {
                TerminalTarget::Url(url) => self.handle_markdown_link(&url),
                TerminalTarget::File(file) => self.open_markdown_file_link(file),
            }
            self.apply_pending_layout_effects(tx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_seen_from_the_folder_of_the_shell() {
        assert_eq!(join_path("/repo/web", "src/a.ts"), "/repo/web/src/a.ts");
        assert_eq!(join_path("/repo/web/", "../Cargo.toml"), "/repo/Cargo.toml");
        assert_eq!(join_path("/repo", "./../../../etc"), "/etc");
        assert_eq!(join_path("~/repo", "src/a.ts"), "~/repo/src/a.ts");
        assert_eq!(join_path("C:/repo", "src/a.ts"), "C:/repo/src/a.ts");
    }
}

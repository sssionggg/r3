#![forbid(unsafe_code)]

//! The Browser tab of the right panel: pages in the browser that the server runs, which the user
//! and the agents share.
//!
//! The server draws the pages, so what is open there is reached as the server reaches it. One page
//! is watched at a time. Whoever has control uses it, and the server says who that is.

mod keys;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

use rune::{Drag, Key, KeyEvent, Mods, Phase, Pixels, PointerButton, TextEdit, Tx, WheelEvent};

use super::{AppState, ConnectionState, RightPanelSurface, RightPanelSurfaceKind, WorkspaceTab};
use crate::client::{BrowserWatch, ClientCommand, PageEvent, SocketWakeSender, socket_wake_pair};
use crate::protocol::{
    BrowserNews, BrowserTab, BrowserTabChange, BrowserTabList, FileRequest, HostSetup, LocalSite,
    PageButton, PageControl, PageDownload, PageFile, PageHolder, PageInput, PageKey, PageMenu,
    PageNews, PageSignIn, address_to_open, is_local_site, is_loopback_host, safe_external_url,
    site_of,
};

/// What of the panel can have the keyboard.
pub const BROWSER_PAGE: &str = "browser-page";
pub const BROWSER_ADDRESS: &str = "browser-address";
/// The id of its tab in the right panel.
const SURFACE: &str = "browser";
/// A page is never asked to be smaller than this.
const MIN_PAGE: f32 = 100.0;
/// Maximum remote clipboard write accepted from a browser page.
const MAX_PAGE_CLIPBOARD_BYTES: usize = 2 * 1024 * 1024;
/// How long after a local copy/cut shortcut a remote clipboard update is accepted.
const COPY_GESTURE_WINDOW: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Browser {
    tabs: HashMap<String, ThreadTabs>,
    /// What was last looked at in each thread.
    shown: HashMap<String, Shown>,
    /// Those that are being closed, until the server says they are gone.
    closing: HashSet<(String, String)>,
    /// The threads that wait for a page they asked for.
    opening: HashSet<String>,
    /// What listens on the server's machine. `None` until it has said.
    sites: Option<Vec<LocalSite>>,
    watches_sites: bool,
    pub address: TextEdit,
    /// What the address was before it was typed over.
    address_of: String,
    /// Why what was typed doesn't open.
    problem: Option<String>,
    /// The room a page has on screen: its size, and the pixels in a point.
    room: Option<([f32; 2], f32)>,
    page: Option<OpenPage>,
    /// How many pages were watched so far.
    watched: u64,
    has_keyboard: bool,
    /// What a page copied, until it is on the clipboard.
    copied: Option<String>,
    /// The notice that an agent opened a page, which comes with a button to show it.
    announced: Option<String>,
}

#[derive(Debug, Default)]
struct ThreadTabs {
    tabs: Vec<BrowserTab>,
    /// Which run of the server counts the changes, and the last one that is in here.
    epoch: String,
    revision: u64,
    /// Whether the server said which there are. Only then is one that comes up new.
    is_listed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Shown {
    Tab(String),
    /// The page to open another one from.
    New,
}

/// How far the page on screen got.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum PageStage {
    #[default]
    Connecting,
    Live,
    /// It is connected, but no picture came.
    NotDrawn,
    Lost,
    Refused,
    NeedsSetup(HostSetup),
    Unavailable(String),
}

/// The page that is being watched.
#[derive(Default)]
pub struct OpenPage {
    watch: u64,
    thread: String,
    tab: String,
    input: Option<SyncSender<PageInput>>,
    input_wake: Option<SocketWakeSender>,
    pub screen: Pixels,
    pub stage: PageStage,
    /// Whether there is a picture of it, which stays while it connects again.
    pub is_drawn: bool,
    /// How large it is, in its own pixels.
    pub size: Option<[f32; 2]>,
    pub control: Option<PageControl>,
    pub menu: Option<PageMenu>,
    pub wants_files: Option<FileRequest>,
    pub download: Option<PageDownload>,
    /// Where the agent has its pointer, and how often it clicked.
    pub agent: Option<([f32; 2], u32)>,
    /// The answers to what the page asks.
    pub answer: TextEdit,
    pub name: TextEdit,
    pub password: TextEdit,
    /// Where the pointer was last in the page.
    pointer: [f32; 2],
    buttons: u8,
    keys: Vec<PageKey>,
    /// Last local copy/cut shortcut sent to this page, so remote pages can't clobber the clipboard.
    last_copy_gesture: Option<Instant>,
}

impl OpenPage {
    /// Tells what this page says from what one before it said.
    pub fn watch(&self) -> u64 {
        self.watch
    }

    pub fn thread_id(&self) -> &str {
        &self.thread
    }

    pub fn tab_id(&self) -> &str {
        &self.tab
    }

    pub fn is_yours(&self) -> bool {
        self.stage == PageStage::Live && self.control.as_ref().is_some_and(PageControl::is_yours)
    }

    fn send(&self, input: PageInput) {
        if let Some(to) = &self.input
            && to.try_send(input).is_ok()
            && let Some(wake) = &self.input_wake
        {
            wake.wake();
        }
    }

    /// Lets go of everything that is held down in the page.
    fn release(&mut self) {
        for key in std::mem::take(&mut self.keys) {
            self.send(PageInput::Key { key, down: false, text: None, mods: 0 });
        }
        for button in [PageButton::Left, PageButton::Right, PageButton::Middle] {
            if self.buttons & button.bit() != 0 {
                self.buttons &= !button.bit();
                let (at, buttons) = (self.pointer, self.buttons);
                self.send(PageInput::Button { button, down: false, at, buttons, clicks: 1, mods: 0 });
            }
        }
    }
}

/// How a page of size `page` lies in `room`: its scale, and where its corner is.
pub fn page_fit(room: [f32; 2], page: [f32; 2]) -> (f32, [f32; 2]) {
    let scale = (room[0] / page[0]).min(room[1] / page[1]);
    let corner = [0, 1].map(|side| (room[side] - page[side] * scale) / 2.0);
    (scale, corner)
}

impl Browser {
    pub fn page(&self) -> Option<&OpenPage> {
        self.page.as_ref()
    }

    /// What was asked for may be open, or not. The list tells once the server is back.
    pub(super) fn forget_opening(&mut self) {
        self.opening.clear();
    }

    pub(super) fn forget_thread(&mut self, thread_id: &str) {
        self.tabs.remove(thread_id);
        self.shown.remove(thread_id);
        self.opening.remove(thread_id);
        self.closing.retain(|(t, _)| t != thread_id);
    }

    /// The field for one of the answers to what the page asks.
    pub fn answer_field(&mut self, key: &str) -> &mut TextEdit {
        match (&mut self.page, key) {
            (Some(page), "browser-dialog-answer") => &mut page.answer,
            (Some(page), "browser-dialog-name") => &mut page.name,
            (Some(page), "browser-dialog-password") => &mut page.password,
            _ => &mut self.address,
        }
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// What listens on the server's machine, or `None` while it is still looking.
    pub fn sites(&self) -> Option<&[LocalSite]> {
        self.sites.as_deref()
    }

    pub fn room(&self) -> Option<[f32; 2]> {
        self.room.map(|(size, _)| size)
    }

    /// Whether one of its fields has the keyboard.
    pub(super) fn is_typing(&self) -> bool {
        let answers = |page: &OpenPage| {
            [&page.answer, &page.name, &page.password].iter().any(|edit| edit.focused)
        };
        self.address.focused || self.page.as_ref().is_some_and(answers)
    }

    fn tab(&self, thread: &str, id: &str) -> Option<&BrowserTab> {
        self.tabs.get(thread)?.tabs.iter().find(|tab| tab.tab_id == id)
    }

    /// The tabs to list, which leaves out those an agent has in the background.
    fn listed(&self, thread: &str) -> impl Iterator<Item = &BrowserTab> {
        let tabs = self.tabs.get(thread).map_or(&[][..], |of| &of.tabs);
        tabs.iter().filter(|tab| {
            !tab.in_background
                && !self.closing.iter().any(|(t, id)| *t == tab.thread_id && *id == tab.tab_id)
        })
    }

    /// The tab to show for a thread. `None` shows where to open one from.
    fn to_show(&self, thread: &str) -> Option<&BrowserTab> {
        let last = || self.listed(thread).last();
        match self.shown.get(thread) {
            Some(Shown::New) => None,
            Some(Shown::Tab(id)) => {
                self.listed(thread).find(|tab| tab.tab_id == *id).or_else(last)
            }
            None => last(),
        }
    }

    /// Takes in a change to a tab. Returns the tab if somebody wants it to be shown.
    fn hear(&mut self, news: BrowserNews) -> Option<BrowserTab> {
        let BrowserNews { thread_id, tab_id, epoch, revision, change } = news;
        let of = self.tabs.entry(thread_id.clone()).or_default();
        if of.epoch == epoch && revision <= of.revision {
            return None;
        }
        (of.epoch, of.revision) = (epoch, revision);
        let at = of.tabs.iter().position(|tab| tab.tab_id == tab_id);
        match change {
            BrowserTabChange::Now(now) => {
                let before = at.map(|at| std::mem::replace(&mut of.tabs[at], (*now).clone()));
                if before.is_none() {
                    of.tabs.push((*now).clone());
                }
                let is_new = match &now.reveal_request {
                    Some((id, _)) => before
                        .and_then(|before| before.reveal_request)
                        .is_none_or(|(known, _)| known != *id),
                    None => before.is_none(),
                };
                return (of.is_listed && now.revealed && is_new).then_some(*now);
            }
            BrowserTabChange::Failed { url, title, load, can_go_back, can_go_forward } => {
                if let Some(tab) = at.map(|at| &mut of.tabs[at]) {
                    (tab.url, tab.title, tab.load) = (url, title, load);
                    tab.can_go_back = can_go_back.unwrap_or(tab.can_go_back);
                    tab.can_go_forward = can_go_forward.unwrap_or(tab.can_go_forward);
                }
            }
            BrowserTabChange::Closed => {
                self.closing.remove(&(thread_id.clone(), tab_id.clone()));
                let at = at?;
                let gone = of.tabs.remove(at);
                if of.tabs.is_empty() && !of.is_listed {
                    self.tabs.remove(&thread_id);
                }
                let was_shown =
                    matches!(self.shown.get(&thread_id), Some(Shown::Tab(id)) if *id == tab_id);
                if was_shown {
                    self.show_instead(&gone, at);
                }
            }
        }
        None
    }

    /// Shows what comes after a tab that is gone: the one that opened it, or its neighbour.
    fn show_instead(&mut self, gone: &BrowserTab, at: usize) {
        let thread = &gone.thread_id;
        let opener = gone.opener.as_ref().filter(|id| self.tab(thread, id).is_some()).cloned();
        let left: Vec<&str> = self.listed(thread).map(|tab| tab.tab_id.as_str()).collect();
        let neighbour = left.get(at).or(left.last()).map(|id| (*id).to_owned());
        match opener.or(neighbour) {
            Some(id) => self.shown.insert(thread.clone(), Shown::Tab(id)),
            None => self.shown.remove(thread),
        };
    }

    /// Puts the address on screen into the field, unless the user is typing in it.
    fn follow_address(&mut self, thread: Option<&str>) {
        let url = thread
            .and_then(|thread| self.to_show(thread))
            .map_or("", |tab| tab.url.as_str());
        if self.address_of == url {
            return;
        }
        let next = url.to_owned();
        self.address_of = next;
        if !self.address.focused {
            self.address = TextEdit::new(self.address_of.as_str());
        }
    }
}

impl AppState {
    /// Whether the server runs a browser that this sign-in may use.
    pub fn can_browse(&self) -> bool {
        self.environment.capabilities.server_browser == Some(true) && self.can("preview:operate")
    }

    /// Whether the Browser tab is on screen.
    pub fn is_browser_visible(&self) -> bool {
        self.active_tab == WorkspaceTab::Chat
            && self.is_right_panel_open()
            && self
                .active_right_panel_surface()
                .is_some_and(|surface| surface.kind == RightPanelSurfaceKind::Browser)
    }

    /// Whether keys go to the page.
    pub fn is_page_focused(&self) -> bool {
        self.browser.has_keyboard && self.is_browser_visible()
    }

    /// The tabs of the open thread.
    pub fn browser_tabs(&self) -> Vec<&BrowserTab> {
        let thread = self.selected_thread.as_deref();
        thread.map_or(Vec::new(), |thread| self.browser.listed(thread).collect())
    }

    /// The tab on screen. `None` while there is none, or another one is to be opened.
    pub fn shown_browser_tab(&self) -> Option<&BrowserTab> {
        self.browser.to_show(self.selected_thread.as_deref()?)
    }

    /// Whether the open thread waits for a page.
    pub fn is_opening_page(&self) -> bool {
        self.selected_thread.as_ref().is_some_and(|thread| self.browser.opening.contains(thread))
    }

    // Tabs

    pub(super) fn list_browser_tabs(&mut self) {
        if self.environment.capabilities.server_browser == Some(true)
            && let Some(thread_id) = self.selected_thread.clone()
        {
            self.send_live(ClientCommand::ListBrowserTabs { thread_id });
        }
    }

    pub(super) fn browser_tabs_listed(&mut self, thread: String, list: BrowserTabList) {
        let of = self.browser.tabs.entry(thread.clone()).or_default();
        // Changes that came while it was on its way are not in it.
        if of.epoch == list.epoch && of.revision > list.revision {
            of.is_listed = true;
            self.list_browser_tabs();
            return;
        }
        let BrowserTabList { tabs, epoch, revision } = list;
        *of = ThreadTabs { tabs, epoch, revision, is_listed: true };
        self.browser.closing.retain(|(t, _)| *t != thread);
        self.follow_browser_tab();
    }

    pub(super) fn browser_tabs_changed(&mut self, news: Vec<BrowserNews>) {
        for news in news {
            if let Some(tab) = self.browser.hear(news) {
                self.reveal_browser_tab(tab);
            }
        }
        self.follow_browser_tab();
    }

    /// An agent wants the user to see a page. It takes the panel only if it insists, or if the
    /// panel shows pages already. Otherwise a notice says so.
    fn reveal_browser_tab(&mut self, tab: BrowserTab) {
        let insists = tab.reveal_request.as_ref().is_some_and(|(_, force)| *force);
        self.browser.shown.insert(tab.thread_id.clone(), Shown::Tab(tab.tab_id.clone()));
        if self.selected_thread.as_deref() != Some(tab.thread_id.as_str())
            || self.is_browser_visible()
        {
            return;
        }
        if insists {
            self.open_right_panel_browser();
            return;
        }
        let what = match site_of(&tab.url) {
            site if site.is_empty() => "a page".to_owned(),
            site => site,
        };
        let notice = format!("The agent opened {what}");
        self.set_browser_page_notice_toast(notice);
        self.browser.announced.clone_from(&self.notice_banner);
    }

    /// Whether the notice on screen is about a page that an agent opened.
    pub fn announces_page(&self) -> bool {
        self.notice_banner.is_some() && self.browser.announced == self.notice_banner
    }

    pub(super) fn browser_tab_opened(&mut self, thread: String, result: Result<BrowserTab, String>) {
        self.browser.opening.remove(&thread);
        match result {
            Ok(tab) => {
                self.browser.shown.insert(thread.clone(), Shown::Tab(tab.tab_id.clone()));
                let of = self.browser.tabs.entry(thread).or_default();
                if !of.tabs.iter().any(|known| known.tab_id == tab.tab_id) {
                    of.tabs.push(tab);
                }
            }
            Err(why) => {
                if self.selected_thread.as_ref() == Some(&thread) && self.is_browser_visible() {
                    self.browser.problem = Some(self.humanize_server_error(&why));
                } else {
                    self.set_error_banner(why);
                }
            }
        }
        self.follow_browser_tab();
    }

    /// After the tab on screen, or what is in it, changed.
    fn follow_browser_tab(&mut self) {
        self.browser.follow_address(self.selected_thread.as_deref());
        self.sync_browser_page();
    }

    fn show_in_browser(&mut self, shown: Shown) {
        let Some(thread) = self.selected_thread.clone() else {
            return;
        };
        self.clear_active_tooltip();
        self.browser.problem = None;
        self.browser.address.focused = false;
        let is_new = shown == Shown::New;
        self.browser.shown.insert(thread, shown);
        if is_new {
            self.browser.address = TextEdit::new("");
            self.browser.address_of.clear();
        }
        let key = if is_new { BROWSER_ADDRESS } else { BROWSER_PAGE };
        self.pending_focus_key = Some(key.to_owned());
        self.follow_browser_tab();
    }

    pub fn show_browser_tab(&mut self, id: &str) {
        self.show_in_browser(Shown::Tab(id.to_owned()));
    }

    pub fn new_browser_tab(&mut self) {
        if self.can_browse() {
            self.show_in_browser(Shown::New);
        }
    }

    pub fn close_browser_tab(&mut self, id: &str) {
        let Some(thread) = self.selected_thread.clone() else {
            return;
        };
        if !self.can_browse() {
            return;
        }
        let was_shown = self.shown_browser_tab().is_some_and(|tab| tab.tab_id == id);
        let at = self.browser_tabs().iter().position(|tab| tab.tab_id == id);
        let gone = self.browser.tab(&thread, id).cloned();
        let tab_id = id.to_owned();
        if !self.send_live(ClientCommand::CloseBrowserTab { thread_id: thread.clone(), tab_id }) {
            return;
        }
        self.browser.closing.insert((thread, id.to_owned()));
        if was_shown && let (Some(gone), Some(at)) = (gone, at) {
            self.browser.show_instead(&gone, at);
            let key = if self.shown_browser_tab().is_some() { BROWSER_PAGE } else { BROWSER_ADDRESS };
            self.pending_focus_key = Some(key.to_owned());
        }
        self.clear_active_tooltip();
        self.follow_browser_tab();
    }

    /// Shows the next tab, or the one before.
    fn cycle_browser_tab(&mut self, forward: bool) {
        let ids: Vec<String> = self.browser_tabs().iter().map(|tab| tab.tab_id.clone()).collect();
        let shown = self.shown_browser_tab().map(|tab| tab.tab_id.clone());
        let Some(last) = ids.len().checked_sub(1) else {
            return;
        };
        let next = match ids.iter().position(|id| Some(id) == shown.as_ref()) {
            Some(at) if forward => if at == last { 0 } else { at + 1 },
            Some(at) => at.checked_sub(1).unwrap_or(last),
            None => if forward { 0 } else { last },
        };
        self.show_browser_tab(&ids[next]);
    }

    pub fn open_right_panel_browser(&mut self) {
        if self.active_tab != WorkspaceTab::Chat {
            self.switch_tab(WorkspaceTab::Chat);
        }
        self.right_panel_open_surface(RightPanelSurface {
            id: SURFACE.to_owned(),
            kind: RightPanelSurfaceKind::Browser,
        });
        self.announce_no_page();
        self.focus_browser();
    }

    pub fn toggle_right_panel_browser(&mut self) {
        if self.is_browser_visible() {
            self.close_right_panel();
        } else if self.selected_thread.is_some() && self.can_browse() {
            self.open_right_panel_browser();
        }
    }

    fn announce_no_page(&mut self) {
        if self.announces_page() {
            self.clear_notice_banner();
        }
        self.browser.announced = None;
    }

    /// Gives the page the keyboard, or the address field while there is none.
    pub(super) fn focus_browser(&mut self) {
        let key = if self.shown_browser_tab().is_some() { BROWSER_PAGE } else { BROWSER_ADDRESS };
        self.pending_focus_key = Some(key.to_owned());
    }

    /// Opens a page in the open thread's browser. One that is open already comes to the front.
    pub fn open_in_browser(&mut self, url: &str) {
        let Some(thread_id) = self.selected_thread.clone().filter(|_| self.can_browse()) else {
            return;
        };
        if !self.is_browser_visible() {
            self.open_right_panel_browser();
        }
        // The server writes addresses this way.
        let url = &url::Url::parse(url).map_or_else(|_| url.to_owned(), String::from);
        let known = self.browser_tabs().iter().find(|tab| tab.url == *url).map(|tab| tab.tab_id.clone());
        if let Some(known) = known {
            self.show_browser_tab(&known);
            return;
        }
        self.browser.problem = None;
        let (thread, url) = (thread_id.clone(), url.clone());
        if self.send_live(ClientCommand::OpenBrowserTab { thread_id: thread, url }) {
            self.browser.opening.insert(thread_id);
        }
    }

    // Addresses and links

    /// Whether the server is on another machine, whose own sites can't be reached from this one.
    fn server_is_elsewhere(&self) -> bool {
        let ConnectionState::Connected { base_url, .. } = &self.connection else {
            return false;
        };
        if self.active_ssh_tunnel.is_some() {
            return true;
        }
        // Fast host extraction without allocating a parsed `Url` or `String` on every render.
        let rest = base_url
            .split_once("://")
            .map_or(base_url.as_str(), |(_, after)| after);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if let Some(bracketed) = authority.strip_prefix('[') {
            bracketed.split(']').next().unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        !is_loopback_host(host)
    }

    /// The address on screen, if this machine's own browser can open it too.
    pub fn outside_address(&self) -> Option<&str> {
        let url = self.shown_browser_tab()?.url.as_str();
        let opens =
            safe_external_url(url).is_some() && !(is_local_site(url) && self.server_is_elsewhere());
        opens.then_some(url)
    }

    /// Opens a link to a site on the server's machine in the server's browser, if that is the only
    /// one that gets there.
    pub(super) fn open_link_on_server(&mut self, url: &str) -> bool {
        let opens = is_local_site(url)
            && self.server_is_elsewhere()
            && self.selected_thread.is_some()
            && self.can_browse();
        if opens && let Ok(url) = address_to_open(url) {
            self.open_in_browser(&url);
        }
        opens
    }

    /// Whether the address can be typed over: there is no page yet, or it is the user's to use.
    pub fn can_go_elsewhere(&self) -> bool {
        self.can_browse()
            && (self.shown_browser_tab().is_none()
                || self.browser.page().is_some_and(OpenPage::is_yours))
    }

    pub fn submit_browser_address(&mut self) {
        if !self.can_go_elsewhere() {
            return;
        }
        match address_to_open(&self.browser.address.text) {
            Err(why) => self.browser.problem = Some(why.to_owned()),
            Ok(url) => {
                self.browser.problem = None;
                self.browser.address.focused = false;
                if self.shown_browser_tab().is_none() {
                    self.open_in_browser(&url);
                } else {
                    self.browser.address = TextEdit::new(url.clone());
                    self.send_to_page(PageInput::Go(url));
                    self.pending_focus_key = Some(BROWSER_PAGE.to_owned());
                }
            }
        }
    }

    /// Puts back the address that is open.
    pub fn leave_browser_address(&mut self) {
        self.browser.problem = None;
        self.browser.address = TextEdit::new(self.browser.address_of.clone());
        if self.shown_browser_tab().is_some() {
            self.pending_focus_key = Some(BROWSER_PAGE.to_owned());
        }
    }

    pub fn browser_address_focused(&mut self, focused: bool) {
        self.browser.address.focused = focused;
        if !focused && self.browser.problem.is_none() && self.shown_browser_tab().is_some() {
            self.browser.address = TextEdit::new(self.browser.address_of.clone());
        }
    }

    // The page on screen

    /// Watches the page on screen, and no other.
    fn sync_browser_page(&mut self) {
        let shown = self
            .shown_browser_tab()
            .filter(|_| self.is_browser_visible())
            .map(|tab| (tab.thread_id.as_str(), tab.tab_id.as_str()));
        let watched = self
            .browser
            .page
            .as_ref()
            .map(|page| (page.thread.as_str(), page.tab.as_str()));
        if shown == watched {
            return;
        }
        let ready = shown
            .filter(|_| self.connection.is_live())
            .map(|(thread, tab)| (thread.to_owned(), tab.to_owned()));
        let Some(((thread, tab), (size, scale))) = ready.zip(self.browser.room) else {
            self.stop_browser_page();
            return;
        };
        self.browser.watched += 1;
        let (input, given) = mpsc::sync_channel(256);
        let (wake_tx, wake_rx) = socket_wake_pair();
        let page = OpenPage {
            watch: self.browser.watched,
            thread: thread.clone(),
            tab: tab.clone(),
            input: Some(input),
            input_wake: Some(wake_tx.clone()),
            screen: Pixels::new(),
            ..OpenPage::default()
        };
        self.send_live(ClientCommand::WatchBrowserTab(Some(Box::new(BrowserWatch {
            id: page.watch,
            thread_id: thread,
            tab_id: tab,
            size,
            pixels: size.map(|side| (side * scale).round() as u32),
            screen: page.screen.clone(),
            input: given,
            wake_tx,
            wake_rx,
        }))));
        self.browser.page = Some(page);
    }

    fn stop_browser_page(&mut self) {
        if self.browser.page.take().is_some() {
            self.send_live(ClientCommand::WatchBrowserTab(None));
        }
    }

    /// Connects to the page on screen anew.
    pub fn retry_browser_page(&mut self) {
        self.stop_browser_page();
        self.sync_browser_page();
    }

    /// Forgets the page when the connection that showed it is gone. The tabs are asked for again.
    pub(super) fn lose_browser_page(&mut self) {
        self.browser.page = None;
        self.browser.opening.clear();
        self.browser.sites = None;
        self.browser.watches_sites = false;
    }

    pub fn poll_browser(&mut self, tx: &mut Tx) -> bool {
        if let Some(text) = self.browser.copied.take() {
            tx.copy(text);
        }
        let is_visible = self.is_browser_visible();
        if !is_visible {
            (self.browser.has_keyboard, self.browser.address.focused) = (false, false);
        }
        let before = self.browser.page.as_ref().map(|page| page.watch);
        self.follow_browser_tab();
        self.watch_sites();
        before != self.browser.page.as_ref().map(|page| page.watch)
    }

    /// Looks for sites on the server's machine while they are listed on screen.
    pub fn watch_sites(&mut self) {
        let looks = self.is_browser_visible()
            && self.connection.is_live()
            && self.can_browse()
            && self.shown_browser_tab().is_none();
        if looks != self.browser.watches_sites {
            self.browser.watches_sites = looks;
            self.browser.sites = None;
            self.send_live(ClientCommand::WatchLocalSites(looks));
        }
    }

    pub(super) fn local_sites_found(&mut self, mut sites: Vec<LocalSite>) {
        if !self.browser.watches_sites {
            return;
        }
        // The open thread's own first.
        let thread = self.selected_thread.clone();
        sites.sort_by_key(|site| (site.thread_id != thread, site.port));
        self.browser.sites = Some(sites);
    }

    pub fn browser_laid_out(&mut self, size: [f32; 2], scale: f32) -> bool {
        let room = (size.map(|side| side.max(MIN_PAGE)), scale.max(1.0));
        if self.browser.room == Some(room) {
            return false;
        }
        self.browser.room = Some(room);
        let pixels = room.0.map(|side| (side * room.1).round() as u32);
        self.send_to_page(PageInput::Room { size: room.0, pixels });
        self.sync_browser_page();
        true
    }

    pub(super) fn browser_page_says(&mut self, watch: u64, event: PageEvent) {
        let Some(page) = self.browser.page.as_mut().filter(|page| page.watch == watch) else {
            return;
        };
        match event {
            PageEvent::Connected => page.stage = PageStage::Connecting,
            PageEvent::Drawn => (page.stage, page.is_drawn) = (PageStage::Live, true),
            PageEvent::NotDrawn => page.stage = PageStage::NotDrawn,
            PageEvent::Lost => {
                page.stage = PageStage::Lost;
                page.control = None;
                (page.menu, page.wants_files) = (None, None);
                (page.buttons, page.keys) = (0, Vec::new());
                page.password = TextEdit::new("");
            }
            PageEvent::Gone => {
                let (thread, tab) = (page.thread.clone(), page.tab.clone());
                self.stop_browser_page();
                if let Some(of) = self.browser.tabs.get_mut(&thread) {
                    of.tabs.retain(|known| known.tab_id != tab);
                }
                self.follow_browser_tab();
            }
            PageEvent::Refused => page.stage = PageStage::Refused,
            PageEvent::NeedsSetup(setup) => page.stage = PageStage::NeedsSetup(setup),
            PageEvent::Unavailable(why) => page.stage = PageStage::Unavailable(why),
            PageEvent::News(news) => self.page_news(*news),
        }
    }

    fn page_news(&mut self, news: PageNews) {
        let focused = self.is_page_focused();
        let Some(page) = self.browser.page.as_mut() else {
            return;
        };
        match news {
            PageNews::Size(size) => page.size = Some(size),
            PageNews::Control(control) => {
                let asked = |control: Option<&PageControl>| control.and_then(|c| c.dialog.clone());
                let before = asked(page.control.as_ref());
                if before != control.dialog {
                    let default = control.dialog.as_ref().map(|d| d.default_value.clone());
                    page.answer = TextEdit::new(default.unwrap_or_default());
                    page.name = TextEdit::new("");
                    page.password = TextEdit::new("");
                    if self.browser.has_keyboard && control.is_yours() {
                        let field = control.dialog.as_ref().map(|dialog| match &*dialog.kind {
                            "auth" => "browser-dialog-name",
                            "prompt" => "browser-dialog-answer",
                            _ => "browser-dialog-yes",
                        });
                        self.pending_focus_key = field.map(str::to_owned);
                    }
                }
                if !control.is_yours() {
                    (page.menu, page.buttons, page.keys) = (None, 0, Vec::new());
                }
                if control.holder != PageHolder::Agent {
                    page.agent = None;
                }
                page.control = Some(control);
            }
            // Only accept clipboard writes while the user has focus + control after a local copy/cut.
            PageNews::Copied(text)
                if page.is_yours()
                    && focused
                    && text.len() <= MAX_PAGE_CLIPBOARD_BYTES
                    && page
                        .last_copy_gesture
                        .is_some_and(|at| at.elapsed() <= COPY_GESTURE_WINDOW) =>
            {
                page.last_copy_gesture = None;
                self.browser.copied = Some(text);
            }
            PageNews::OpenedTab(tab) => {
                let thread = page.thread.clone();
                self.browser.shown.insert(thread, Shown::Tab(tab));
                self.follow_browser_tab();
            }
            PageNews::AgentPointer { at, clicks } => {
                let clicked = page.agent.map_or(0, |(_, clicked)| clicked);
                page.agent = Some((at, clicked + u32::from(clicks)));
            }
            PageNews::Menu(menu) => page.menu = Some(menu),
            PageNews::MenuGone(id) => {
                page.menu.take_if(|menu| menu.id == id);
            }
            PageNews::WantsFiles(request) => page.wants_files = Some(request),
            PageNews::WantsNoFiles(id) => {
                page.wants_files.take_if(|request| request.id == id);
            }
            PageNews::Download(download) => page.download = Some(download),
            // The stream keeps these to itself.
            PageNews::Copied(_)
            | PageNews::TakesFrameCap
            | PageNews::HostSetup(_)
            | PageNews::Unavailable(_) => {}
        }
    }

    // Using the page

    fn send_to_page(&mut self, input: PageInput) {
        if let Some(page) = &self.browser.page {
            page.send(input);
        }
    }

    pub fn take_page(&mut self) {
        self.send_to_page(PageInput::TakeControl);
        self.pending_focus_key = Some(BROWSER_PAGE.to_owned());
    }

    pub fn release_page(&mut self) {
        if let Some(page) = &mut self.browser.page {
            page.release();
            page.send(PageInput::ReleaseControl);
        }
    }

    pub fn page_back(&mut self) {
        self.send_to_page(PageInput::Back);
    }

    pub fn page_forward(&mut self) {
        self.send_to_page(PageInput::Forward);
    }

    pub fn reload_page(&mut self, ignore_cache: bool) {
        self.send_to_page(PageInput::Reload { ignore_cache });
    }

    pub fn stop_page(&mut self) {
        self.send_to_page(PageInput::Stop);
    }

    /// The place in the page that is `x`, `y` in its room. One beside it counts as its edge while
    /// a button is held.
    fn page_place(&self, x: f32, y: f32) -> Option<[f32; 2]> {
        let page = self.browser.page.as_ref().filter(|page| page.is_yours())?;
        let (size, (room, _)) = (page.size?, self.browser.room?);
        let (scale, corner) = page_fit(room, size);
        let at = [(x - corner[0]) / scale, (y - corner[1]) / scale];
        let is_inside = (0..2).all(|side| (0.0..size[side]).contains(&at[side]));
        let edge = |side: usize| at[side].clamp(0.0, (size[side] - 1.0).max(0.0));
        (is_inside || page.buttons != 0).then(|| [edge(0), edge(1)])
    }

    /// Presses a button in the page, drags with it, and lets it go.
    pub fn browser_drag(&mut self, drag: &Drag, button: PointerButton, mods: Mods) {
        let button = match button {
            PointerButton::Primary => PageButton::Left,
            PointerButton::Secondary => PageButton::Right,
            PointerButton::Middle => PageButton::Middle,
            PointerButton::Back | PointerButton::Forward => {
                if drag.phase == Phase::Down {
                    let back = button == PointerButton::Back;
                    self.send_to_page(if back { PageInput::Back } else { PageInput::Forward });
                }
                return;
            }
            _ => return,
        };
        let place = self.page_place(drag.x, drag.y);
        let Some(page) = &mut self.browser.page else {
            return;
        };
        if drag.phase == Phase::Down {
            // A menu closes when anything else is pressed.
            page.menu = None;
            let is_free = page
                .control
                .as_ref()
                .is_some_and(|control| control.can_operate && control.holder == PageHolder::Nobody);
            if is_free {
                page.send(PageInput::TakeControl);
            }
        }
        let Some(at) = place else {
            return;
        };
        page.pointer = at;
        let (clicks, mods) = (drag.clicks.max(1), keys::held(mods));
        match drag.phase {
            Phase::Down => {
                page.buttons |= button.bit();
                let buttons = page.buttons;
                page.send(PageInput::Button { button, down: true, at, buttons, clicks, mods });
            }
            Phase::Move if page.buttons != 0 => {
                page.send(PageInput::Move { at, buttons: page.buttons, mods });
            }
            Phase::Up if page.buttons & button.bit() != 0 => {
                page.buttons &= !button.bit();
                let buttons = page.buttons;
                if button == PageButton::Left && page.is_yours() {
                    page.last_copy_gesture = Some(Instant::now());
                }
                page.send(PageInput::Button { button, down: false, at, buttons, clicks, mods });
            }
            _ => {}
        }
    }

    /// Follows the pointer while no button is down.
    pub fn browser_pointer_moved(&mut self, x: f32, y: f32, mods: Mods) {
        let drags = self.browser.page.as_ref().is_some_and(|page| page.buttons != 0);
        if let Some(at) = self.page_place(x, y).filter(|_| !drags) {
            let mods = keys::held(mods);
            self.send_to_page(PageInput::Move { at, buttons: 0, mods });
        }
    }

    pub fn browser_wheel(&mut self, wheel: &WheelEvent) -> bool {
        let Some(at) = self.page_place(wheel.x, wheel.y) else {
            return false;
        };
        let Some((size, room)) =
            self.browser.page.as_ref().and_then(|page| page.size).zip(self.browser.room())
        else {
            return false;
        };
        let (scale, _) = page_fit(room, size);
        // The page counts how far it moves, not its content.
        let by = [-wheel.dx / scale, -wheel.dy / scale];
        if by.iter().all(|by| by.is_finite()) {
            self.send_to_page(PageInput::Wheel { at, by, mods: keys::held(wheel.mods) });
        }
        true
    }

    /// The shortcuts of a browser, wherever in it the keyboard is.
    pub fn browser_shortcut(&mut self, ev: &KeyEvent) -> bool {
        if !ev.mods.cmd || ev.mods.alt {
            return false;
        }
        let Key::Command(c) = ev.key else {
            return false;
        };
        let is_yours = self.browser.page().is_some_and(OpenPage::is_yours);
        match (c, ev.mods.shift) {
            ('l', false) => self.pending_focus_key = Some(BROWSER_ADDRESS.to_owned()),
            ('t', false) => self.new_browser_tab(),
            ('w', false) => {
                let Some(id) = self.shown_browser_tab().map(|tab| tab.tab_id.clone()) else {
                    return false;
                };
                self.close_browser_tab(&id);
            }
            ('[', true) | ('{', _) => self.cycle_browser_tab(false),
            (']', true) | ('}', _) => self.cycle_browser_tab(true),
            ('r', ignore_cache) if is_yours => self.reload_page(ignore_cache),
            ('[', false) if is_yours => self.page_back(),
            (']', false) if is_yours => self.page_forward(),
            _ => return false,
        }
        true
    }

    /// Sends a key that went down to the page. Shortcuts that mean nothing there stay with r3.
    pub fn browser_key_down(&mut self, ev: &KeyEvent, tx: &Tx) -> bool {
        if self.browser_shortcut(ev) {
            return true;
        }
        if ev.key == Key::Escape && ev.mods.shift {
            self.request_focus_composer();
            return true;
        }
        if ev.mods.cmd && !["a", "c", "x", "z"].iter().any(|c| ev.key == command(c)) {
            return false;
        }
        let Some(page) = self.browser.page.as_mut().filter(|page| page.is_yours()) else {
            return false;
        };
        if page.menu.is_some() && ev.key == Key::Escape {
            page.menu = None;
            return true;
        }
        // Text without a key behind it comes from an input method.
        if let Key::Text(text) = &ev.key
            && (text.chars().count() > 1 || (tx.physical_key().is_none() && !text.is_ascii()))
        {
            page.send(PageInput::Text(text.clone()));
            return true;
        }
        let named = keys::page_key(&ev.key, ev.mods, tx.physical_key(), tx.key_base());
        let Some((key, text)) = named else {
            return false;
        };
        let mods = keys::held(ev.mods);
        if (ev.mods.cmd || ev.mods.ctrl)
            && matches!(key.key.to_ascii_lowercase().as_str(), "c" | "x")
        {
            page.last_copy_gesture = Some(Instant::now());
        }
        page.send(PageInput::Key { key: key.clone(), down: true, text, mods });
        if ev.mods.cmd {
            // A Mac doesn't say when a key is let go that was pressed with ⌘.
            page.send(PageInput::Key { key, down: false, text: None, mods });
        } else if !page.keys.iter().any(|held| held.code == key.code) {
            page.keys.push(key);
        }
        true
    }

    pub fn browser_key_up(&mut self, ev: &KeyEvent, tx: &Tx) -> bool {
        let named = keys::page_key(&ev.key, ev.mods, tx.physical_key(), tx.key_base());
        let Some((page, (key, _))) = self.browser.page.as_mut().zip(named) else {
            return false;
        };
        let Some(at) = page.keys.iter().position(|held| held.code == key.code) else {
            return false;
        };
        let key = page.keys.remove(at);
        page.send(PageInput::Key { key, down: false, text: None, mods: keys::held(ev.mods) });
        true
    }

    pub fn paste_into_page(&mut self, text: &str) {
        if !text.is_empty() && self.browser.page().is_some_and(OpenPage::is_yours) {
            self.send_to_page(PageInput::Text(text.to_owned()));
        }
    }

    pub fn browser_page_focused(&mut self, focused: bool) {
        self.browser.has_keyboard = focused;
        if !focused && let Some(page) = &mut self.browser.page {
            page.release();
        }
        if self.is_browser_visible() {
            self.follow_panel_keyboard(BROWSER_PAGE, focused);
        }
    }

    // What the page asks

    pub fn choose_in_page(&mut self, index: usize) {
        if let Some(page) = &mut self.browser.page
            && let Some(menu) = page.menu.take()
        {
            page.send(PageInput::Choose { menu: menu.id, index });
        }
        self.pending_focus_key = Some(BROWSER_PAGE.to_owned());
    }

    pub fn answer_page(&mut self, accept: bool) {
        let Some(page) = self.browser.page.as_mut().filter(|page| page.is_yours()) else {
            return;
        };
        let Some(dialog) = page.control.as_mut().and_then(|control| control.dialog.take()) else {
            return;
        };
        let password = std::mem::replace(&mut page.password, TextEdit::new(""));
        let sign_in = dialog.sign_in.filter(|_| accept).map(|challenge| {
            Box::new(PageSignIn {
                challenge,
                name: page.name.text.clone(),
                password: password.text.clone(),
            })
        });
        let text = (accept && dialog.kind == "prompt").then(|| page.answer.text.clone());
        page.send(PageInput::Answer {
            dialog_id: dialog.id,
            accept,
            text,
            sign_in,
        });
        page.name = TextEdit::new("");
        self.pending_focus_key = Some(BROWSER_PAGE.to_owned());
    }

    /// Gives the page the files it asked for, bound to the exact environment, watch, tab, and
    /// chooser request that opened the dialog. Stale callbacks are ignored.
    pub fn give_page_files_for(
        &mut self,
        env_id: &str,
        watch: u64,
        thread_id: &str,
        tab_id: &str,
        request_id: &str,
        paths: Vec<PathBuf>,
    ) {
        if self.environment.environment_id != env_id || !self.can_browse() {
            return;
        }
        let Some(page) = self.browser.page.as_mut().filter(|page| {
            page.watch == watch
                && page.thread == thread_id
                && page.tab == tab_id
                && page.is_yours()
        }) else {
            return;
        };
        let Some(request) = page.wants_files.take_if(|req| req.id == request_id) else {
            return;
        };
        let (thread_id, tab_id) = (page.thread.clone(), page.tab.clone());
        self.send_live(ClientCommand::GiveBrowserFiles {
            thread_id,
            tab_id,
            request: request.id,
            paths,
        });
    }

    /// Saves a browser download bound to the exact environment, thread, and tab that requested it.
    pub fn save_page_file_for(
        &mut self,
        env_id: &str,
        thread_id: &str,
        tab_id: &str,
        file: &PageFile,
        to: PathBuf,
    ) {
        if self.environment.environment_id != env_id || !self.can_browse() {
            return;
        }
        let download = file.id.clone();
        self.send_live(ClientCommand::SaveBrowserDownload {
            thread_id: thread_id.to_owned(),
            tab_id: tab_id.to_owned(),
            download,
            to,
        });
        if let Some(page) = &mut self.browser.page
            && page.thread == thread_id
            && page.tab == tab_id
            && page.download.as_ref().is_some_and(|d| d.file.id == file.id)
        {
            page.download = None;
        }
    }

    pub fn dismiss_page_download(&mut self) {
        if let Some(page) = &mut self.browser.page {
            page.download = None;
        }
    }
}

fn command(c: &str) -> Key {
    Key::Command(c.chars().next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_lies_whole_in_the_middle_of_its_room() {
        assert_eq!(page_fit([800.0, 600.0], [800.0, 600.0]), (1.0, [0.0, 0.0]));
        assert_eq!(page_fit([800.0, 600.0], [400.0, 600.0]), (1.0, [200.0, 0.0]));
        assert_eq!(page_fit([400.0, 400.0], [800.0, 400.0]), (0.5, [0.0, 100.0]));
    }

    fn news(revision: u64, tab_id: &str, change: BrowserTabChange) -> BrowserNews {
        BrowserNews {
            thread_id: "t".to_owned(),
            tab_id: tab_id.to_owned(),
            epoch: "e".to_owned(),
            revision,
            change,
        }
    }

    fn tab(id: &str) -> BrowserTab {
        BrowserTab { thread_id: "t".to_owned(), tab_id: id.to_owned(), ..BrowserTab::default() }
    }

    #[test]
    fn a_closed_tab_gives_way_to_the_one_that_opened_it_or_its_neighbour() {
        let mut browser = Browser::default();
        let ids = ["a", "b", "c", "d"];
        for (at, id) in ids.into_iter().enumerate() {
            let mut tab = tab(id);
            tab.opener = (id == "d").then(|| "a".to_owned());
            browser.hear(news(at as u64 + 1, id, BrowserTabChange::Now(Box::new(tab))));
        }
        let shown = |browser: &Browser| browser.to_show("t").map(|tab| tab.tab_id.clone());
        assert_eq!(shown(&browser).as_deref(), Some("d"), "the newest");
        browser.shown.insert("t".to_owned(), Shown::Tab("d".to_owned()));
        browser.hear(news(5, "d", BrowserTabChange::Closed));
        assert_eq!(shown(&browser).as_deref(), Some("a"));
        browser.hear(news(6, "a", BrowserTabChange::Closed));
        assert_eq!(shown(&browser).as_deref(), Some("b"));
        browser.hear(news(6, "b", BrowserTabChange::Closed));
        assert_eq!(shown(&browser).as_deref(), Some("b"), "a change counts once");
        browser.hear(news(7, "b", BrowserTabChange::Closed));
        browser.hear(news(8, "c", BrowserTabChange::Closed));
        assert_eq!(shown(&browser), None);
    }

    #[test]
    fn only_a_page_that_is_newly_shown_is_revealed() {
        let mut browser = Browser::default();
        let mut open = tab("a");
        open.revealed = true;
        let now = |tab: &BrowserTab| BrowserTabChange::Now(Box::new(tab.clone()));
        assert!(browser.hear(news(1, "a", now(&open))).is_none(), "the thread was never looked at");
        browser.tabs.get_mut("t").unwrap().is_listed = true;
        assert!(browser.hear(news(2, "a", now(&open))).is_none(), "it was there before");
        open.reveal_request = Some(("r1".to_owned(), true));
        assert!(browser.hear(news(3, "a", now(&open))).is_some());
        assert!(browser.hear(news(4, "a", now(&open))).is_none(), "once for each time it is asked");
        let mut other = tab("b");
        assert!(browser.hear(news(5, "b", now(&other))).is_none(), "nobody asked");
        other.tab_id = "c".to_owned();
        other.revealed = true;
        assert!(browser.hear(news(6, "c", now(&other))).is_some());
    }
}

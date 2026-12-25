#![forbid(unsafe_code)]

//! Threads of the other saved servers, in one list with those of the open one.
//!
//! One server is open at a time, and all but the list of threads is about that one. Each other
//! saved server gets a bridge of its own that only follows its threads. Picking one of them opens
//! its server. A server reached over SSH isn't followed, as that takes a tunnel, and may take a
//! password.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::Tx;
use uuid::Uuid;

use super::sidebar_index::child_asks_among;
use super::types::contains_ignore_ascii_case;
use super::{AppState, ConnectionState, PendingOpen, ThreadFilter};
use crate::client::{AuthMode, ClientCommand, ClientEvent, ConnectConfig, ServerBridge};
use crate::protocol::{
    AuthSessionState, ParsedThreadLink, ProjectShell, ThreadChange, ThreadShell, is_loopback_host,
    now_iso8601_utc, single_line_title,
};

/// How long to leave a server alone that answered, but not as a T3 server does.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(60);
const OPERATE: &str = "orchestration:operate";

/// How r3 gets into a server.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Way {
    Direct(ConnectConfig),
    /// Over T3 Connect, with the account that is signed in.
    Cloud { account_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Refusal {
    SignIn,
    Approval,
    /// Another server answers at its address.
    Replaced,
}

/// Whether what is known of a server is up to date.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    Connecting,
    Live,
    Offline,
    /// It has to be opened to sort this out.
    Refused(Refusal),
}

impl Reach {
    /// What to say of a server that isn't live.
    pub fn trouble(self) -> Option<&'static str> {
        match self {
            Reach::Live => None,
            Reach::Connecting => Some("connecting"),
            Reach::Offline => Some("offline"),
            Reach::Refused(Refusal::SignIn) => Some("sign in again"),
            Reach::Refused(Refusal::Approval) => Some("needs approval"),
            Reach::Refused(Refusal::Replaced) => Some("changed"),
        }
    }
}

pub struct OtherServer {
    pub id: String,
    pub label: String,
    pub reach: Reach,
    pub projects: Vec<ProjectShell>,
    pub threads: Vec<ThreadShell>,
    tracks_visits: bool,
    auth: AuthSessionState,
    /// What its bridge was started with. `None` until it is started, or when it should be again.
    way: Option<Way>,
    bridge: Option<ServerBridge>,
    /// Its bridge got in, and keeps coming back when the connection drops.
    joined: bool,
    try_again_at: Option<Instant>,
    /// Changes on their way, by their command.
    sent: HashMap<String, (String, ThreadChange)>,
}

impl OtherServer {
    pub fn new(id: String, label: String) -> Self {
        Self {
            id,
            label,
            reach: Reach::Connecting,
            projects: Vec::new(),
            threads: Vec::new(),
            tracks_visits: false,
            auth: AuthSessionState::default(),
            way: None,
            bridge: None,
            joined: false,
            try_again_at: None,
            sent: HashMap::new(),
        }
    }

    pub fn thread(&self, id: &str) -> Option<&ThreadShell> {
        self.threads.iter().find(|t| t.id == id)
    }

    pub fn project_title(&self, project_id: &str) -> &str {
        let title = self.projects.iter().find(|p| p.id == project_id).map(|p| p.title.trim());
        title.filter(|t| !t.is_empty()).unwrap_or("No project")
    }

    /// Whether the server keeps track of what was seen.
    pub fn tracks_visits(&self) -> bool {
        self.tracks_visits
    }

    /// Whether threads there can be settled from here.
    pub fn can_organize(&self) -> bool {
        self.reach == Reach::Live
            && !self.auth.unknown
            && (!self.auth.authenticated || self.auth.grants_scope(OPERATE))
    }

    fn close(&mut self) {
        self.sent.clear();
        self.joined = false;
        if let Some(bridge) = self.bridge.take() {
            bridge.retire();
        }
    }

    fn refuse(&mut self, why: Refusal) {
        self.reach = Reach::Refused(why);
        self.projects.clear();
        self.threads.clear();
        self.close();
    }
}

impl Drop for OtherServer {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
pub struct OtherServers {
    list: Vec<OtherServer>,
    /// Goes up whenever something about them may have changed, so that the thread list needn't
    /// look at every thread of theirs to know.
    rev: u64,
    /// The far ends of the bridges a test's app started, by server.
    #[cfg(test)]
    pub(super) wires: HashMap<String, Wire>,
}

#[cfg(test)]
pub(super) type Wire =
    (std::sync::mpsc::Receiver<ClientCommand>, std::sync::mpsc::Sender<ClientEvent>);

impl OtherServers {
    pub fn list(&self) -> &[OtherServer] {
        &self.list
    }

    pub fn list_mut(&mut self) -> &mut Vec<OtherServer> {
        self.rev += 1;
        &mut self.list
    }

    pub fn rev(&self) -> u64 {
        self.rev
    }

    pub fn get(&self, id: &str) -> Option<&OtherServer> {
        self.list.iter().find(|o| o.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut OtherServer> {
        self.list_mut().iter_mut().find(|o| o.id == id)
    }

    /// A thread of any of them, and its server.
    pub fn find_thread(&self, thread_id: &str) -> Option<(&OtherServer, &ThreadShell)> {
        self.list.iter().find_map(|o| Some((o, o.thread(thread_id)?)))
    }

    #[cfg(not(test))]
    fn start_bridge(&mut self, _id: &str) -> ServerBridge {
        ServerBridge::follow_threads()
    }

    #[cfg(test)]
    fn start_bridge(&mut self, id: &str) -> ServerBridge {
        let (bridge, commands, events) = ServerBridge::recording_and_answering();
        self.wires.insert(id.to_owned(), (commands, events));
        bridge
    }
}

/// A server r3 can follow or already does.
struct KnownServer {
    id: String,
    /// What it calls itself.
    name: String,
    /// The same, and where it is when another one has that name.
    label: String,
    way: Way,
}

impl KnownServer {
    fn new(id: &str, name: &str, way: Way) -> Self {
        let name = match name.trim() {
            "" => "Unnamed server",
            name => name,
        };
        Self { id: id.to_owned(), name: name.to_owned(), label: name.to_owned(), way }
    }

    /// Where it is, in short.
    fn address(&self) -> &str {
        let Way::Direct(cfg) = &self.way else { return "T3 Connect" };
        let at = cfg.base_url.split_once("://").map_or(cfg.base_url.as_str(), |(_, at)| at);
        let at = at.trim_end_matches('/');
        match at.rfind(':') {
            // On this computer only the port tells it from the others.
            Some(port) if is_loopback_host(&at[..port]) => &at[port..],
            _ => at,
        }
    }
}

/// A saved server that isn't open, for the menu that picks whose threads are listed.
pub struct ServerChoice {
    pub id: String,
    pub label: String,
    pub listed: bool,
    pub reach: Option<Reach>,
}

/// A thread of another server, as the list shows it.
pub struct ThreadElsewhere<'a> {
    pub server: &'a OtherServer,
    pub thread: &'a ThreadShell,
    /// Its subagent or side chat that waits on the user.
    pub ask: Option<&'a ThreadShell>,
    pub unseen: bool,
    /// Where it goes among the active threads. The least comes first.
    pub place: String,
}

/// The other servers' threads, sorted like the ones of the open server.
#[derive(Default)]
pub struct ThreadsElsewhere<'a> {
    pub pinned: Vec<ThreadElsewhere<'a>>,
    pub active: Vec<ThreadElsewhere<'a>>,
    pub working: Vec<ThreadElsewhere<'a>>,
    pub snoozed: Vec<ThreadElsewhere<'a>>,
    pub settled: Vec<ThreadElsewhere<'a>>,
}

impl AppState {
    /// Before r3 kept a list of the T3 Connect servers opened from here, their sessions told.
    pub(super) fn remember_opened_connect_servers(&mut self) {
        let sessions = self.persisted.cached_connect_sessions.values();
        for session in sessions {
            let opened = &mut self.persisted.opened_connect_servers;
            opened.entry(session.environment_id.clone()).or_insert_with(|| session.label.clone());
        }
    }

    fn known_other_servers(&self) -> Vec<KnownServer> {
        let open = self.environment.environment_id.as_str();
        let mut known: Vec<KnownServer> = Vec::new();
        for saved in &self.persisted.saved_environments {
            if saved.id.is_empty() || saved.id == open || known.iter().any(|k| k.id == saved.id) {
                continue;
            }
            // r3's own local server is there while r3 runs it, and no longer.
            if saved.managed_local && self.local_server_url.as_ref() != Some(&saved.base_url) {
                continue;
            }
            let way = Way::Direct(ConnectConfig {
                base_url: saved.base_url.clone(),
                credential: saved.bearer_token.clone(),
                auth_mode: AuthMode::BearerToken,
                expected_environment_id: Some(saved.id.clone()),
                require_https: saved.paired_over_https,
            });
            known.push(KnownServer::new(&saved.id, &saved.label, way));
        }
        // Only those that were opened from here. The others may need approval first.
        if let Some(account) = self.cloud_account() {
            let there = &self.cloud_environments;
            let mut cloud: Vec<(&String, &String)> = self
                .persisted
                .opened_connect_servers
                .iter()
                .filter(|(id, _)| there.is_empty() || there.iter().any(|e| e.environment_id == **id))
                .collect();
            cloud.sort_by_key(|(id, name)| (*name, *id));
            for (id, name) in cloud {
                if id.is_empty() || id == open || known.iter().any(|k| k.id == *id) {
                    continue;
                }
                let way = Way::Cloud { account_id: account.account_id.clone() };
                known.push(KnownServer::new(id, name, way));
            }
        }
        // Servers are called what their computer is, and one computer can have several.
        for i in 0..known.len() {
            let name = known[i].name.as_str();
            let is_shared = name == self.environment.label.trim()
                || known.iter().enumerate().any(|(j, other)| j != i && other.name == name);
            if is_shared {
                known[i].label = format!("{name} ({})", known[i].address());
            }
        }
        known
    }

    /// Keeps what a server calls itself now.
    fn remember_server_name(&mut self, id: &str, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        let saved = self.persisted.saved_environments.iter_mut().filter(|e| e.id == id);
        let saved = saved.map(|e| &mut e.label);
        let opened = self.persisted.opened_connect_servers.get_mut(id);
        let mut changed = false;
        for label in saved.chain(opened).filter(|label| *label != name) {
            *label = name.to_owned();
            changed = true;
        }
        if changed {
            self.save_persisted();
        }
    }

    pub fn is_server_hidden(&self, id: &str) -> bool {
        self.persisted.hidden_servers.iter().any(|hidden| hidden == id)
    }

    /// The saved servers whose threads can be listed beside those of the open one.
    pub fn server_choices(&self) -> Vec<ServerChoice> {
        self.known_other_servers()
            .into_iter()
            .map(|known| ServerChoice {
                listed: !self.is_server_hidden(&known.id),
                reach: self.other_servers.get(&known.id).map(|o| o.reach),
                id: known.id,
                label: known.label,
            })
            .collect()
    }

    pub fn set_server_listed(&mut self, id: &str, listed: bool) {
        self.persisted.hidden_servers.retain(|hidden| hidden != id);
        if !listed {
            self.persisted.hidden_servers.push(id.to_owned());
        }
        self.save_persisted();
        self.sync_other_servers();
    }

    /// Follows the servers that should be followed, and lets go of the rest.
    fn sync_other_servers(&mut self) -> bool {
        match self.connection {
            ConnectionState::Connected { .. } | ConnectionState::Offline { .. } => {}
            // The server being opened comes first, and nothing changes until it is known which
            // one that is.
            ConnectionState::Connecting(_) => return false,
            ConnectionState::Disconnected => {
                let some = !self.other_servers.list.is_empty();
                if some {
                    self.other_servers.list_mut().clear();
                }
                return some;
            }
        }
        let known = self.known_other_servers();
        let wanted: Vec<KnownServer> =
            known.into_iter().filter(|k| !self.is_server_hidden(&k.id)).collect();
        let stays = |o: &OtherServer| wanted.iter().any(|w| w.id == o.id);
        let mut changed = !self.other_servers.list.iter().all(stays);
        if changed {
            self.other_servers.list_mut().retain(stays);
        }
        let now = Instant::now();
        for known in wanted {
            let at = self.other_servers.list.iter().position(|o| o.id == known.id);
            if at.is_none_or(|at| self.other_servers.list[at].label != known.label) {
                changed = true;
                let list = self.other_servers.list_mut();
                match at {
                    Some(at) => list[at].label.clone_from(&known.label),
                    None => list.push(OtherServer::new(known.id.clone(), known.label.clone())),
                }
            }
            let at = at.unwrap_or(self.other_servers.list.len() - 1);
            let server = &mut self.other_servers.list[at];
            server.try_again_at.take_if(|at| now >= *at).inspect(|_| server.way = None);
            if server.way.as_ref() != Some(&known.way) {
                self.start_following(known);
                changed = true;
            }
        }
        changed
    }

    fn start_following(&mut self, KnownServer { id, name, way, .. }: KnownServer) {
        let cloud = matches!(way, Way::Cloud { .. });
        let (account, key) = if cloud {
            (self.cloud_account().cloned(), self.ensure_dpop_keypair())
        } else {
            (None, None)
        };
        let cached_session = self.persisted.cached_connect_sessions.get(&id).cloned();
        let waker = self.window_waker.clone();
        let bridge = self.other_servers.start_bridge(&id);
        if let Some(waker) = waker {
            bridge.set_waker(move || waker());
        }
        let Some(server) = self.other_servers.get_mut(&id) else { return };
        server.close();
        server.try_again_at = None;
        server.reach = Reach::Connecting;
        server.way = Some(way.clone());
        match (way, account, key) {
            (Way::Direct(cfg), ..) => bridge.send(ClientCommand::Connect(cfg)),
            (Way::Cloud { .. }, Some(account), Some(dpop_key)) => {
                bridge.send(ClientCommand::ConnectT3ConnectEnvironment {
                    account: Box::new(account),
                    dpop_key,
                    environment_id: id,
                    label: name,
                    cached_session: cached_session.map(Box::new),
                });
            }
            (Way::Cloud { .. }, ..) => {
                server.refuse(Refusal::SignIn);
                bridge.retire();
                return;
            }
        }
        server.bridge = Some(bridge);
    }

    /// Hears what the followed servers say.
    pub fn poll_other_servers(&mut self, tx: &mut Tx) -> bool {
        if self.bridge.is_none() {
            return false;
        }
        let mut dirty = self.sync_other_servers();
        let mut heard: Vec<(String, Vec<ClientEvent>)> = Vec::new();
        for server in &self.other_servers.list {
            if let Some(at) = server.try_again_at {
                tx.wake_after(at.saturating_duration_since(Instant::now()));
            }
            let events = server.bridge.as_ref().map(ServerBridge::drain).unwrap_or_default();
            if !events.is_empty() {
                heard.push((server.id.clone(), events));
            }
        }
        for (id, events) in heard {
            dirty = true;
            for event in events {
                self.hear_other_server(&id, event);
            }
        }
        dirty
    }

    fn hear_other_server(&mut self, id: &str, event: ClientEvent) {
        match event {
            // These are r3's own business, whichever bridge they come from.
            ClientEvent::CloudAccountTokenRotated(token) => {
                return self.cloud_token_rotated(Some(id), token);
            }
            ClientEvent::ConnectHostSessionCached(_) | ClientEvent::ConnectHostSessionCleared(_) => {
                return self.apply_event(event);
            }
            _ => {}
        }
        let Some(server) = self.other_servers.get_mut(id) else { return };
        // Which thread there may be news of: one of them, or any.
        let news: Option<String> = match event {
            ClientEvent::Connected { descriptor, ws_live, .. } => {
                server.joined = true;
                server.reach = if ws_live { Reach::Live } else { Reach::Offline };
                server.tracks_visits = descriptor.capabilities.thread_visited_tracking == Some(true);
                return self.remember_server_name(id, &descriptor.label);
            }
            ClientEvent::SessionLoaded(auth) => {
                server.auth = auth;
                return;
            }
            ClientEvent::WsStatus(live) => {
                server.reach = if live { Reach::Live } else { Reach::Offline };
                return;
            }
            ClientEvent::ConnectionOffline { .. } => {
                server.reach = Reach::Offline;
                return;
            }
            ClientEvent::SessionRevoked(_) => return server.refuse(Refusal::SignIn),
            ClientEvent::ConnectApprovalPending { .. } => return server.refuse(Refusal::Approval),
            ClientEvent::IdentityMismatch { .. } => return server.refuse(Refusal::Replaced),
            ClientEvent::Error(_) => {
                // Its worker gave up. Once it got in, this is about something smaller.
                if !server.joined {
                    server.reach = Reach::Offline;
                    server.close();
                    server.try_again_at = Some(Instant::now() + TRY_AGAIN_AFTER);
                }
                return;
            }
            ClientEvent::ShellLoaded(list) => {
                server.projects = list.projects;
                server.threads = list.threads;
                server.threads.retain(|t| !t.is_archived() && t.deleted_at.is_none());
                None
            }
            ClientEvent::ThreadUpdated(thread) => {
                let thread_id = thread.id.clone();
                if thread.is_archived() || thread.deleted_at.is_some() {
                    server.threads.retain(|t| t.id != thread_id);
                } else {
                    super::upsert_by(&mut server.threads, *thread, |a, b| a.id == b.id);
                }
                Some(thread_id)
            }
            ClientEvent::ThreadPatched { thread_id, patch } => {
                if let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) {
                    thread.apply_patch(&patch);
                }
                server.threads.retain(|t| !t.is_archived() && t.deleted_at.is_none());
                Some(thread_id)
            }
            ClientEvent::ThreadRemoved(thread_id) => {
                server.threads.retain(|t| t.id != thread_id);
                return;
            }
            ClientEvent::ProjectUpdated(project) => {
                super::upsert_by(&mut server.projects, *project, |a, b| a.id == b.id);
                return;
            }
            ClientEvent::ProjectsEnriched(projects) => {
                for project in projects {
                    if let Some(slot) = server.projects.iter_mut().find(|p| p.id == project.id) {
                        *slot = project;
                    }
                }
                return;
            }
            ClientEvent::ProjectRemoved(project_id) => {
                server.projects.retain(|p| p.id != project_id);
                return;
            }
            ClientEvent::ThreadChangeFinished { command_id, result } => {
                let Some((thread_id, change)) = server.sent.remove(&command_id) else { return };
                let Err(error) = result else { return };
                let name = match server.thread(&thread_id).map(|t| single_line_title(&t.title)) {
                    Some(title) if !title.is_empty() => format!("“{title}”"),
                    _ => "The thread".to_owned(),
                };
                let (how, label) = (change.participle(), server.label.clone());
                // It is where the user put it, and not where the server has it.
                if let Some(bridge) = &server.bridge {
                    bridge.send(ClientCommand::RefreshShell);
                }
                self.set_error_banner(format!("{name} on {label} couldn’t be {how}: {error}"));
                return;
            }
            _ => return,
        };
        self.note_news_elsewhere(id, news.as_deref(), Instant::now());
    }

    /// Keeps the new token of the T3 Connect account, which bridge `from` got, and tells the other
    /// bridges.
    pub(super) fn cloud_token_rotated(&mut self, from: Option<&str>, token: String) {
        for server in self.other_servers.list.iter().filter(|o| Some(o.id.as_str()) != from) {
            if let (Some(Way::Cloud { .. }), Some(bridge)) = (&server.way, &server.bridge) {
                bridge.send(ClientCommand::UseCloudToken(token.clone()));
            }
        }
        if from.is_some()
            && let Some(bridge) = &self.bridge
        {
            bridge.send(ClientCommand::UseCloudToken(token.clone()));
        }
        if let Some(account) = self.persisted.cloud_account.as_mut() {
            account.client_token = token;
            self.save_persisted();
        }
    }

    /// The network or the computer is back: looks at the servers at once.
    pub(super) fn wake_other_servers(&mut self) {
        for server in self.other_servers.list_mut() {
            if server.try_again_at.take().is_some() {
                server.way = None;
            } else if let Some(bridge) = &server.bridge {
                bridge.send(ClientCommand::WakeProbe);
            }
        }
    }

    /// Another server is about to take the place of the open one, whose threads stay in the list.
    pub(super) fn keep_threads_of_open_server(&mut self, next: &str) {
        let left = &self.environment;
        if left.environment_id.is_empty()
            || left.environment_id == next
            || self.other_servers.get(&left.environment_id).is_some()
        {
            return;
        }
        let mut server = OtherServer::new(left.environment_id.clone(), left.label.clone());
        server.tracks_visits = self.server_tracks_visits();
        server.projects = self.projects.to_vec();
        server.threads = self
            .threads
            .iter()
            .filter(|t| {
                !self.draft_threads.contains(&t.id) && !self.in_flight_launches.contains_key(&t.id)
            })
            .cloned()
            .collect();
        self.other_servers.list_mut().push(server);
    }

    /// Every followed thread's id, for what is kept by thread whichever server it is on.
    pub(super) fn thread_ids_elsewhere(&self) -> HashSet<String> {
        self.other_servers.list.iter().flat_map(|o| &o.threads).map(|t| t.id.clone()).collect()
    }

    pub(super) fn is_unseen_elsewhere(&self, server: &OtherServer, thread: &ThreadShell) -> bool {
        thread.is_in_inbox()
            && !thread.is_working_or_waiting()
            && !thread.needs_attention()
            && self.finished_after_last_visit_elsewhere(server, thread) == Some(true)
    }

    /// Threads on other servers for the Dock badge, by the same rule as the open server's.
    pub(super) fn threads_to_look_at_elsewhere(&self) -> usize {
        let servers = self.other_servers.list.iter();
        servers
            .map(|server| {
                let asks = child_asks_among(&server.threads);
                let threads = server.threads.iter().filter(|t| t.is_in_inbox());
                threads
                    .filter(|t| {
                        t.needs_attention()
                            || asks.contains_key(t.id.as_str())
                            || self.is_unseen_elsewhere(server, t)
                    })
                    .count()
            })
            .sum()
    }

    /// The other servers' threads that `keep` takes, in no order.
    fn elsewhere<'a>(
        &'a self,
        keep: impl Fn(&OtherServer, &ThreadShell) -> bool,
    ) -> Vec<ThreadElsewhere<'a>> {
        let mut out = Vec::new();
        // A project is on one server.
        if self.scoped_project_id.is_some() {
            return out;
        }
        for server in &self.other_servers.list {
            let asks = child_asks_among(&server.threads);
            let side_chats = super::sidebar_index::side_chats_among(&server.threads);
            for thread in server.threads.iter().filter(|t| t.is_listed() && !t.is_archived()) {
                if keep(server, thread) {
                    out.push(ThreadElsewhere {
                        server,
                        thread,
                        ask: asks.get(thread.id.as_str()).copied(),
                        unseen: self.is_unseen_elsewhere(server, thread),
                        place: self.inbox_thread_sort_key_with_side_chats(thread, &side_chats),
                    });
                }
            }
        }
        out
    }

    pub fn threads_elsewhere(&self) -> ThreadsElsewhere<'_> {
        let mut lists = ThreadsElsewhere::default();
        for row in self.elsewhere(|_, _| true) {
            let t = row.thread;
            let list = if t.is_settled() {
                &mut lists.settled
            } else if t.is_snoozed() {
                &mut lists.snoozed
            } else if t.is_pinned() {
                &mut lists.pinned
            } else if self.is_working_quietly(t) && row.ask.is_none() {
                &mut lists.working
            } else {
                &mut lists.active
            };
            list.push(row);
        }
        lists.pinned.sort_by(|a, b| {
            b.thread.pinned_at.cmp(&a.thread.pinned_at).then_with(|| a.thread.id.cmp(&b.thread.id))
        });
        lists.active.sort_by(|a, b| (&a.place, &a.thread.id).cmp(&(&b.place, &b.thread.id)));
        lists
    }

    /// One of them, for a row that is drawn later.
    pub fn thread_elsewhere(&self, server_id: &str, thread_id: &str) -> Option<ThreadElsewhere<'_>> {
        let server = self.other_servers.get(server_id)?;
        let thread = server.thread(thread_id)?;
        Some(ThreadElsewhere {
            server,
            thread,
            ask: child_asks_among(&server.threads).get(thread_id).copied(),
            unseen: self.is_unseen_elsewhere(server, thread),
            place: String::new(),
        })
    }

    /// The ones a search in the thread list finds, the latest first. Only their names are
    /// searched, as the text of a conversation is on its server.
    pub fn search_elsewhere(&self) -> Vec<ThreadElsewhere<'_>> {
        let query = self.search.text.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found = self.elsewhere(|server, t| {
            let has = |text: &str| contains_ignore_ascii_case(text, &query);
            self.thread_by_id(&t.id).is_none()
                && (has(&t.title)
                    || has(server.project_title(&t.project_id))
                    || has(&server.label)
                    || t.branch.as_deref().is_some_and(has)
                    || t.group.as_ref().is_some_and(|g| has(&g.name)))
        });
        found.sort_by(|a, b| {
            let at = |row: &ThreadElsewhere<'_>| row.thread.display_activity_timestamp().to_owned();
            at(b).cmp(&at(a)).then_with(|| a.thread.id.cmp(&b.thread.id))
        });
        found
    }

    /// The classic list's folders of the other servers: the server, the project's name, and its
    /// threads that pass the filter and the search.
    pub fn folders_elsewhere(&self) -> Vec<(&OtherServer, &str, Vec<ThreadElsewhere<'_>>)> {
        let searched = !self.search.text.trim().is_empty();
        let mut rows = if searched { self.search_elsewhere() } else { self.elsewhere(|_, _| true) };
        rows.retain(|row| match self.thread_filter {
            ThreadFilter::Active => !row.thread.is_settled(),
            ThreadFilter::Settled => row.thread.is_settled(),
            // The archive is asked for, and only the open server is.
            ThreadFilter::Archived => false,
        });
        rows.sort_by(|a, b| (&a.place, &a.thread.id).cmp(&(&b.place, &b.thread.id)));
        let mut folders: Vec<(&OtherServer, &str, Vec<ThreadElsewhere<'_>>)> = Vec::new();
        for row in rows {
            let title = row.server.project_title(&row.thread.project_id);
            let folder = folders.iter_mut().find(|(s, t, _)| s.id == row.server.id && *t == title);
            match folder {
                Some((_, _, rows)) => rows.push(row),
                None => folders.push((row.server, title, vec![row])),
            }
        }
        folders.sort_by_cached_key(|(server, title, _)| {
            (server.label.to_lowercase(), title.to_lowercase())
        });
        folders
    }

    /// Opens a thread of another server, which becomes the open one.
    pub fn open_thread_elsewhere(&mut self, server_id: &str, thread_id: &str) {
        let Some(server) = self.other_servers.get(server_id) else { return };
        if server.reach == Reach::Offline {
            let label = server.label.clone();
            self.set_notice_banner(format!("{label} can’t be reached right now."));
            return;
        }
        let link = ParsedThreadLink {
            environment_id: Some(server_id.to_owned()),
            thread_id: thread_id.to_owned(),
            hosted: true,
        };
        self.open_thread_link(link, false);
    }

    /// Opens a saved server, and then `thread_id` on it. `false` when r3 doesn't know the server.
    pub(super) fn open_thread_on_server(&mut self, server_id: &str, thread_id: String) -> bool {
        let saved = self.persisted.saved_environments.iter().find(|e| e.id == server_id).cloned();
        let cloud = self
            .cloud_environments
            .iter()
            .find(|e| e.environment_id == server_id)
            .map(|e| e.label.clone())
            .or_else(|| self.persisted.opened_connect_servers.get(server_id).cloned());
        if saved.is_none() && cloud.is_none() {
            return false;
        }
        if self.is_connecting() || self.pending_disconnect_confirm.is_some() {
            self.set_notice_banner("r3 is already changing servers. Try again in a moment.");
            return true;
        }
        self.pending_open_thread = Some(PendingOpen { server: server_id.to_owned(), thread_id });
        if let Some(saved) = saved {
            self.connect_saved_environment(saved);
        } else if let Some(label) = cloud {
            self.connect_t3_connect_environment(server_id.to_owned(), label);
        }
        if !self.is_connecting() && self.pending_disconnect_confirm.is_none() {
            self.pending_open_thread = None;
            self.set_notice_banner("T3 Connect is busy. Try again in a moment.");
        }
        true
    }

    /// Whether this thread's server is being opened to show it.
    pub fn is_opening_thread(&self, server_id: &str, thread_id: &str) -> bool {
        self.pending_open_thread
            .as_ref()
            .is_some_and(|p| p.server == server_id && p.thread_id == thread_id)
    }

    /// Settles a thread of another server, or takes it back to the inbox.
    pub fn settle_thread_elsewhere(&mut self, server_id: &str, thread_id: &str, settled: bool) {
        let Some(server) = self.other_servers.get_mut(server_id).filter(|o| o.can_organize()) else {
            return;
        };
        let change = if settled { ThreadChange::Settle } else { ThreadChange::Unsettle };
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else { return };
        thread.set_place(change.moved(&thread.place(), &now_iso8601_utc()));
        if let Some(bridge) = &server.bridge {
            let command_id = Uuid::new_v4().to_string();
            server.sent.insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        self.sync_dock_badge();
    }
}

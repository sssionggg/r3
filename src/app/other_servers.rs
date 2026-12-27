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

use super::env_catalog::{build_connect_route_targets, normalize_origin, route_label};
use super::environments::EnvironmentSessionData;
use super::sidebar_index::child_asks_among;
use super::types::contains_ignore_ascii_case;
use super::{AppState, ConnectionState, FeedState, PendingOpen, ThreadFilter};
use crate::client::{AuthMode, ClientCommand, ClientEvent, ConnectConfig, ServerBridge};
use crate::protocol::{
    AuthSessionState, ParsedThreadLink, ProjectShell, ThreadChange, ThreadShell, is_loopback_host,
    now_iso8601_utc, single_line_title,
};
use crate::storage::{CatalogRoute, RouteKind};

/// How long to leave a server alone that answered, but not as a T3 server does.
const TRY_AGAIN_AFTER: Duration = Duration::from_secs(60);
const OPERATE: &str = "orchestration:operate";

/// How r3 gets into a server.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Way {
    Direct(ConnectConfig),
    /// Over T3 Connect, with the account that is signed in.
    Cloud { account_id: String },
    /// Multi-route failover from `PersistedState::environment_catalog`.
    Catalog {
        account_id: Option<String>,
        routes: Vec<CatalogRoute>,
    },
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
    /// Full live per-environment session state (swapped in O(1) when focused).
    pub(crate) live: Box<EnvironmentSessionData>,
    pub(crate) tracks_visits: bool,
    pub(crate) auth: AuthSessionState,
    /// What its bridge was started with. `None` until it is started, or when it should be again.
    way: Option<Way>,
    /// True right after packing a live focused environment into the pool so `sync_other_servers`
    /// adopts its `Way` without restarting its already-live `ServerBridge`.
    synced_from_focus: bool,
    pub(crate) bridge: Option<ServerBridge>,
    /// Its bridge got in, and keeps coming back when the connection drops.
    pub(crate) joined: bool,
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
            live: Box::new(EnvironmentSessionData::default()),
            tracks_visits: false,
            auth: AuthSessionState::default(),
            way: None,
            synced_from_focus: false,
            bridge: None,
            joined: false,
            try_again_at: None,
            sent: HashMap::new(),
        }
    }

    pub(crate) fn mark_way_synced(&mut self) {
        self.synced_from_focus = true;
    }

    pub(crate) fn direct_base_url(&self) -> Option<String> {
        match &self.way {
            Some(Way::Direct(cfg)) => Some(cfg.base_url.clone()),
            Some(Way::Catalog { routes, .. }) => routes.iter().find_map(|r| r.base_url.clone()),
            _ => None,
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

    pub(crate) fn get_mut_pub(&mut self, id: &str) -> Option<&mut OtherServer> {
        self.get_mut(id)
    }

    /// A thread of any of them, and its server.
    pub fn find_thread(&self, thread_id: &str) -> Option<(&OtherServer, &ThreadShell)> {
        self.list.iter().find_map(|o| Some((o, o.thread(thread_id)?)))
    }

    #[cfg(not(test))]
    fn start_bridge(&mut self, _id: &str) -> ServerBridge {
        ServerBridge::spawn_background()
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
    fn address(&self) -> String {
        match &self.way {
            Way::Cloud { .. } => "T3 Connect".to_owned(),
            Way::Direct(cfg) => {
                let at = cfg
                    .base_url
                    .split_once("://")
                    .map_or(cfg.base_url.as_str(), |(_, at)| at);
                let at = at.trim_end_matches('/');
                match at.rfind(':') {
                    // On this computer only the port tells it from the others.
                    Some(port) if is_loopback_host(&at[..port]) => at[port..].to_owned(),
                    _ => at.to_owned(),
                }
            }
            Way::Catalog { routes, .. } => routes
                .first()
                .map(route_label)
                .unwrap_or_else(|| "Multi-route".to_owned()),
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
        let mut disabled_catalog_ids: HashSet<&str> = HashSet::new();

        // 1. Multi-route catalog environments (respecting `enabled` and `local_environment_enabled`).
        for cat in &self.persisted.environment_catalog {
            if cat.environment_id.is_empty() || cat.environment_id == open {
                continue;
            }
            if !cat.enabled || (cat.is_local && !self.persisted.local_environment_enabled) {
                disabled_catalog_ids.insert(cat.environment_id.as_str());
                continue;
            }
            if cat.routes.is_empty() || known.iter().any(|k| k.id == cat.environment_id) {
                continue;
            }
            // Skip managed local servers that aren't currently running.
            let active_routes: Vec<CatalogRoute> = cat
                .routes
                .iter()
                .filter(|r| {
                    !r.managed_local
                        || self.local_server_url.as_deref().and_then(normalize_origin)
                            == r.base_url.as_deref().and_then(normalize_origin)
                })
                .cloned()
                .collect();
            if active_routes.is_empty() {
                continue;
            }
            let has_non_cloud = active_routes
                .iter()
                .any(|r| r.kind != RouteKind::Relay && !matches!(r.auth, crate::storage::RouteAuth::T3Connect));
            if !has_non_cloud && self.cloud_account().is_none() {
                continue;
            }
            let way = Way::Catalog {
                account_id: self.cloud_account().map(|a| a.account_id.clone()),
                routes: active_routes,
            };
            known.push(KnownServer::new(&cat.environment_id, &cat.label, way));
        }

        // 2. Legacy `saved_environments` fallback (for environments not yet migrated to catalog).
        for saved in &self.persisted.saved_environments {
            if saved.id.is_empty()
                || saved.id == open
                || disabled_catalog_ids.contains(saved.id.as_str())
                || known.iter().any(|k| k.id == saved.id)
            {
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
        // 3. Legacy T3 Connect opened servers fallback.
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
                if id.is_empty()
                    || id == open
                    || disabled_catalog_ids.contains(id.as_str())
                    || known.iter().any(|k| k.id == *id)
                {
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
                let addr = known[i].address();
                known[i].label = format!("{name} ({addr})");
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
            if server.synced_from_focus && server.bridge.is_some() {
                server.way = Some(known.way.clone());
                server.synced_from_focus = false;
                continue;
            }
            server.try_again_at.take_if(|at| now >= *at).inspect(|_| server.way = None);
            if server.way.as_ref() != Some(&known.way) {
                self.start_following(known);
                changed = true;
            }
        }
        changed
    }

    fn start_following(&mut self, KnownServer { id, name, way, .. }: KnownServer) {
        let needs_cloud = matches!(way, Way::Cloud { .. } | Way::Catalog { .. });
        let (account, key) = if needs_cloud {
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
        let multi_targets = if let Way::Catalog { ref routes, .. } = way {
            let temp_cat = crate::storage::CatalogEnvironment {
                environment_id: id.clone(),
                label: name.clone(),
                routes: routes.clone(),
                ..Default::default()
            };
            Some(build_connect_route_targets(
                &temp_cat,
                account.as_ref(),
                key.as_ref(),
                &self.persisted.cached_connect_sessions,
            ))
        } else {
            None
        };
        let Some(server) = self.other_servers.get_mut(&id) else { return };
        server.close();
        server.try_again_at = None;
        server.reach = Reach::Connecting;
        server.way = Some(way.clone());
        match (way, account, key, multi_targets) {
            (Way::Direct(cfg), ..) => bridge.send(ClientCommand::Connect(cfg)),
            (Way::Cloud { .. }, Some(account), Some(dpop_key), _) => {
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
            (Way::Catalog { .. }, _, _, Some(routes)) if !routes.is_empty() => {
                bridge.send(ClientCommand::ConnectMultiRoute {
                    label: name,
                    routes,
                    background: true,
                });
            }
            (Way::Catalog { .. }, ..) => {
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
            ClientEvent::PeerLinkPairingCodeMinted { request_id, result } => {
                return self.handle_peer_link_code_minted(id, request_id, result);
            }
            ClientEvent::PeerLinkCreated { request_id, result } => {
                return self.handle_peer_link_created(id, request_id, result);
            }
            ClientEvent::PeerLinkRemoved { environment_id, result } => {
                return self.handle_peer_link_removed(id, environment_id, result);
            }
            _ => {}
        }
        let mut learned_endpoints: Option<Vec<crate::protocol::ServerDirectEndpoint>> = None;
        let Some(server) = self.other_servers.get_mut(id) else { return };
        // Which thread there may be news of: one of them, or any.
        let news: Option<String> = match event {
            ClientEvent::Connected {
                base_url,
                descriptor,
                ws_live,
                via_t3_connect,
                ..
            } => {
                server.joined = true;
                server.reach = if ws_live { Reach::Live } else { Reach::Offline };
                server.tracks_visits = descriptor.capabilities.thread_visited_tracking == Some(true);
                server.live.connection = ConnectionState::Connected { base_url, ws_live };
                server.live.connected_via_t3_connect = via_t3_connect;
                let mk = descriptor.machine_kind().to_owned();
                let label = descriptor.label.clone();
                server.live.environment = *descriptor;
                if let Some(cat) = self
                    .persisted
                    .environment_catalog
                    .iter_mut()
                    .find(|e| e.environment_id == id)
                {
                    cat.machine_kind = Some(mk);
                }
                return self.remember_server_name(id, &label);
            }
            ClientEvent::RouteStatusUpdated {
                active_route_id,
                refused_route_ids,
            } => {
                server.live.active_route_id = active_route_id;
                server.live.refused_route_ids = refused_route_ids;
                return;
            }
            ClientEvent::ServerConfigLoaded(cfg) => {
                let cfg = *cfg;
                if !cfg.providers.is_empty() {
                    server.live.providers = cfg.providers.into();
                }
                if !cfg.model_capability_profiles.is_empty() {
                    server.live.model_capability_profiles = cfg.model_capability_profiles.into();
                }
                if !cfg.available_editors.is_empty() {
                    server.live.available_editors = cfg.available_editors;
                }
                server.live.default_models = crate::protocol::DefaultModels::from_settings(&cfg.settings);
                server.live.script_settings = crate::protocol::ScriptSettings::from_settings(&cfg.settings);
                server.live.scratch_workspace_root = cfg.scratch_workspace_root;
                server.live.new_projects_root = cfg.new_projects_root;
                if !cfg.direct_endpoints.is_empty() {
                    server.live.direct_endpoints = cfg.direct_endpoints.clone();
                    learned_endpoints = Some(cfg.direct_endpoints);
                }
                None
            }
            ClientEvent::HostPressureUpdated(pressure) => {
                server.live.host_pressure = Some(pressure);
                return;
            }
            ClientEvent::ServerClockOffsetUpdated(offset_ms) => {
                server.live.server_clock_offset_ms = Some(offset_ms);
                return;
            }
            ClientEvent::HostCloudLinkStateLoaded(st) => {
                server.live.host_cloud_link_state = Some(st);
                return;
            }
            ClientEvent::AuthAccessSnapshotLoaded(snap) => {
                server.live.auth_access = snap;
                return;
            }
            ClientEvent::PeerLinksLoaded(links) => {
                server.live.peer_links = links;
                server.live.peer_links_loading = false;
                server.live.peer_links_error = None;
                return;
            }
            ClientEvent::PeerLinksFailed(err) => {
                server.live.peer_links_loading = false;
                server.live.peer_links_error = Some(err);
                return;
            }
            ClientEvent::PullRequestsLoaded { result: res, merge, .. } => {
                for (host, viewer) in res.viewers {
                    server.live.pr_viewers.insert(host, viewer);
                }
                if merge {
                    for entry in res.entries {
                        super::upsert_by(&mut *server.live.pull_requests, entry, |a, b| {
                            a.number == b.number && a.repository.eq_ignore_ascii_case(&b.repository)
                        });
                    }
                } else {
                    server.live.pull_requests = res.entries.into();
                }
                return;
            }
            ClientEvent::IssuesLoaded { result: res, merge, .. } => {
                if merge {
                    for entry in res.entries {
                        super::upsert_by(&mut *server.live.issues, entry, |a, b| {
                            a.key == b.key && a.scope == b.scope
                        });
                    }
                } else {
                    server.live.issues = res.entries.into();
                }
                return;
            }
            ClientEvent::WorkflowsLoaded(snap) => {
                server.live.workflows = snap;
                server.live.workflows_feed = FeedState::Ready;
                return;
            }
            ClientEvent::WorkflowsFailed(err) => {
                server.live.workflows_feed = FeedState::Failed(err);
                return;
            }
            ClientEvent::ScheduledTasksLoaded(res) => {
                server.live.scheduled_tasks = res.tasks;
                server.live.scheduled_tasks_zone = res.time_zone;
                server.live.scheduled_tasks_feed = FeedState::Ready;
                return;
            }
            ClientEvent::ScheduledTasksFailed(err) => {
                server.live.scheduled_tasks_feed = FeedState::Failed(err);
                return;
            }
            ClientEvent::UsageSummaryLoaded(summary) => {
                server.live.usage_loading = false;
                server.live.usage_error = None;
                server.live.usage_summary = std::sync::Arc::new(*summary);
                return;
            }
            ClientEvent::UsageSummaryFailed { error, .. } => {
                server.live.usage_loading = false;
                server.live.usage_error = Some(error);
                return;
            }
            ClientEvent::ThreadSearchResults { query, matches, threads } => {
                if self.search.text.trim() == query.trim() {
                    server.live.thread_search_pending = false;
                    server.live.thread_search_matches.clear();
                    for m in matches {
                        server.live.thread_search_matches.insert(m.thread_id.clone(), m);
                    }
                    server.live.thread_search_extra_threads = threads;
                }
                return;
            }
            ClientEvent::ThreadSearchFailed { .. } => {
                server.live.thread_search_pending = false;
                return;
            }
            ClientEvent::IdleThreadSnapshotCached { thread_id, page, .. } => {
                let seq = page.snapshot_sequence;
                server
                    .live
                    .thread_sequences
                    .entry(thread_id.clone())
                    .and_modify(|cur| *cur = (*cur).max(seq))
                    .or_insert(seq);
                server.live.cached_thread_pages.insert(thread_id.clone(), page);
                server.live.cached_thread_page_order.retain(|t| t != &thread_id);
                server.live.cached_thread_page_order.push_back(thread_id);
                return;
            }
            ClientEvent::ThreadSequenceUpdated { thread_id, sequence } => {
                server
                    .live
                    .thread_sequences
                    .entry(thread_id)
                    .and_modify(|cur| *cur = (*cur).max(sequence))
                    .or_insert(sequence);
                return;
            }
            ClientEvent::SessionLoaded(auth) => {
                server.auth = auth;
                return;
            }
            ClientEvent::WsStatus(live) => {
                server.reach = if live { Reach::Live } else { Reach::Offline };
                if let ConnectionState::Connected { ws_live, .. } = &mut server.live.connection {
                    *ws_live = live;
                }
                return;
            }
            ClientEvent::ConnectionOffline { label, detail } => {
                server.reach = Reach::Offline;
                server.live.connection = ConnectionState::Offline { label, detail };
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
        if let Some(endpoints) = learned_endpoints {
            self.handle_direct_endpoints_learned(id, &endpoints);
            return;
        }
        self.note_news_elsewhere(id, news.as_deref(), Instant::now());
    }

    /// Keeps the new token of the T3 Connect account, which bridge `from` got, and tells the other
    /// bridges.
    pub(super) fn cloud_token_rotated(&mut self, from: Option<&str>, token: String) {
        for server in self.other_servers.list.iter().filter(|o| Some(o.id.as_str()) != from) {
            if let (Some(Way::Cloud { .. } | Way::Catalog { .. }), Some(bridge)) =
                (&server.way, &server.bridge)
            {
                bridge.send(ClientCommand::UseCloudToken(token.clone()));
            }
        }
        if let Some(sys) = &self.system_bridge {
            sys.send(ClientCommand::UseCloudToken(token.clone()));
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
            for thread in server.threads.iter().filter(|t| {
                t.is_listed()
                    && !t.is_archived()
                    && !server.live.draft_threads.contains(&t.id)
                    && !server.live.in_flight_launches.contains_key(&t.id)
            }) {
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

    /// The ones a search in the thread list finds, the latest first (matching titles/projects/
    /// server labels locally AND server-side message-body search matches returned by live pooled
    /// environments).
    pub fn search_elsewhere(&self) -> Vec<ThreadElsewhere<'_>> {
        let query = self.search.text.trim().to_ascii_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found = self.elsewhere(|server, t| {
            let has = |text: &str| contains_ignore_ascii_case(text, &query);
            self.thread_by_id(&t.id).is_none()
                && (server.live.thread_search_matches.contains_key(&t.id)
                    || has(&t.title)
                    || has(server.project_title(&t.project_id))
                    || has(&server.label)
                    || t.branch.as_deref().is_some_and(has)
                    || t.group.as_ref().is_some_and(|g| has(&g.name)))
        });
        // Include older/settled threads returned by server-side `orchestration.searchThreads` on
        // pooled live environments.
        if self.scoped_project_id.is_none() {
            for server in &self.other_servers.list {
                for extra in &server.live.thread_search_extra_threads {
                    if extra.deleted_at.is_some()
                        || self.thread_by_id(&extra.id).is_some()
                        || found.iter().any(|r| r.thread.id == extra.id)
                    {
                        continue;
                    }
                    found.push(ThreadElsewhere {
                        server,
                        thread: extra,
                        ask: None,
                        unseen: false,
                        place: String::new(),
                    });
                }
            }
        }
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
    /// When the target environment already has a live simultaneous connection in the pool,
    /// swaps focus instantaneously with zero reconnect and zero unsaved-work loss!
    pub fn open_thread_elsewhere(&mut self, server_id: &str, thread_id: &str) {
        let Some(server) = self.other_servers.get(server_id) else { return };
        if server.reach == Reach::Offline {
            let label = server.label.clone();
            self.set_notice_banner(format!("{label} can’t be reached right now."));
            return;
        }
        if server.reach == Reach::Live
            && server.bridge.is_some()
            && self.focus_environment(server_id, Some(thread_id.to_owned()))
        {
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

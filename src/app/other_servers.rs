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
use super::file_edit::UnsavedFile;
use super::message_drafts::{ComposerContent, text_above};
use super::sidebar_index::child_asks_among;
use super::types::contains_ignore_ascii_case;
use super::{
    AppState, ComposerAttachment, ComposerAttachmentStatus, ConnectionState, FeedState,
    InFlightLaunch, PendingOpen, ThreadFilter, ThreadHistoryState,
};
use crate::client::{
    AuthMode, ClientCommand, ClientEvent, ComposerKind, ConnectConfig, FileSaveFailure,
    MessageDraft, ServerBridge,
};
use crate::protocol::{
    AuthSessionState, ParsedThreadLink, ProjectShell, ThreadChange, ThreadShell, TimelineItem,
    file_content_revision, is_loopback_host, now_iso8601_utc, single_line_title,
};
use crate::storage::{CatalogRoute, RouteAuth, RouteKind};

/// Which bridge produced a rotated Clerk token so `cloud_token_rotated` forwards to every *other*
/// live bridge without echoing back to the sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TokenRotationSource<'a> {
    System,
    Focused,
    PendingAdditive,
    Pooled(&'a str),
}

/// Preserves optimistic `"starting"` runtime status across intermediate `idle` shell/thread updates
/// while a pooled server's `launchThread` RPC or post-launch grace window is still active.
fn reconcile_pooled_optimistic_status(
    live: &mut EnvironmentSessionData,
    thread: &mut ThreadShell,
) {
    if thread.is_working_or_waiting() || thread.is_archived() || thread.deleted_at.is_some() {
        live.optimistic_running_threads.remove(&thread.id);
    } else if live.in_flight_launches.contains_key(&thread.id) {
        thread.set_optimistic_runtime_status("starting");
    } else if let Some(sent_at) = live.optimistic_running_threads.get(&thread.id).copied() {
        if sent_at.elapsed() < Duration::from_millis(3000) {
            thread.set_optimistic_runtime_status("starting");
        } else {
            live.optimistic_running_threads.remove(&thread.id);
        }
    }
}

/// Shared `ShellLoaded` merge that preserves local draft threads and in-flight launches across both
/// focused and pooled environments.
pub(super) fn merge_shell_threads(
    existing: &[ThreadShell],
    mut incoming: Vec<ThreadShell>,
    draft_threads: &mut HashSet<String>,
    in_flight_launches: &HashMap<String, InFlightLaunch>,
) -> Vec<ThreadShell> {
    for slot in &mut incoming {
        if let Some(prev) = existing.iter().find(|t| t.id == slot.id) {
            super::events::preserve_merged_pr_links(&prev.pull_requests, &mut slot.pull_requests);
        }
    }
    let preserved_drafts: Vec<ThreadShell> = existing
        .iter()
        .filter(|t| draft_threads.contains(&t.id) || in_flight_launches.contains_key(&t.id))
        .cloned()
        .collect();
    for draft in preserved_drafts {
        if let Some(slot) = incoming.iter_mut().find(|t| t.id == draft.id) {
            draft_threads.remove(&draft.id);
            if in_flight_launches.contains_key(&draft.id) {
                if slot.pull_requests.is_empty() && !draft.pull_requests.is_empty() {
                    slot.pull_requests = draft.pull_requests;
                }
                if slot.lineage.is_none() && draft.lineage.is_some() {
                    slot.lineage = draft.lineage;
                }
            }
        } else {
            incoming.push(draft);
        }
    }
    incoming
}

/// Checks whether a live/connecting pooled `Way::Catalog` worker can receive updated route targets
/// in place via `ClientCommand::UpdateSessionRoutes` without tearing down and restarting its live
/// connection.
fn can_update_catalog_routes_in_place(
    server: &OtherServer,
    old_acct: &Option<String>,
    old_routes: &[CatalogRoute],
    new_acct: &Option<String>,
    new_routes: &[CatalogRoute],
) -> bool {
    if server.bridge.is_none() || !matches!(server.reach, Reach::Live | Reach::Connecting) {
        return false;
    }
    if let Some(active_id) = server.live.active_route_id.as_deref() {
        let Some(new_r) = new_routes.iter().find(|r| r.id == active_id) else {
            return false;
        };
        if let Some(old_r) = old_routes.iter().find(|r| r.id == active_id)
            && (old_r.kind != new_r.kind
                || old_r.base_url != new_r.base_url
                || old_r.ssh_target != new_r.ssh_target
                || old_r.auth != new_r.auth)
        {
            return false;
        }
        if (new_r.kind == RouteKind::Relay || matches!(new_r.auth, RouteAuth::T3Connect))
            && old_acct != new_acct
        {
            return false;
        }
        return true;
    }
    if server.joined {
        return old_acct == new_acct && !new_routes.is_empty();
    }
    // Still connecting without an active route yet: allow in-place updates when only learned
    // endpoints changed and cloud account + manual routes stayed identical.
    if old_acct != new_acct {
        return false;
    }
    old_routes
        .iter()
        .filter(|r| !r.learned)
        .eq(new_routes.iter().filter(|r| !r.learned))
}

fn pooled_draft_attachment_mut<'a>(
    live: &'a mut EnvironmentSessionData,
    local_id: &str,
) -> Option<&'a mut ComposerAttachment> {
    live.composer_content
        .attachments
        .iter_mut()
        .chain(live.master.attachments.iter_mut())
        .chain(live.composer_stashes.iter_mut().flat_map(|s| &mut s.content.attachments))
        .chain(live.composer_aside.iter_mut().flat_map(|c| &mut c.attachments))
        .chain(live.returned_messages.values_mut().flat_map(|c| &mut c.attachments))
        .chain(live.composer_drafts.values_mut().flat_map(|c| &mut c.attachments))
        .find(|a| a.local_id == local_id)
}

fn give_back_message_to_live(
    live: &mut EnvironmentSessionData,
    thread_id: &str,
    mut draft: MessageDraft,
) {
    let own_words = crate::custom::fences::strip_context(&draft.text).to_owned();
    if own_words != draft.text {
        let asked = crate::custom::guide::is_request(&draft.text);
        draft.text = if asked { format!("/ui {own_words}") } else { own_words };
    }
    if draft.fresh_context {
        live.fresh_session_armed_threads.insert(thread_id.to_owned());
    }
    let attachments: Vec<ComposerAttachment> = draft
        .attachments
        .iter()
        .map(|a| ComposerAttachment {
            local_id: a.id.clone(),
            kind: a.kind.clone(),
            name: a.name.clone(),
            mime_type: a.mime_type.clone(),
            size_bytes: a.size_bytes,
            status: ComposerAttachmentStatus::Ready(a.id.clone()),
            preview: None,
            raw_bytes: None,
        })
        .collect();
    match draft.composer {
        ComposerKind::SideChat => {
            let composer = live
                .side_chat_composers
                .entry(thread_id.to_owned())
                .or_insert_with(|| crate::composer_md::new_edit(""));
            let below = crate::composer_md::to_markdown(composer);
            let focused = composer.focused;
            *composer = crate::composer_md::new_edit(&text_above(draft.text, &below));
            composer.focused = focused;
        }
        ComposerKind::Popout => {
            let composer = live
                .popout_composers
                .entry(thread_id.to_owned())
                .or_insert_with(|| crate::composer_md::new_edit(""));
            let below = crate::composer_md::to_markdown(composer);
            let focused = composer.focused;
            *composer = crate::composer_md::new_edit(&text_above(draft.text, &below));
            composer.focused = focused;
            if !attachments.is_empty() {
                live.composer_drafts
                    .popouts
                    .entry(thread_id.to_owned())
                    .or_default()
                    .attachments
                    .splice(..0, attachments);
            }
        }
        ComposerKind::Master => {
            let text = crate::custom::fences::strip_context(&draft.text).to_owned();
            let below = crate::composer_md::to_markdown(&live.master.input);
            let focused = live.master.input.focused;
            live.master.input = crate::composer_md::new_edit(&text_above(text, &below));
            live.master.input.focused = focused;
            if !attachments.is_empty() {
                live.master.attachments.splice(..0, attachments);
            }
            for ctx in draft.context_threads {
                if !live.master.attached_threads.iter().any(|(_, id, _)| *id == ctx.1) {
                    live.master.attached_threads.push(ctx);
                }
            }
        }
        ComposerKind::Main => {
            let (line_notes, markdown) = crate::protocol::split_line_notes(&draft.text);
            let incoming = ComposerContent {
                markdown,
                attachments,
                context_threads: Vec::new(),
                line_notes,
                fanout_models: Vec::new(),
            };
            let existing = live.returned_messages.remove(thread_id).unwrap_or_default();
            live.returned_messages
                .insert(thread_id.to_owned(), incoming.above(existing));
        }
    }
}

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
        self.threads
            .iter()
            .chain(self.live.thread_search_extra_threads.iter())
            .chain(self.live.palette_thread_search_extra_threads.iter())
            .find(|t| t.id == id)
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
        self.live.scheduled_tasks_subscribed = false;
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

    pub(super) fn get_mut(&mut self, id: &str) -> Option<&mut OtherServer> {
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
        // Visibility only filters sidebar rows — keep live pooled connections intact.
        self.other_servers.rev += 1;
        self.save_persisted();
    }

    /// Follows the servers that should be followed, and lets go of the rest.
    fn sync_other_servers(&mut self) -> bool {
        match self.connection {
            ConnectionState::Connected { .. } | ConnectionState::Offline { .. } => {}
            // Never wipe pooled live environments when the focused slot is Connecting or
            // Disconnected (e.g. during an error, SessionRevoked, IdentityMismatch, or
            // `disconnect_focused_only`). Full pool teardown only happens in `disconnect_now()`.
            ConnectionState::Connecting(_) | ConnectionState::Disconnected => return false,
        }
        // Sidebar visibility (`hidden_servers`) only filters sidebar rows — it MUST NOT
        // disconnect live pooled environments or discard their unsaved work.
        let wanted = self.known_other_servers();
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
            let mut push_routes_in_place: Option<Vec<CatalogRoute>> = None;
            let mut needs_start = false;
            {
                let server = &mut self.other_servers.list[at];
                if server.synced_from_focus && server.bridge.is_some() {
                    server.way = Some(known.way.clone());
                    server.synced_from_focus = false;
                    continue;
                }
                server.try_again_at.take_if(|at| now >= *at).inspect(|_| server.way = None);
                if server.way.as_ref() != Some(&known.way) {
                    if let (
                        Some(Way::Catalog {
                            account_id: old_acct,
                            routes: old_routes,
                        }),
                        Way::Catalog {
                            account_id: new_acct,
                            routes: new_routes,
                        },
                    ) = (&server.way, &known.way)
                        && can_update_catalog_routes_in_place(
                            server,
                            old_acct,
                            old_routes,
                            new_acct,
                            new_routes,
                        )
                    {
                        server.way = Some(known.way.clone());
                        push_routes_in_place = Some(new_routes.clone());
                    } else {
                        needs_start = true;
                    }
                }
            }
            if let Some(routes) = push_routes_in_place {
                let account = self.cloud_account().cloned();
                let key = self.ensure_dpop_keypair();
                let temp_cat = crate::storage::CatalogEnvironment {
                    environment_id: known.id.clone(),
                    label: known.name.clone(),
                    routes,
                    ..Default::default()
                };
                let targets = build_connect_route_targets(
                    &temp_cat,
                    account.as_ref(),
                    key.as_ref(),
                    &self.persisted.cached_connect_sessions,
                );
                if let Some(bridge) = self
                    .other_servers
                    .get(&known.id)
                    .and_then(|s| s.bridge.as_ref())
                {
                    bridge.send(ClientCommand::UpdateSessionRoutes { routes: targets });
                }
                changed = true;
            } else if needs_start {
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
        server.live.connection = ConnectionState::Connecting(format!("Connecting to {name}…"));
        server.live.active_ssh_tunnel = None;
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
        if self.bridge.is_none() && self.other_servers.list.is_empty() {
            return false;
        }
        let mut dirty = if self.bridge.is_some() {
            self.sync_other_servers()
        } else {
            false
        };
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

    /// Whether a file attached in the Hub is being uploaded to this server.
    fn is_hub_attachment_for(&self, local_id: &str, env_id: &str) -> bool {
        self.master_feed
            .attachment_envs
            .get(local_id)
            .is_some_and(|env| env == &super::master_feed::norm_env_id(env_id))
    }

    fn set_hub_attachment_status(&mut self, local_id: &str, status: ComposerAttachmentStatus) {
        let attached = self.master.attachments.iter_mut();
        if let Some(att) = attached
            .chain(self.master_feed.new_work.attachments.iter_mut())
            .chain(self.active_pr_view.iter_mut().flat_map(|v| &mut v.message_attachments))
            .chain(self.cached_pr_views.values_mut().flat_map(|v| &mut v.message_attachments))
            .chain(
                self.other_servers
                    .list_mut()
                    .iter_mut()
                    .flat_map(|s| s.live.master.attachments.iter_mut()),
            )
            .find(|a| a.local_id == local_id && a.status == ComposerAttachmentStatus::Uploading)
        {
            att.status = status;
        }
        self.master_feed.bump();
    }

    pub(super) fn hear_other_server(&mut self, id: &str, event: ClientEvent) {
        match event {
            // These are r3's own business, whichever bridge they come from.
            ClientEvent::CloudAccountTokenRotated(token) => {
                return self.cloud_token_rotated(TokenRotationSource::Pooled(id), token);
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
            // Pull Request & Issue events from pooled environments feed both the unified PRs &
            // Issues hub and any currently open cross-environment PR/issue detail view.
            ClientEvent::PullRequestsLoaded {
                result: res,
                merge,
                refresh_epoch,
                next_page,
            } => {
                let mut follow_next: Option<Box<ClientCommand>> = None;
                let mut batch_error: Option<String> = None;
                let mut list_non_empty = false;
                let mut keep_rate_limit = false;
                let mut synced_entries_out: Vec<crate::protocol::PullRequestEntry> = Vec::new();
                let sync_views = self.active_pr_view.is_some()
                    || !self.cached_pr_views.is_empty()
                    || self.other_servers.get(id).is_some_and(|s| {
                        s.live.active_pr_view.is_some() || !s.live.cached_pr_views.is_empty()
                    });
                if let Some(server) = self.other_servers.get_mut(id) {
                    server.live.prs_loaded_once = true;
                    keep_rate_limit = refresh_epoch > 0
                        && refresh_epoch == server.live.pr_refresh_epoch
                        && server
                            .live
                            .pr_refresh_error
                            .as_deref()
                            .is_some_and(super::pr_follow::is_rate_limit_error);
                    for (host, viewer) in res.viewers {
                        server.live.pr_viewers.insert(host, viewer);
                    }
                    let epoch_matches =
                        refresh_epoch == 0 || refresh_epoch == server.live.pr_refresh_epoch;
                    if epoch_matches && let Some(next) = next_page {
                        if refresh_epoch > 0 {
                            server.live.pr_refresh_expected_batches =
                                server.live.pr_refresh_expected_batches.saturating_add(1);
                        }
                        follow_next = Some(next);
                    }
                    let in_active_epoch =
                        refresh_epoch > 0 && refresh_epoch == server.live.pr_refresh_epoch;
                    if in_active_epoch {
                        if res.truncated && follow_next.is_none() {
                            server.live.pr_refresh_incomplete = true;
                        }
                        for proj_err in &res.errors {
                            let pid = proj_err.project_id.trim();
                            if pid.is_empty() {
                                server.live.pr_refresh_incomplete = true;
                            } else {
                                server.live.pr_refresh_errored_projects.insert(pid.to_owned());
                            }
                        }
                    }
                    let known_merged_in_threads = super::events::collect_merged_thread_pr_keys(
                        &server.threads,
                        &server.live.archived_threads,
                    );
                    let lookup_cached_detail = |key: &str| {
                        self.active_pr_view
                            .as_ref()
                            .filter(|v| {
                                v.environment_id.as_deref() == Some(id)
                                    && v.key.eq_ignore_ascii_case(key)
                            })
                            .and_then(|v| v.detail.as_ref())
                            .or_else(|| {
                                self.cached_pr_views
                                    .values()
                                    .find(|v| {
                                        v.environment_id.as_deref() == Some(id)
                                            && v.key.eq_ignore_ascii_case(key)
                                    })
                                    .and_then(|v| v.detail.as_ref())
                            })
                            .or_else(|| {
                                server
                                    .live
                                    .active_pr_view
                                    .as_ref()
                                    .filter(|v| v.key.eq_ignore_ascii_case(key))
                                    .and_then(|v| v.detail.as_ref())
                            })
                            .or_else(|| {
                                server
                                    .live
                                    .cached_pr_views
                                    .values()
                                    .find(|v| v.key.eq_ignore_ascii_case(key))
                                    .and_then(|v| v.detail.as_ref())
                            })
                    };
                    let is_merged_globally = |repo: &str, num: u64| {
                        !repo.is_empty()
                            && (self
                                .master_feed
                                .is_pr_known_merged_in_feed(repo, num)
                                || self.pull_requests.iter().any(|p| {
                                    p.number == num
                                        && p.repository.eq_ignore_ascii_case(repo)
                                        && p.state.eq_ignore_ascii_case("merged")
                                }))
                    };
                    let mut synced_entries: Vec<crate::protocol::PullRequestEntry> = Vec::new();
                    if !merge && refresh_epoch == 0 {
                        let prior_entries = std::mem::take(&mut server.live.pull_requests);
                        let mut deduped = Vec::with_capacity(res.entries.len());
                        let mut seen: HashSet<(String, u64, String)> = HashSet::new();
                        for mut incoming in res.entries {
                            let key = (
                                incoming.repository.to_ascii_lowercase(),
                                incoming.number,
                                incoming.project_id.clone(),
                            );
                            if seen.insert(key) {
                                let existing = prior_entries.iter().find(|e| super::events::is_same_listing(e, &incoming));
                                let entry_key = incoming.key();
                                let cached_detail = lookup_cached_detail(&entry_key);
                                let merged_globally =
                                    is_merged_globally(&incoming.repository, incoming.number);
                                super::events::reconcile_incoming_pr_list_entry_with_detail(
                                    existing,
                                    cached_detail,
                                    &known_merged_in_threads,
                                    merged_globally,
                                    &mut incoming,
                                );
                                super::events::sync_pr_entry_to_threads(
                                    &mut server.threads,
                                    &mut server.live.archived_threads,
                                    &incoming,
                                );
                                if sync_views {
                                    synced_entries.push(incoming.clone());
                                }
                                deduped.push(incoming);
                            }
                        }
                        server.live.pull_requests = deduped.into();
                    } else {
                        for mut incoming in res.entries {
                            if in_active_epoch {
                                server.live.pr_refresh_seen_keys.insert((
                                    incoming.repository.to_ascii_lowercase(),
                                    incoming.number,
                                ));
                            }
                            let existing_idx = server.live.pull_requests.iter().position(|e| super::events::is_same_listing(e, &incoming));
                            let existing_clone =
                                existing_idx.map(|i| server.live.pull_requests[i].clone());
                            let entry_key = incoming.key();
                            let cached_detail = lookup_cached_detail(&entry_key);
                            let merged_globally =
                                is_merged_globally(&incoming.repository, incoming.number);
                            super::events::reconcile_incoming_pr_list_entry_with_detail(
                                existing_clone.as_ref(),
                                cached_detail,
                                &known_merged_in_threads,
                                merged_globally,
                                &mut incoming,
                            );
                            super::events::sync_pr_entry_to_threads(
                                &mut server.threads,
                                &mut server.live.archived_threads,
                                &incoming,
                            );
                            if sync_views {
                                synced_entries.push(incoming.clone());
                            }
                            if let Some(idx) = existing_idx {
                                server.live.pull_requests[idx] = incoming;
                            } else {
                                server.live.pull_requests.push(incoming);
                            }
                        }
                        if in_active_epoch
                            && server.live.pr_refresh_received_batches
                                < server.live.pr_refresh_expected_batches
                        {
                            server.live.pr_refresh_received_batches += 1;
                            if server.live.pr_refresh_received_batches
                                >= server.live.pr_refresh_expected_batches
                            {
                                if let Some(err) = server.live.pr_refresh_error.clone() {
                                    batch_error = Some(err);
                                } else if !server.live.pr_refresh_incomplete {
                                    let seen = &server.live.pr_refresh_seen_keys;
                                    let includes_done = server.live.pr_refresh_includes_done;
                                    let errored_projects = &server.live.pr_refresh_errored_projects;
                                    server.live.pull_requests.retain(|pr| {
                                        (!includes_done && !pr.state.eq_ignore_ascii_case("open"))
                                            || (!pr.project_id.is_empty()
                                                && errored_projects.contains(&pr.project_id))
                                            || seen.contains(&(
                                                pr.repository.to_ascii_lowercase(),
                                                pr.number,
                                            ))
                                    });
                                }
                            }
                        }
                    }
                    server.live.pull_requests.sort_by(super::events::newest_first);
                    list_non_empty = !server.live.pull_requests.is_empty();
                    if let Some(next) = follow_next
                        && let Some(bridge) = server.bridge.as_ref()
                    {
                        bridge.send(*next);
                    }
                    synced_entries_out = synced_entries;
                }
                for entry in &synced_entries_out {
                    let entry_key = entry.key();
                    self.sync_pr_entry_to_view(Some(id), &entry_key, entry);
                }
                if !keep_rate_limit {
                    self.clear_pr_rate_limit(Some(id));
                }
                if let Some(err) = batch_error
                    && (list_non_empty || self.any_env_has_prs())
                    && self.active_tab == super::WorkspaceTab::PullRequests
                    && self.pr_issues_subtab == 0
                {
                    self.set_error_banner(err);
                }
                if self.pr_page_key.is_none() {
                    self.sync_pr_page();
                }
                if let Some((prs, complete_refresh, covered_projects, errored_projects)) = self
                    .other_servers
                    .get(id)
                    .filter(|s| {
                        s.live.pr_refresh_expected_batches == 0
                            || s.live.pr_refresh_received_batches
                                >= s.live.pr_refresh_expected_batches
                    })
                    .map(|s| {
                        (
                            s.live.pull_requests.as_slice().to_vec(),
                            s.live.pr_refresh_epoch > 0
                                && s.live.pr_refresh_error.is_none()
                                && !s.live.pr_refresh_incomplete,
                            s.live.pr_refresh_covered_projects.clone(),
                            s.live.pr_refresh_errored_projects.clone(),
                        )
                    })
                {
                    self.observe_master_pr_changes_detailed(
                        id,
                        &prs,
                        complete_refresh,
                        &covered_projects,
                        &errored_projects,
                    );
                }
                return;
            }
            ClientEvent::PullRequestsFailed { refresh_epoch, error } => {
                self.note_pr_rate_limit_error(Some(id), &error);
                let mut report_error: Option<String> = None;
                if let Some(server) = self.other_servers.get_mut(id)
                    && refresh_epoch > 0
                    && refresh_epoch == server.live.pr_refresh_epoch
                {
                    server.live.pr_refresh_error.get_or_insert(error);
                    if server.live.pr_refresh_received_batches
                        < server.live.pr_refresh_expected_batches
                    {
                        server.live.pr_refresh_received_batches += 1;
                        if server.live.pr_refresh_received_batches
                            >= server.live.pr_refresh_expected_batches
                        {
                            report_error = server.live.pr_refresh_error.clone();
                        }
                    }
                }
                if let Some(err) = report_error
                    && self.any_env_has_prs()
                    && self.active_tab == super::WorkspaceTab::PullRequests
                    && self.pr_issues_subtab == 0
                {
                    self.set_error_banner(err);
                }
                return;
            }
            ClientEvent::PullRequestsInvalidated { detail_only_key } => {
                if let Some(key) = detail_only_key {
                    self.pr_detail_invalidating = false;
                    if self.active_pr_view.as_ref().is_some_and(|v| {
                        v.key == key && v.environment_id.as_deref() == Some(id)
                    }) {
                        self.reload_active_pr_detail_fresh();
                    }
                } else {
                    if self.pr_issues_subtab == 1 {
                        self.refresh_pooled_issues(id);
                    } else {
                        self.refresh_pooled_pull_requests_opts(id, true, true, false);
                        if self
                            .active_pr_view
                            .as_ref()
                            .is_some_and(|v| v.environment_id.as_deref() == Some(id))
                        {
                            self.reload_active_pr_detail_fresh();
                        }
                    }
                }
                return;
            }
            ClientEvent::PullRequestsChanged(refresh) => {
                self.pull_requests_changed_in_env(Some(id), &refresh);
                return;
            }
            ClientEvent::PullRequestDetailLoaded { key, detail } => {
                self.handle_pr_detail_loaded(Some(id), key, *detail);
                return;
            }
            ClientEvent::PullRequestDetailFailed { key, error } => {
                self.handle_pr_detail_failed(Some(id), key, error);
                return;
            }
            ClientEvent::PullRequestSummaryLoaded { key, summary } => {
                self.handle_pr_summary_loaded(Some(id), key, *summary);
                return;
            }
            ClientEvent::PullRequestChecksLoaded { key, checks } => {
                self.show_pr_checks_in_env(Some(id), &key, checks);
                return;
            }
            ClientEvent::PullRequestStackLoaded { key, stack } => {
                self.handle_pr_stack_loaded(Some(id), key, stack);
                return;
            }
            ClientEvent::PullRequestStackFailed { key, error } => {
                self.handle_pr_stack_failed(Some(id), key, error);
                return;
            }
            ClientEvent::PullRequestActivityLoaded { key, activity } => {
                self.handle_pr_activity_loaded(Some(id), key, activity);
                return;
            }
            ClientEvent::PullRequestActivityFailed { key, error } => {
                self.handle_pr_activity_failed(Some(id), key, error);
                return;
            }
            ClientEvent::PullRequestDiffLoaded { key, diff } => {
                self.handle_pr_diff_loaded(Some(id), key, diff);
                return;
            }
            ClientEvent::PullRequestDiffFailed { key, error } => {
                self.handle_pr_diff_failed(Some(id), key, error);
                return;
            }
            ClientEvent::PullRequestActionDone {
                key,
                message,
                summary,
                merge,
            } => {
                self.handle_pr_action_done(Some(id), key, message, summary, merge);
                return;
            }
            ClientEvent::PullRequestActionFailed { key, error } => {
                self.handle_pr_action_failed(Some(id), key, error);
                return;
            }
            ClientEvent::PullRequestFilesViewedLoaded {
                key,
                head_generation,
                result,
            } => {
                self.handle_pr_files_viewed_loaded(Some(id), key, head_generation, result);
                return;
            }
            ClientEvent::PullRequestFilesViewedSaved {
                key,
                head_generation,
                files,
                result,
            } => {
                self.handle_pr_files_viewed_saved(Some(id), key, head_generation, files, result);
                return;
            }
            ClientEvent::PullRequestReviewGuideLoaded {
                key,
                head_generation,
                result,
            } => {
                self.handle_pr_review_guide_loaded(Some(id), key, head_generation, result);
                return;
            }
            ClientEvent::PullRequestArtifactsLoaded {
                key,
                page,
                head_generation,
                result,
            } => {
                self.handle_pr_artifacts_loaded(Some(id), key, page, head_generation, result);
                return;
            }
            ClientEvent::IssuesLoaded {
                result: res,
                merge,
                refresh_epoch,
            } => {
                if let Some(server) = self.other_servers.get_mut(id) {
                    let replace_first_of_epoch = refresh_epoch > 0
                        && refresh_epoch == server.live.issue_refresh_epoch
                        && server.live.issue_refresh_epoch_started != refresh_epoch;
                    if !merge || replace_first_of_epoch {
                        if refresh_epoch > 0 {
                            server.live.issue_refresh_epoch_started = refresh_epoch;
                        }
                        server.live.issues = res.entries.into();
                    } else {
                        for incoming in res.entries {
                            let incoming_id = super::issue_detail::issue_identity(&incoming);
                            super::upsert_by(&mut *server.live.issues, incoming, |a, b| {
                                super::issue_detail::issue_identity(a) == incoming_id
                                    && a.project_id == b.project_id
                            });
                        }
                    }
                    server
                        .live
                        .issues
                        .sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                    if refresh_epoch == server.live.issue_refresh_epoch {
                        server.live.issue_refresh_settled = refresh_epoch;
                    }
                    server.live.issues_loaded_once = true;
                    server.live.issue_last_refreshed_at = Some(Instant::now());
                }
                self.clear_issue_rate_limit(Some(id));
                return;
            }
            ClientEvent::IssuesFailed { refresh_epoch, error } => {
                self.note_issue_rate_limit_error(Some(id), &error);
                let mut report = false;
                if let Some(server) = self.other_servers.get_mut(id)
                    && refresh_epoch > 0
                    && refresh_epoch == server.live.issue_refresh_epoch
                {
                    server.live.issue_refresh_settled = refresh_epoch;
                    server.live.issue_refresh_error = Some(error.clone());
                    report = true;
                }
                if report
                    && self.any_env_has_issues()
                    && self.active_tab == super::WorkspaceTab::PullRequests
                    && self.pr_issues_subtab == 1
                {
                    self.set_error_banner(error);
                }
                return;
            }
            ClientEvent::IssueDetailLoaded {
                key,
                generation,
                detail,
            } => {
                self.issue_detail_loaded_in_env(Some(id), key, generation, *detail);
                return;
            }
            ClientEvent::IssueDetailFailed {
                key,
                generation,
                error,
            } => {
                let error = self.humanize_server_error(&error);
                self.issue_detail_failed_in_env(Some(id), &key, generation, error);
                return;
            }
            ClientEvent::IssueActionDone { key, notice } => {
                if self
                    .issue_view
                    .as_ref()
                    .is_some_and(|v| v.key == key && v.environment_id.as_deref() == Some(id))
                {
                    self.finish_issue_action_done(&key, notice);
                } else if let Some(server) = self.other_servers.get_mut(id) {
                    server.live.issue_action_busy = None;
                }
                return;
            }
            ClientEvent::IssueActionFailed { key, error } => {
                if self
                    .issue_view
                    .as_ref()
                    .is_some_and(|v| v.key == key && v.environment_id.as_deref() == Some(id))
                {
                    self.finish_issue_action_failed(&key, error);
                } else if let Some(server) = self.other_servers.get_mut(id) {
                    server.live.issue_action_busy = None;
                }
                return;
            }
            ClientEvent::IssueLinkedThreadsLoaded { key, result } => {
                if self
                    .issue_view
                    .as_ref()
                    .is_some_and(|v| v.key == key && v.environment_id.as_deref() == Some(id))
                {
                    self.finish_issue_linked_threads(&key, result);
                } else if let Some(server) = self.other_servers.get_mut(id) {
                    server.live.issue_linked_threads_loading.remove(&key);
                    if let Ok(threads) = result {
                        server.live.issue_linked_threads.insert(key, threads);
                    }
                }
                return;
            }
            ClientEvent::ThreadIssueLinkFinished {
                thread_id,
                linked,
                result,
            } => {
                if self
                    .issue_view
                    .as_ref()
                    .is_some_and(|v| v.environment_id.as_deref() == Some(id))
                {
                    self.finish_thread_issue_link(&thread_id, linked, result);
                }
                return;
            }
            ClientEvent::VcsRefsLoaded { ref cwd, ref refs } => {
                self.record_vcs_refs_for_env(id, cwd, refs);
                return;
            }
            ClientEvent::ProjectEntriesLoaded {
                ref cwd,
                directory_path: None,
                ref entries,
            } => {
                self.record_new_work_file_entries_for_env(id, cwd, entries.clone());
                return;
            }
            ClientEvent::ProjectIndexFailed { ref cwd } => {
                self.handle_new_work_file_index_failed_for_env(id, cwd);
                return;
            }
            ClientEvent::ProviderWorkspaceSnapshotRefreshed {
                environment_id,
                instance_id,
                cwd,
                fresh,
                token,
                snapshot,
                failed,
            } => {
                self.handle_workspace_snapshot_refreshed_for_env(
                    id,
                    super::workspace_snapshots::WorkspaceSnapshotReply {
                        environment_id,
                        instance_id,
                        cwd,
                        fresh,
                        token,
                        snapshot: snapshot.map(|s| *s),
                        failed,
                    },
                );
                return;
            }
            ClientEvent::ScratchProjectResolved {
                ref request_id,
                ref result,
            } if self
                .master_feed
                .new_work
                .pending_scratch_req
                .as_ref()
                .is_some_and(|(e, rid)| {
                    e == &super::master_feed::norm_env_id(id) && rid == request_id
                }) =>
            {
                let _ = self.handle_master_new_work_scratch_resolved(
                    id,
                    request_id,
                    result.as_deref().map_err(String::as_str),
                );
                return;
            }
            ClientEvent::AttachmentUploadReady {
                ref local_id,
                ref attachment_id,
            } if self.is_hub_attachment_for(local_id, id) => {
                let status = ComposerAttachmentStatus::Ready(attachment_id.clone());
                self.set_hub_attachment_status(local_id, status);
                return;
            }
            ClientEvent::AttachmentUploadFailed {
                ref local_id,
                ref error,
            } if self.is_hub_attachment_for(local_id, id) => {
                let status = ComposerAttachmentStatus::Failed(error.clone());
                self.set_hub_attachment_status(local_id, status);
                self.set_error_banner(format!("Attachment upload failed: {error}"));
                return;
            }
            _ => {}
        }
        let home_env = self.home_master_env_id();
        let is_home_env = super::master_feed::norm_env_id(id) == home_env;
        let home_master_tid = is_home_env
            .then(|| self.home_master_thread_id().map(str::to_owned))
            .flatten();
        let mut learned_endpoints: Option<Vec<crate::protocol::ServerDirectEndpoint>> = None;
        let mut event_loop_stall: Option<(String, crate::protocol::ServerEventLoopStall)> = None;
        let mut remote_force_stop: Option<(String, Result<crate::protocol::ForceStopOutcome, String>)> =
            None;
        let mut error_banner_msg: Option<String> = None;
        let mut revoked_url_to_scrub: Option<Option<String>> = None;
        let mut refresh_queued_change_err: Option<(String, Option<String>)> = None;
        let mut unbind_master: Option<(String, String)> = None;
        let mut prime_prs = false;
        let mut restore_home_master_draft: Option<crate::client::MessageDraft> = None;
        let mut bump_master_feed = false;
        let mut clear_prefetches = false;
        let mut resubscribe_home_master = false;
        let mut is_back = false;
        let mut shell_loaded = false;
        let palette_search_query = self.palette_thread_search_query();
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
                if let Some(cat) = self.persisted.catalog_entry_mut(id) {
                    cat.machine_kind = Some(mk);
                }
                self.remember_server_name(id, &label);
                self.bind_pooled_server_key(id);
                self.upload_pending_hub_attachments(id);
                return;
            }
            ClientEvent::RouteUpgraded {
                route_id,
                base_url,
                via_t3_connect,
                ..
            } => {
                server.joined = true;
                server.reach = Reach::Live;
                server.live.connection = ConnectionState::Connected {
                    base_url,
                    ws_live: true,
                };
                server.live.active_route_id = Some(route_id);
                server.live.connected_via_t3_connect = via_t3_connect;
                server.live.refused_route_ids.clear();
                // Always reconcile the verified cache/draft scope when the active route changes.
                if let Some(next_key) = Self::server_scope_key(
                    &self.persisted,
                    &server.id,
                    server.live.connected_via_t3_connect,
                    server.live.active_ssh_tunnel.as_ref(),
                    &server.live.connection,
                ) {
                    if !server.live.drafts_hydrated {
                        self.bind_pooled_server_key(id);
                    } else {
                        server.live.last_connected_server_key = Some(next_key.clone());
                        server.live.draft_server_key = Some(next_key);
                    }
                }
                return;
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
                if let Some(env) = cfg.environment.as_ref() {
                    if env.capabilities.host_pressure.is_some() {
                        server.live.environment.capabilities.host_pressure =
                            env.capabilities.host_pressure;
                    }
                    if env.capabilities.thread_force_stop.is_some() {
                        server.live.environment.capabilities.thread_force_stop =
                            env.capabilities.thread_force_stop;
                    }
                    if env.capabilities.thread_handoff_blocked.is_some() {
                        server.live.environment.capabilities.thread_handoff_blocked =
                            env.capabilities.thread_handoff_blocked;
                    }
                    if env.capabilities.host_pressure != Some(true) {
                        server.live.host_pressure = None;
                    }
                }
                if let Some(stall) = cfg.last_event_loop_stall {
                    let label = if server.label.trim().is_empty() {
                        cfg.environment
                            .as_ref()
                            .map(|e| e.label.clone())
                            .unwrap_or_default()
                    } else {
                        server.label.clone()
                    };
                    event_loop_stall = Some((label, stall));
                }
                if !cfg.providers.is_empty() {
                    server.live.providers = cfg.providers.into();
                    let on_demand = server
                        .live
                        .environment
                        .capabilities
                        .provider_workspace_snapshots_on_demand
                        == Some(true);
                    super::workspace_snapshots::apply_fetched_workspace_snapshots_inner(
                        &mut server.live.providers,
                        &mut server.live.fetched_workspace_snapshots,
                        on_demand,
                    );
                }
                if !cfg.model_capability_profiles.is_empty() {
                    server.live.model_capability_profiles = cfg.model_capability_profiles.into();
                }
                if !cfg.available_editors.is_empty() {
                    server.live.available_editors = cfg.available_editors;
                }
                if let Some(targets) = cfg.remote_open_targets {
                    server.live.remote_open_targets = targets;
                }
                server.live.default_models = crate::protocol::DefaultModels::from_settings(&cfg.settings);
                let parsed = crate::protocol::ServerRuntimeSettings::from_settings(&cfg.settings);
                server.live.fast_worktree_checkout = parsed.fast_worktree_checkout;
                server.live.confirmed_server_settings = Some(parsed.clone());
                server.live.server_settings = parsed;
                server.live.script_settings = crate::protocol::ScriptSettings::from_settings(&cfg.settings);
                server.live.scratch_workspace_root = cfg.scratch_workspace_root;
                server.live.new_projects_root = cfg.new_projects_root;
                if let Some(endpoints) = cfg.direct_endpoints {
                    server.live.direct_endpoints = endpoints.clone();
                    learned_endpoints = Some(endpoints);
                }
                None
            }
            ClientEvent::HostPressureUpdated(pressure) => {
                if pressure.is_calm() {
                    server.live.host_pressure = None;
                } else {
                    server.live.host_pressure = Some(*pressure);
                }
                return;
            }
            ClientEvent::HostResourcesLoaded(snapshot) => {
                server.live.host_resources.record_loaded(snapshot.map(|s| *s));
                return;
            }
            ClientEvent::ForceStopFinished { thread_id, result } => {
                remote_force_stop = Some((thread_id, result));
                None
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
            ClientEvent::GuestSharesLoaded(result) => {
                server.live.guest_shares_loading = false;
                match result {
                    Ok(shares) => {
                        server.live.guest_shares = shares;
                        server.live.guest_shares_error = None;
                    }
                    Err(err) => {
                        server.live.guest_shares_error = Some(err);
                    }
                }
                return;
            }
            ClientEvent::ThreadWorkspaceMoved {
                thread_id,
                result: Ok((project_id, _)),
                ..
            } => {
                if let Some(thr) = server.threads.iter_mut().find(|t| t.id == thread_id) {
                    thr.project_id = project_id;
                }
                return;
            }
            ClientEvent::OlderSettledThreadsLoaded { threads, exhausted } => {
                if !server.live.older_settled_loading {
                    return;
                }
                server.live.older_settled_loading = false;
                server.live.older_settled_error = None;
                if let Some(last) = threads.last()
                    && let Some(sat) = last.settled_at.as_deref()
                {
                    server.live.older_settled_cursor = Some((sat.to_owned(), Some(last.id.clone())));
                }
                if exhausted {
                    server.live.older_settled_exhausted = true;
                }
                let existing: HashSet<String> =
                    server.threads.iter().map(|t| t.id.clone()).collect();
                for thr in threads {
                    if !existing.contains(&thr.id) {
                        server.threads.push(thr);
                    }
                }
                return;
            }
            ClientEvent::OlderSettledThreadsFailed(err) => {
                if !server.live.older_settled_loading {
                    return;
                }
                server.live.older_settled_loading = false;
                server.live.older_settled_error = Some(err);
                return;
            }
            ClientEvent::ServerSettingsUpdated { result } => {
                if result.is_err() {
                    if let Some(confirmed) = server.live.confirmed_server_settings.clone() {
                        server.live.fast_worktree_checkout = confirmed.fast_worktree_checkout;
                        server.live.server_settings = confirmed;
                    }
                    if let Some(bridge) = server.bridge.as_ref() {
                        bridge.send(ClientCommand::RefreshServerConfig);
                    }
                }
                return;
            }
            ClientEvent::ProviderUpdateFinished { instance_id, result } => {
                server.live.updating_providers.remove(&instance_id);
                if let Ok(Some(providers)) = result
                    && !providers.is_empty()
                {
                    server.live.providers = providers.into();
                    let on_demand = server
                        .live
                        .environment
                        .capabilities
                        .provider_workspace_snapshots_on_demand
                        == Some(true);
                    super::workspace_snapshots::apply_fetched_workspace_snapshots_inner(
                        &mut server.live.providers,
                        &mut server.live.fetched_workspace_snapshots,
                        on_demand,
                    );
                }
                return;
            }
            ClientEvent::ProviderAuthStateLoaded { instance_id, result } => {
                match result {
                    Ok(state) => {
                        let phase = state.phase.clone();
                        if state.is_active() {
                            server.live.provider_auth_busy.insert(instance_id.clone());
                        } else {
                            server.live.provider_auth_busy.remove(&instance_id);
                            if let Some(bridge) = server.bridge.as_ref() {
                                bridge.send(ClientCommand::ProviderAuthUnsubscribe {
                                    instance_id: instance_id.clone(),
                                });
                                if phase == "succeeded" || phase == "idle" {
                                    bridge.send(ClientCommand::RefreshProviders);
                                }
                            }
                        }
                        server.live.provider_auth_states.insert(instance_id, *state);
                    }
                    Err(_) => {
                        server.live.provider_auth_busy.remove(&instance_id);
                    }
                }
                return;
            }
            ClientEvent::ServerReleaseChecked { result, .. } => {
                server.live.server_release_checking = false;
                if let Ok(release) = result {
                    server.live.latest_server_release = release;
                }
                return;
            }
            ClientEvent::ServerSelfUpdateStarted { .. } => {
                server.live.server_updating = false;
                return;
            }
            ClientEvent::StorageCleanupFinished(result) => {
                server.live.storage_cleanup_running = false;
                if let Ok(report) = result {
                    server.live.last_storage_cleanup = Some(*report);
                }
                return;
            }
            ClientEvent::DatabaseStorageLoaded(result) => {
                server.live.db_storage_loading = false;
                if let Ok(status) = result {
                    server.live.db_storage = status.map(|b| *b);
                }
                return;
            }
            ClientEvent::DatabaseSpaceReclaimed(_) => {
                server.live.db_reclaiming = false;
                return;
            }
            ClientEvent::AgentToolsLoaded { thread_id, result } => {
                server.live.thread_agent_tools_loading.remove(&thread_id);
                if let Ok(list) = result {
                    server.live.thread_agent_tools.insert(thread_id.clone(), *list);
                }
                if server.live.thread_agent_tools_reload_pending.remove(&thread_id)
                    && let Some(bridge) = server.bridge.as_ref()
                {
                    server.live.thread_agent_tools_loading.insert(thread_id.clone());
                    bridge.send(ClientCommand::LoadAgentTools { thread_id });
                }
                return;
            }
            ClientEvent::ThreadToolOverridesUpdated { thread_id, .. } => {
                server.live.thread_tool_overrides_saving.remove(&thread_id);
                if server.live.thread_agent_tools_loading.contains(&thread_id) {
                    server.live.thread_agent_tools_reload_pending.insert(thread_id);
                } else if let Some(bridge) = server.bridge.as_ref() {
                    server.live.thread_agent_tools_loading.insert(thread_id.clone());
                    bridge.send(ClientCommand::LoadAgentTools { thread_id });
                }
                return;
            }
            ClientEvent::PromptSuggestionUpdated {
                thread_id,
                suggestion,
            } => {
                match suggestion {
                    Some(sug) if !sug.text.trim().is_empty() => {
                        server.live.prompt_suggestions.insert(thread_id, sug);
                    }
                    _ => {
                        server.live.prompt_suggestions.remove(&thread_id);
                    }
                }
                return;
            }
            ClientEvent::PromptSuggestionStreamEnded { .. } => {
                return;
            }
            ClientEvent::WorkflowDefinitionsLoaded(result) => {
                server.live.workflow_defs.loading = false;
                match result {
                    Ok(defs) => {
                        let was_dirty = server.live.workflow_defs.is_dirty();
                        let prev_selected = server.live.workflow_defs.selected_file.clone();
                        let next_selected = if was_dirty && prev_selected.is_some() {
                            prev_selected
                        } else {
                            prev_selected
                                .filter(|name| defs.files.iter().any(|f| &f.name == name))
                                .or_else(|| defs.files.first().map(|f| f.name.clone()))
                        };
                        if !was_dirty {
                            if let Some(ref sel) = next_selected
                                && let Some(file) = defs.files.iter().find(|f| &f.name == sel)
                            {
                                server.live.workflow_defs.editor =
                                    rune::TextEdit::new(file.source.clone());
                            } else if next_selected.is_none() {
                                server.live.workflow_defs.editor = rune::TextEdit::new("");
                            }
                        }
                        server.live.workflow_defs.selected_file = next_selected;
                        server.live.workflow_defs.data = Some(*defs);
                        server.live.workflow_defs.error = None;
                    }
                    Err(err) => {
                        server.live.workflow_defs.error = Some(err);
                    }
                }
                return;
            }
            ClientEvent::WorkflowDefinitionSaved { name, result } => {
                server.live.workflow_defs.saving = false;
                let saved_source = server
                    .live
                    .workflow_defs
                    .pending_save_source
                    .take()
                    .filter(|(n, _)| n == &name)
                    .map(|(_, src)| src);
                match result {
                    Ok(res) if res.changed => {
                        server.live.workflow_defs.save_problems = res.problems.clone();
                        server.live.workflow_defs.error = None;
                        if let Some(defs) = server.live.workflow_defs.data.as_mut()
                            && let Some(source) = saved_source
                        {
                            if let Some(file) = defs.files.iter_mut().find(|f| f.name == name) {
                                file.source = source;
                            } else {
                                defs.files.push(crate::protocol::WorkflowDefinitionFile {
                                    name,
                                    source,
                                    workflows: Vec::new(),
                                    problems: res.problems,
                                });
                            }
                        }
                        if let Some(bridge) = server.bridge.as_ref() {
                            server.live.workflow_defs.loading = true;
                            bridge.send(ClientCommand::LoadWorkflowDefinitions);
                        }
                    }
                    Ok(res) => {
                        server.live.workflow_defs.save_problems = res.problems;
                        server.live.workflow_defs.error =
                            Some(format!("The server didn’t save {name}."));
                    }
                    Err(err) => {
                        server.live.workflow_defs.error = Some(err);
                    }
                }
                return;
            }
            ClientEvent::WorkflowDefinitionDeleted { name, result } => {
                server.live.workflow_defs.deleting = false;
                match result {
                    Ok(res) if res.changed => {
                        server.live.workflow_defs.save_problems = res.problems;
                        server.live.workflow_defs.error = None;
                        if let Some(defs) = server.live.workflow_defs.data.as_mut() {
                            defs.files.retain(|f| f.name != name);
                            if server.live.workflow_defs.selected_file.as_deref()
                                == Some(name.as_str())
                            {
                                let next = defs
                                    .files
                                    .first()
                                    .map(|f| (f.name.clone(), f.source.clone()));
                                if let Some((next_name, next_src)) = next {
                                    server.live.workflow_defs.selected_file = Some(next_name);
                                    server.live.workflow_defs.editor =
                                        rune::TextEdit::new(next_src);
                                } else {
                                    server.live.workflow_defs.selected_file = None;
                                    server.live.workflow_defs.editor =
                                        rune::TextEdit::new("");
                                }
                            }
                        }
                        if let Some(bridge) = server.bridge.as_ref() {
                            server.live.workflow_defs.loading = true;
                            bridge.send(ClientCommand::LoadWorkflowDefinitions);
                        }
                    }
                    Ok(res) => {
                        server.live.workflow_defs.save_problems = res.problems;
                        server.live.workflow_defs.error =
                            Some(format!("The server didn’t delete {name}."));
                    }
                    Err(err) => {
                        server.live.workflow_defs.error = Some(err);
                    }
                }
                return;
            }
            ClientEvent::ScheduledTaskWebhookTokenRotated { id, .. } => {
                server.live.rotating_webhook_tasks.remove(&id);
                return;
            }
            ClientEvent::ScheduledTaskWebhookDeliveriesLoaded { id, result } => {
                if server.live.webhook_deliveries_task.as_deref() == Some(id.as_str()) {
                    server.live.webhook_deliveries_loading = false;
                    match result {
                        Ok(list) => {
                            server.live.webhook_deliveries = list;
                            server.live.webhook_deliveries_error = None;
                        }
                        Err(err) => {
                            server.live.webhook_deliveries_error = Some(err);
                        }
                    }
                }
                return;
            }
            ClientEvent::ScheduledTaskWebhookDeliveryLoaded {
                id,
                delivery_id,
                result,
            } => {
                if server.live.webhook_deliveries_task.as_deref() == Some(id.as_str())
                    && server.live.selected_webhook_delivery_id.as_deref()
                        == Some(delivery_id.as_str())
                {
                    server.live.selected_webhook_delivery_loading = false;
                    if let Ok(dlv) = result {
                        server.live.selected_webhook_delivery = Some(*dlv);
                    }
                }
                return;
            }
            ClientEvent::WrappedHistoryLoaded(result) => {
                server.live.wrapped_loading = false;
                match result {
                    Ok(history) => {
                        server.live.wrapped_history = Some(history);
                        server.live.wrapped_error = None;
                    }
                    Err(err) => {
                        server.live.wrapped_error = Some(err);
                    }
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
                server.live.scheduled_tasks_subscribed = true;
                self.master_feed.bump();
                self.dock_badge_cache_key = None;
                self.sync_dock_badge();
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
            ClientEvent::StatusBarUsageLoaded(summary) => {
                if let Some(summary) = summary {
                    server.live.status_bar_usage = Some(std::sync::Arc::new(*summary));
                }
                return;
            }
            ClientEvent::ThreadSearchResults {
                query,
                origin: crate::client::ThreadSearchOrigin::Sidebar,
                matches,
                threads,
            } => {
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
            ClientEvent::ThreadSearchResults {
                query,
                origin: crate::client::ThreadSearchOrigin::Palette,
                matches,
                threads,
            } => {
                if palette_search_query.as_deref() == Some(query.trim()) {
                    server.live.palette_thread_search_pending = false;
                    server.live.palette_thread_search_matches.clear();
                    for m in matches {
                        server.live.palette_thread_search_matches.insert(m.thread_id.clone(), m);
                    }
                    server.live.palette_thread_search_extra_threads = threads;
                }
                return;
            }
            ClientEvent::ThreadSearchFailed {
                origin: crate::client::ThreadSearchOrigin::Sidebar,
                ..
            } => {
                server.live.thread_search_pending = false;
                return;
            }
            ClientEvent::ThreadSearchFailed {
                origin: crate::client::ThreadSearchOrigin::Palette,
                ..
            } => {
                server.live.palette_thread_search_pending = false;
                return;
            }
            ClientEvent::ThreadPrefetchFailed(thread_id) => {
                let was_in_flight = server.live.in_flight_idle_prefetches.remove(&thread_id);
                self.fail_master_waiting_prefetch(id, &thread_id);
                if was_in_flight {
                    self.master_feed.bump();
                }
                return;
            }
            ClientEvent::IdleThreadSnapshotCached {
                environment_id,
                thread_id,
                page,
            } => {
                let was_in_flight = server.live.in_flight_idle_prefetches.remove(&thread_id);
                if !environment_id.is_empty()
                    && super::master_feed::norm_env_id(&environment_id)
                        != super::master_feed::norm_env_id(id)
                {
                    self.finish_master_waiting_prefetch(id, &thread_id);
                    if was_in_flight {
                        self.master_feed.bump();
                    }
                    return;
                }
                if let Some(scope) = server.live.draft_server_key.as_deref() {
                    crate::storage::upsert_cached_thread_page(
                        id,
                        scope,
                        &thread_id,
                        std::sync::Arc::clone(&page),
                        super::master_feed::now_epoch_ms() as u64,
                    );
                }
                let hub_scan_items = super::events::mentions_hub_events(&page.items)
                    .then(|| page.items.clone());
                let takeaway_page = std::sync::Arc::clone(&page);
                let seq = page.snapshot_sequence;
                let prev_seq = server
                    .live
                    .thread_sequences
                    .get(&thread_id)
                    .copied()
                    .unwrap_or(0);
                let should_refresh = seq >= prev_seq
                    || server.live.stale_timeline_threads.contains(&thread_id)
                    || !server.live.cached_thread_pages.contains_key(&thread_id);
                if should_refresh {
                    // Drop any stale older live timeline so freshly fetched waiting requests
                    // aren't shadowed by an obsolete projection.
                    if server.live.timelines.contains_key(&thread_id)
                        && (seq > prev_seq
                            || server.live.stale_timeline_threads.contains(&thread_id))
                    {
                        server.live.timelines.remove(&thread_id);
                    }
                    server
                        .live
                        .thread_sequences
                        .entry(thread_id.clone())
                        .and_modify(|cur| *cur = (*cur).max(seq))
                        .or_insert(seq);
                    server.live.stale_timeline_threads.remove(&thread_id);
                    server.live.cached_thread_pages.insert(thread_id.clone(), page);
                    server.live.cached_thread_page_order.retain(|t| t != &thread_id);
                    server.live.cached_thread_page_order.push_back(thread_id.clone());
                    while server.live.cached_thread_page_order.len() > 24 {
                        if let Some(evict) = server.live.cached_thread_page_order.pop_front() {
                            server.live.cached_thread_pages.remove(&evict);
                        }
                    }
                }
                self.record_thread_takeaway_from_items(
                    id,
                    &thread_id,
                    &takeaway_page.items,
                    takeaway_page.shell_hint.as_deref(),
                );
                self.finish_master_waiting_prefetch(id, &thread_id);
                let norm_id = super::master_feed::norm_env_id(id);
                if was_in_flight
                    || self
                        .master_feed
                        .sheet_stack
                        .iter()
                        .any(|layer| layer.matches_thread(&norm_id, &thread_id))
                {
                    self.master_feed.bump();
                }
                if let Some(scan_items) = hub_scan_items {
                    let _ = self.scan_thread_hub_events_in_slice(id, &thread_id, &scan_items, true);
                }
                return;
            }
            ClientEvent::RuntimeResponseFinished { key, result } => {
                self.finish_remote_runtime_response(id, &key, result);
                return;
            }
            ClientEvent::ThreadTimelineLoaded {
                thread_id,
                items,
                run_ids,
                history_cursor,
                has_more_history,
                snapshot_sequence,
            } => {
                server.live.loading_threads.remove(&thread_id);
                server.live.in_flight_idle_prefetches.remove(&thread_id);
                server.live.stale_timeline_threads.remove(&thread_id);
                server
                    .live
                    .timelines
                    .insert(thread_id.clone(), crate::tracked::TrackedVec::from(items));
                server.live.timeline_run_ids.insert(thread_id.clone(), run_ids);
                if let Some(seq) = snapshot_sequence {
                    server
                        .live
                        .thread_sequences
                        .entry(thread_id.clone())
                        .and_modify(|cur| *cur = (*cur).max(seq))
                        .or_insert(seq);
                }
                server.live.thread_history.insert(
                    thread_id.clone(),
                    ThreadHistoryState {
                        has_more: has_more_history && history_cursor.is_some(),
                        cursor: history_cursor,
                        loading: false,
                        error: None,
                        loaded_earlier_pages: 0,
                    },
                );
                self.record_thread_takeaway_from_env_slice(id, &thread_id);
                let _ = self.scan_thread_hub_events_in_env(id, &thread_id, false);
                return;
            }
            ClientEvent::ThreadSequenceUpdated { thread_id, sequence } => {
                if home_master_tid.as_deref() == Some(thread_id.as_str()) {
                    server
                        .live
                        .thread_sequences
                        .entry(thread_id)
                        .and_modify(|cur| *cur = (*cur).max(sequence))
                        .or_insert(sequence);
                    return;
                }
                // Never advance `thread_sequences` when deltas aren't applied to the cached
                // timeline — mark the thread stale so focusing it reloads gap-free!
                if server.live.timelines.contains_key(&thread_id)
                    || server.live.cached_thread_pages.contains_key(&thread_id)
                {
                    server.live.stale_timeline_threads.insert(thread_id);
                }
                return;
            }
            ClientEvent::ThreadItemUpserted { thread_id, item, .. } => {
                if home_master_tid.as_deref() == Some(thread_id.as_str()) {
                    let items = server.live.timelines.entry(thread_id).or_default();
                    let incoming = *item;
                    if let TimelineItem::UserMessage { ref message_id, .. } = incoming {
                        let local_id = format!("local-{message_id}");
                        items.retain(|it| it.id() != local_id);
                    }
                    if let Some(pos) = items.iter().position(|it| it.id() == incoming.id()) {
                        items[pos] = incoming;
                    } else {
                        items.push(incoming);
                    }
                    bump_master_feed = true;
                    None
                } else {
                    server.live.stale_timeline_threads.insert(thread_id);
                    return;
                }
            }
            ClientEvent::ThreadItemRemoved {
                thread_id,
                item_id,
                message_id,
            } => {
                if home_master_tid.as_deref() == Some(thread_id.as_str()) {
                    if let Some(items) = server.live.timelines.get_mut(&thread_id) {
                        items.retain(|existing| {
                            if !item_id.is_empty() && existing.id() == item_id {
                                return false;
                            }
                            if let Some(mid) = message_id.as_deref()
                                && matches!(
                                    existing,
                                    TimelineItem::UserMessage { message_id: m, .. }
                                        | TimelineItem::AssistantMessage { message_id: m, .. }
                                        if m == mid
                                )
                            {
                                return false;
                            }
                            true
                        });
                    }
                    bump_master_feed = true;
                    None
                } else {
                    server.live.stale_timeline_threads.insert(thread_id);
                    return;
                }
            }
            ClientEvent::ThreadMessageTextUpdated {
                thread_id,
                message_id,
                text,
                ..
            } => {
                if home_master_tid.as_deref() == Some(thread_id.as_str()) {
                    if let Some(items) = server.live.timelines.get_mut(&thread_id) {
                        for existing in items.iter_mut() {
                            match existing {
                                TimelineItem::UserMessage {
                                    message_id: mid,
                                    text: body,
                                    ..
                                }
                                | TimelineItem::AssistantMessage {
                                    message_id: mid,
                                    text: body,
                                    ..
                                } if mid == &message_id => {
                                    *body = text.clone();
                                }
                                _ => {}
                            }
                        }
                    }
                    bump_master_feed = true;
                    None
                } else {
                    server.live.stale_timeline_threads.insert(thread_id);
                    return;
                }
            }
            ClientEvent::ThreadTextDelta {
                thread_id,
                target,
                id: item_id,
                chunk,
                done,
                ..
            } => {
                if home_master_tid.as_deref() == Some(thread_id.as_str()) {
                    let items = server.live.timelines.entry(thread_id).or_default();
                    if target == "message" {
                        if let Some(TimelineItem::AssistantMessage { text, streaming, .. }) =
                            items.iter_mut().rev().find(|it| it.id() == item_id)
                        {
                            text.push_str(&chunk);
                            if done {
                                *streaming = false;
                            }
                        } else if !chunk.is_empty() {
                            items.push(TimelineItem::AssistantMessage {
                                id: item_id.clone(),
                                message_id: item_id,
                                text: chunk,
                                streaming: !done,
                                timestamp: "now".to_owned(),
                                meta: None,
                            });
                        }
                    } else if target == "reasoning"
                        && let Some(TimelineItem::Reasoning { text, streaming, .. }) =
                            items.iter_mut().rev().find(|it| it.id() == item_id)
                    {
                        text.push_str(&chunk);
                        if done {
                            *streaming = false;
                        }
                    }
                    bump_master_feed = true;
                    None
                } else {
                    server.live.stale_timeline_threads.insert(thread_id);
                    return;
                }
            }
            ClientEvent::ThreadRunRemoved { thread_id, .. }
            | ClientEvent::ThreadCheckpointCaptured { thread_id, .. } => {
                server.live.stale_timeline_threads.insert(thread_id);
                return;
            }
            ClientEvent::RuntimeRequestUpdated {
                thread_id,
                request_id,
                status,
                response_mode,
                answers,
            } => {
                if let Some(items) = server.live.timelines.get_mut(&thread_id) {
                    crate::protocol::apply_runtime_request_update(
                        items,
                        &request_id,
                        &status,
                        response_mode,
                        answers,
                    );
                } else {
                    server.live.stale_timeline_threads.insert(thread_id);
                }
                return;
            }
            ClientEvent::ScratchProjectResolved { request_id, result } => {
                if let Some(pending) = server.live.master.pending_launch.as_mut()
                    && pending.request_id == request_id
                {
                    match result {
                        Ok(project_id) => pending.project_id = Some(project_id),
                        Err(why) => {
                            if let Some(p) = server.live.master.pending_launch.take() {
                                let below = crate::composer_md::to_markdown(&server.live.master.input);
                                let focused = server.live.master.input.focused;
                                server.live.master.input = crate::composer_md::new_edit(
                                    &text_above(p.prompt, &below),
                                );
                                server.live.master.input.focused = focused;
                                if !p.attachments.is_empty() {
                                    let restored: Vec<ComposerAttachment> = p
                                        .attachments
                                        .iter()
                                        .map(|a| ComposerAttachment {
                                            local_id: a.id.clone(),
                                            kind: a.kind.clone(),
                                            name: a.name.clone(),
                                            mime_type: a.mime_type.clone(),
                                            size_bytes: a.size_bytes,
                                            status: ComposerAttachmentStatus::Ready(a.id.clone()),
                                            preview: None,
                                            raw_bytes: None,
                                        })
                                        .collect();
                                    server.live.master.attachments.splice(..0, restored);
                                }
                                for ctx in p.context_threads {
                                    if !server
                                        .live
                                        .master
                                        .attached_threads
                                        .iter()
                                        .any(|(_, id, _)| *id == ctx.1)
                                    {
                                        server.live.master.attached_threads.push(ctx);
                                    }
                                }
                            }
                            error_banner_msg = Some(format!("{}: {why}", server.label));
                        }
                    }
                }
                None
            }
            ClientEvent::ThreadLaunched(tid) => {
                server.live.draft_threads.remove(&tid);
                server.live.draft_thread_worktree.remove(&tid);
                server.live.draft_thread_base_ref.remove(&tid);
                server.live.draft_thread_pr_links.remove(&tid);
                server.live.forked_worktree_pending.remove(&tid);
                server.live.in_flight_launches.remove(&tid);
                if server.live.optimistic_running_threads.contains_key(&tid) {
                    server
                        .live
                        .optimistic_running_threads
                        .insert(tid.clone(), Instant::now());
                }
                if server.live.background_launched_threads.remove(&tid)
                    && home_master_tid.as_deref() != Some(tid.as_str())
                    && let Some(bridge) = server.bridge.as_ref()
                {
                    // Pooled servers don't apply non-master live deltas, so drop the implicit
                    // background side subscription instead of leaking it indefinitely.
                    bridge.send(ClientCommand::UnsubscribeSideThread(tid));
                }
                return;
            }
            ClientEvent::ThreadLaunchFailed { thread_id, error } => {
                if let Some(tid) = thread_id {
                    server.live.background_launched_threads.remove(&tid);
                    server.live.pending_worktree_base.remove(&tid);
                    server.live.optimistic_running_threads.remove(&tid);
                    if let Some(thr) = server.threads.iter_mut().find(|t| t.id == tid) {
                        thr.clear_optimistic_runtime_status();
                    }
                    if let Some(items) = server.live.timelines.get_mut(&tid) {
                        items.retain(|it| !it.id().starts_with("local-"));
                    }
                    if let Some(launch) = server.live.in_flight_launches.remove(&tid) {
                        if launch.draft.composer == ComposerKind::Master {
                            server.threads.retain(|t| t.id != tid);
                            server.live.draft_threads.remove(&tid);
                            server.live.timelines.remove(&tid);
                            server.live.draft_thread_worktree.remove(&tid);
                            server.live.draft_thread_base_ref.remove(&tid);
                            server.live.draft_thread_pr_links.remove(&tid);
                            unbind_master = Some((server.id.clone(), tid.clone()));
                            if is_home_env {
                                restore_home_master_draft = Some(launch.draft);
                            } else {
                                give_back_message_to_live(&mut server.live, &tid, launch.draft);
                            }
                        } else {
                            if let Some((previous, optimistic)) = launch.restore_title
                                && let Some(thr) = server.threads.iter_mut().find(|t| t.id == tid)
                                && thr.title == optimistic
                            {
                                thr.title = previous;
                            }
                            if launch.was_draft {
                                server.live.draft_threads.insert(tid.clone());
                                server
                                    .live
                                    .draft_thread_worktree
                                    .insert(tid.clone(), launch.use_worktree);
                            } else if launch.was_forked_worktree {
                                server.live.forked_worktree_pending.insert(tid.clone());
                            }
                            if let Some(base_ref) = launch.worktree_base_ref {
                                server.live.draft_thread_base_ref.insert(tid.clone(), base_ref);
                            }
                            if let Some(pr) = launch.link_pr {
                                server.live.draft_thread_pr_links.insert(tid.clone(), pr);
                            }
                            give_back_message_to_live(&mut server.live, &tid, launch.draft);
                        }
                    }
                }
                error_banner_msg = Some(format!("{}: {error}", server.label));
                None
            }
            ClientEvent::MessageDispatchFailed {
                thread_id,
                message_id,
                draft,
                error,
            } => {
                server.live.optimistic_running_threads.remove(&thread_id);
                if let Some(thr) = server.threads.iter_mut().find(|t| t.id == thread_id)
                    && thr.status == "starting"
                {
                    thr.clear_optimistic_runtime_status();
                }
                let local_id = format!("local-{message_id}");
                let mut already_arrived = false;
                if let Some(items) = server.live.timelines.get_mut(&thread_id) {
                    items.retain(|it| it.id() != local_id);
                    already_arrived = items.iter().any(|it| {
                        matches!(it, TimelineItem::UserMessage { message_id: mid, .. } if *mid == message_id)
                    });
                }
                if let Some(queue) = server.live.queued_runs.get_mut(&thread_id) {
                    let pending_id = format!("pending-{message_id}");
                    queue.retain(|q| q.run_id != pending_id);
                }
                if !already_arrived {
                    if is_home_env && draft.composer == ComposerKind::Master {
                        restore_home_master_draft = Some(*draft);
                    } else {
                        give_back_message_to_live(&mut server.live, &thread_id, *draft);
                    }
                    error_banner_msg = Some(format!("{}: {error}", server.label));
                }
                None
            }
            ClientEvent::QueuedRunEditFailed {
                thread_id,
                previous,
                draft,
                error,
            } => {
                if let Some(entry) = server
                    .live
                    .queued_runs
                    .get_mut(&thread_id)
                    .and_then(|queue| queue.iter_mut().find(|q| q.run_id == previous.run_id))
                {
                    *entry = *previous;
                }
                give_back_message_to_live(&mut server.live, &thread_id, *draft);
                error_banner_msg = Some(format!("{}: {error}", server.label));
                None
            }
            ClientEvent::QueueChangeFailed {
                thread_id,
                change,
                error,
            } => {
                if let Some(run) = (*change).into_run() {
                    let queue = server.live.queued_runs.entry(thread_id).or_default();
                    if !queue.iter().any(|q| q.run_id == run.run_id) {
                        queue.push(run);
                    }
                }
                error_banner_msg = Some(format!("{}: {error}", server.label));
                None
            }
            ClientEvent::AttachmentUploadReady {
                local_id,
                attachment_id,
            } => {
                if let Some(att) = pooled_draft_attachment_mut(&mut server.live, &local_id)
                    && att.status == ComposerAttachmentStatus::Uploading
                {
                    att.status = ComposerAttachmentStatus::Ready(attachment_id);
                    if !att.is_image() {
                        att.raw_bytes = None;
                    }
                }
                return;
            }
            ClientEvent::AttachmentUploadFailed { local_id, error } => {
                if let Some(att) = pooled_draft_attachment_mut(&mut server.live, &local_id)
                    && att.status == ComposerAttachmentStatus::Uploading
                {
                    att.status = ComposerAttachmentStatus::Failed(error.clone());
                    error_banner_msg =
                        Some(format!("{}: Attachment upload failed: {error}", server.label));
                }
                None
            }
            ClientEvent::ProjectFileSaved(save) => {
                let replaces = vec![file_content_revision(&save.contents)];
                let key = (save.cwd, save.relative_path);
                if let Some(unsaved) = server.live.unsaved_files.get_mut(&key) {
                    if unsaved.text.as_str() == save.contents.as_ref() {
                        server.live.unsaved_files.remove(&key);
                    } else {
                        unsaved.replaces = replaces;
                    }
                }
                return;
            }
            ClientEvent::ProjectFileSaveFailed { save, failure } => {
                let path = save.relative_path.clone();
                let attempted = file_content_revision(&save.contents);
                let key = (save.cwd, save.relative_path);
                let unsaved = server
                    .live
                    .unsaved_files
                    .entry(key)
                    .or_insert_with(|| UnsavedFile {
                        text: save.contents.as_ref().to_owned(),
                        replaces: save.replaces.unwrap_or_default(),
                    });
                match failure {
                    FileSaveFailure::ChangedOnDisk => {
                        error_banner_msg = Some(format!(
                            "{}: {path} changed on disk, so your edit wasn’t saved. Open it to choose which version to keep.",
                            server.label
                        ));
                    }
                    FileSaveFailure::Other(error) => {
                        if !unsaved.replaces.contains(&attempted) {
                            unsaved.replaces.push(attempted);
                        }
                        error_banner_msg = Some(format!(
                            "{}: {path} wasn’t saved. {error}",
                            server.label
                        ));
                    }
                }
                None
            }
            ClientEvent::SshTunnelUpdated(info) => {
                server.live.active_ssh_tunnel = info;
                return;
            }
            ClientEvent::ThreadQueuedRunsUpdated {
                thread_id,
                queued_runs,
                active_run_id,
            } => {
                if queued_runs.is_empty() {
                    server.live.queued_runs.remove(&thread_id);
                } else {
                    server.live.queued_runs.insert(thread_id.clone(), queued_runs);
                }
                if let Some(rid) = active_run_id {
                    server.live.active_run_ids.insert(thread_id, rid);
                } else {
                    server.live.active_run_ids.remove(&thread_id);
                }
                return;
            }
            ClientEvent::ThreadRootNodeUpdated {
                thread_id,
                status,
                started_at,
                completed_at,
            } => {
                if let Some(slot) = server.threads.iter_mut().find(|t| t.id == thread_id) {
                    super::apply_root_node_status(
                        slot,
                        &status,
                        started_at.as_deref(),
                        completed_at.as_deref(),
                    );
                }
                return;
            }
            ClientEvent::ThreadProjectionMeta {
                thread_id,
                subagents,
                ..
            } => {
                if !subagents.is_empty() {
                    server.live.thread_subagents.insert(thread_id, subagents);
                }
                return;
            }
            ClientEvent::WorktreeSetupUpdated {
                thread_id,
                snapshot,
            } => {
                if let Some(ref snap) = snapshot
                    && let Some(wt) = snap
                        .worktree_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                {
                    if let Some(thr) = server.threads.iter_mut().find(|t| t.id == thread_id) {
                        if thr.worktree_path.as_deref().is_none_or(|p| p.trim().is_empty()) {
                            thr.worktree_path = Some(Box::<str>::from(wt));
                        }
                        if let Some(b) = snap
                            .branch
                            .as_deref()
                            .map(str::trim)
                            .filter(|b| !b.is_empty())
                            && thr.branch.as_deref().is_none_or(|cur| cur.trim().is_empty())
                        {
                            thr.branch = Some(Box::<str>::from(b));
                        }
                    }
                    server.live.pending_worktree_base.remove(&thread_id);
                }
                match snapshot {
                    Some(snap) if matches!(snap.phase.as_str(), "running" | "failed") => {
                        server.live.worktree_setups.insert(thread_id, *snap);
                    }
                    _ => {
                        server.live.worktree_setups.remove(&thread_id);
                        server.live.pending_worktree_base.remove(&thread_id);
                        server.live.failed_launch_drafts.remove(&thread_id);
                    }
                }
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
                if !live {
                    server.live.host_resources.mark_disconnected();
                    server.live.thread_search_pending = false;
                    server.live.palette_thread_search_pending = false;
                    if !server.live.runtime_requests.sending.is_empty() {
                        server.live.runtime_requests.sending.clear();
                        error_banner_msg = Some(format!(
                            "{}: connection lost. Check the request status before retrying.",
                            server.label
                        ));
                    }
                    clear_prefetches = true;
                    None
                } else {
                    if matches!(
                        self.active_tab,
                        super::WorkspaceTab::Master | super::WorkspaceTab::PullRequests
                    ) && !server.live.scheduled_tasks_subscribed
                        && let Some(bridge) = server.bridge.as_ref()
                    {
                        server.live.scheduled_tasks_subscribed = true;
                        server.live.scheduled_tasks_feed = FeedState::Loading;
                        bridge.send(ClientCommand::SubscribeScheduledTasks);
                    }
                    if is_home_env {
                        resubscribe_home_master = true;
                    }
                    is_back = true;
                    None
                }
            }
            ClientEvent::ConnectionOffline { label, detail } => {
                server.reach = Reach::Offline;
                server.live.connection = ConnectionState::Offline { label, detail };
                server.live.thread_search_pending = false;
                server.live.palette_thread_search_pending = false;
                if !server.live.runtime_requests.sending.is_empty() {
                    server.live.runtime_requests.sending.clear();
                    error_banner_msg = Some(format!(
                        "{}: connection lost. Check the request status before retrying.",
                        server.label
                    ));
                }
                clear_prefetches = true;
                None
            }
            ClientEvent::SessionRevoked(_) => {
                let url = match &server.live.connection {
                    ConnectionState::Connected { base_url, .. } => Some(base_url.clone()),
                    ConnectionState::Connecting(url) => Some(url.clone()),
                    _ => server.direct_base_url(),
                };
                server.refuse(Refusal::SignIn);
                revoked_url_to_scrub = Some(url);
                None
            }
            ClientEvent::ConnectApprovalPending { .. } => return server.refuse(Refusal::Approval),
            ClientEvent::IdentityMismatch { .. } => return server.refuse(Refusal::Replaced),
            ClientEvent::Error(_) => {
                // Its worker gave up. Once it got in, this is about something smaller.
                if !server.joined {
                    server.reach = Reach::Offline;
                    server.live.thread_search_pending = false;
                    server.live.palette_thread_search_pending = false;
                    server.live.runtime_requests.sending.clear();
                    server.close();
                    server.try_again_at = Some(Instant::now() + TRY_AGAIN_AFTER);
                    clear_prefetches = true;
                    None
                } else {
                    return;
                }
            }
            ClientEvent::ShellLoaded(list) => {
                server.projects = list.projects;
                let mut incoming = list.threads;
                incoming.retain(|t| !t.is_archived() && t.deleted_at.is_none());
                server.threads = merge_shell_threads(
                    &server.threads,
                    incoming,
                    &mut server.live.draft_threads,
                    &server.live.in_flight_launches,
                );
                for thr in &mut server.threads {
                    reconcile_pooled_optimistic_status(&mut server.live, thr);
                }
                server.live.older_settled = list.older_settled;
                server.live.older_settled_loading = false;
                server.live.older_settled_exhausted = false;
                server.live.older_settled_error = None;
                server.live.older_settled_cursor = None;
                server.live.older_settled_cursor_scope = None;
                prime_prs = server.reach == Reach::Live
                    && !server.live.prs_loaded_once
                    && server.live.pr_refresh_epoch == 0
                    && server.live.pull_requests.is_empty();
                if matches!(
                    self.active_tab,
                    super::WorkspaceTab::Master | super::WorkspaceTab::PullRequests
                ) && server.reach == Reach::Live
                    && !server.live.scheduled_tasks_subscribed
                    && let Some(bridge) = server.bridge.as_ref()
                {
                    server.live.scheduled_tasks_subscribed = true;
                    server.live.scheduled_tasks_feed = FeedState::Loading;
                    bridge.send(ClientCommand::SubscribeScheduledTasks);
                }
                if is_home_env {
                    resubscribe_home_master = true;
                }
                shell_loaded = true;
                None
            }
            ClientEvent::ThreadUpdated(mut thread) => {
                let thread_id = thread.id.clone();
                server.live.draft_threads.remove(&thread_id);
                let mut was_active = false;
                let mut prev_completed_at: Option<Box<str>> = None;
                if let Some(prev) = server.threads.iter().find(|t| t.id == thread_id) {
                    was_active = prev.is_working_or_waiting();
                    prev_completed_at = prev.latest_run_completed_at.clone();
                    super::events::preserve_merged_pr_links(
                        &prev.pull_requests,
                        &mut thread.pull_requests,
                    );
                }
                reconcile_pooled_optimistic_status(&mut server.live, &mut thread);
                if was_active
                    && !thread.is_working_or_waiting()
                    && !thread.needs_attention()
                    && !thread.is_settled()
                    && !thread.is_archived()
                    && (thread.latest_run_completed_at == prev_completed_at
                        || thread
                            .latest_run_completed_at
                            .as_deref()
                            .is_none_or(str::is_empty))
                {
                    let prev_ms = prev_completed_at
                        .as_deref()
                        .and_then(crate::protocol::parse_iso8601_utc_ms)
                        .unwrap_or(0);
                    let adj_ms = super::master_feed::now_epoch_ms()
                        .saturating_add(server.live.server_clock_offset_ms.unwrap_or(0));
                    let ts = crate::protocol::iso8601_utc_from_epoch_ms(
                        adj_ms.max(prev_ms.saturating_add(1)),
                    );
                    thread.latest_run_completed_at = Some(ts.into_boxed_str());
                }
                if thread.is_archived() || thread.deleted_at.is_some() {
                    server.threads.retain(|t| t.id != thread_id);
                } else {
                    for link in &thread.pull_requests {
                        if link.number > 0
                            && !link.repository.is_empty()
                            && link
                                .snapshot
                                .as_deref()
                                .and_then(|s| s.state.as_deref())
                                .is_some_and(|st| st.eq_ignore_ascii_case("merged"))
                        {
                            for e in &mut server.live.pull_requests {
                                if e.number == link.number
                                    && e.repository.eq_ignore_ascii_case(&link.repository)
                                    && !e.state.eq_ignore_ascii_case("merged")
                                {
                                    e.state = "merged".to_owned();
                                    e.is_draft = false;
                                    e.auto_merge_enabled = Some(false);
                                    e.auto_merge_method = None;
                                    e.merge_queue = None;
                                    e.rebase_required = None;
                                }
                            }
                        }
                    }
                    super::upsert_by(&mut server.threads, *thread, |a, b| a.id == b.id);
                }
                Some(thread_id)
            }
            ClientEvent::ThreadPatched { thread_id, patch } => {
                if let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) {
                    let was_active = thread.is_working_or_waiting();
                    let prev_completed_ms = thread
                        .latest_run_completed_at
                        .as_deref()
                        .and_then(crate::protocol::parse_iso8601_utc_ms)
                        .unwrap_or(0);
                    let prev_prs = patch
                        .get("pullRequests")
                        .is_some()
                        .then(|| thread.pull_requests.clone());
                    thread.apply_patch(&patch);
                    if let Some(prev_prs) = prev_prs {
                        super::events::preserve_merged_pr_links(
                            &prev_prs,
                            &mut thread.pull_requests,
                        );
                    }
                    reconcile_pooled_optimistic_status(&mut server.live, thread);
                    let patch_omitted_completed = patch
                        .get("latestRunCompletedAt")
                        .and_then(|v| v.as_str())
                        .is_none();
                    if was_active
                        && !thread.is_working_or_waiting()
                        && !thread.needs_attention()
                        && !thread.is_settled()
                        && !thread.is_archived()
                        && (patch_omitted_completed
                            || thread
                                .latest_run_completed_at
                                .as_deref()
                                .is_none_or(str::is_empty))
                    {
                        let adj_ms = super::master_feed::now_epoch_ms()
                            .saturating_add(server.live.server_clock_offset_ms.unwrap_or(0));
                        let ts = crate::protocol::iso8601_utc_from_epoch_ms(
                            adj_ms.max(prev_completed_ms.saturating_add(1)),
                        );
                        thread.latest_run_completed_at = Some(ts.into_boxed_str());
                    }
                }
                server.threads.retain(|t| !t.is_archived() && t.deleted_at.is_none());
                Some(thread_id)
            }
            ClientEvent::ThreadRemoved(thread_id) => {
                server.threads.retain(|t| t.id != thread_id);
                server.live.master.attached_threads.retain(|(_, tid, _)| tid != &thread_id);
                unbind_master = Some((server.id.clone(), thread_id));
                None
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
                server.live.thread_changes.remove_sent(&command_id);
                if let Some((thread_id, change)) = server.sent.remove(&command_id) {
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
                    if matches!(change, ThreadChange::Settle | ThreadChange::Archive) {
                        self.invalidate_park_undo_for_env_threads(
                            Some(&super::master_feed::norm_env_id(id)),
                            &[thread_id],
                        );
                    }
                    self.set_error_banner(format!("{name} on {label} couldn’t be {how}: {error}"));
                    return;
                }
                refresh_queued_change_err = Some((command_id, result.err()));
                None
            }
            ClientEvent::BrowserDownloadSaved { to, result, quarantined } => {
                self.handle_browser_download_saved(to, result, quarantined);
                return;
            }
            _ => return,
        };
        if let Some(revoked_url) = revoked_url_to_scrub {
            self.scrub_revoked_catalog_tokens(id, revoked_url.as_deref());
            self.save_persisted();
            return;
        }
        if let Some((command_id, err)) = refresh_queued_change_err {
            if let Some(at) = self
                .persisted
                .queued_thread_changes
                .iter()
                .position(|q| q.command_id == command_id)
            {
                let done = self.persisted.queued_thread_changes.remove(at);
                self.save_persisted();
                if let Some(error) = err
                    && !done.change.is_about_reading()
                {
                    let label = self
                        .other_servers
                        .get(id)
                        .map(|s| s.label.clone())
                        .unwrap_or_else(|| id.to_owned());
                    let name = self
                        .other_servers
                        .get(id)
                        .and_then(|s| s.thread(&done.thread_id))
                        .map(|t| single_line_title(&t.title))
                        .filter(|t| !t.is_empty())
                        .map(|t| format!("“{t}”"))
                        .unwrap_or_else(|| "The thread".to_owned());
                    if let Some(bridge) = self
                        .other_servers
                        .get(id)
                        .and_then(|s| s.bridge.as_ref())
                    {
                        bridge.send(ClientCommand::RefreshShell);
                    }
                    self.set_error_banner(format!(
                        "{name} on {label} couldn’t be {}: {error}",
                        done.change.participle()
                    ));
                }
            }
            return;
        }
        if clear_prefetches {
            if let Some(server) = self.other_servers.get_mut(id) {
                server.live.in_flight_idle_prefetches.clear();
                super::workspace_snapshots::cancel_in_flight_workspace_snapshots_map(
                    &mut server.live.workspace_snapshot_refreshes,
                );
            }
            let norm_id = super::master_feed::norm_env_id(id);
            self.master_feed
                .new_work
                .file_index_requested
                .retain(|(e, _)| *e != norm_id);
            self.clear_master_prefetches_for_env(id);
            if let Some((label, stall)) = event_loop_stall {
            self.observe_event_loop_stall(id, &label, Some(&stall));
        }
        if let Some((thread_id, result)) = remote_force_stop {
            self.force_stop_finished_elsewhere(id, &thread_id, result);
            return;
        }
        if let Some(msg) = error_banner_msg {
                self.set_error_banner(msg);
            }
            self.master_feed.bump();
            return;
        }
        if let Some(draft) = restore_home_master_draft {
            let prompt = crate::custom::fences::strip_context(&draft.text).to_owned();
            self.restore_master_prompt_and_attachments(
                prompt,
                draft.attachments,
                draft.context_threads,
            );
            self.master_feed.bump();
        }
        if bump_master_feed {
            self.master_feed.bump();
            return;
        }
        if let Some((srv_id, tid)) = unbind_master {
            self.master_feed.forget_thread(&srv_id, &tid);
            if self
                .persisted
                .master_threads
                .get(&srv_id)
                .map(String::as_str)
                == Some(tid.as_str())
            {
                self.persisted.master_threads.remove(&srv_id);
                self.save_persisted();
                self.dock_badge_cache_key = None;
                self.sync_dock_badge();
            }
        }
        if let Some((label, stall)) = event_loop_stall {
            self.observe_event_loop_stall(id, &label, Some(&stall));
        }
        if let Some((thread_id, result)) = remote_force_stop {
            self.force_stop_finished_elsewhere(id, &thread_id, result);
            return;
        }
        if let Some(msg) = error_banner_msg {
            self.set_error_banner(msg);
            return;
        }
        if let Some(endpoints) = learned_endpoints {
            self.handle_direct_endpoints_learned(id, &endpoints);
            return;
        }
        if prime_prs {
            self.prime_pooled_prs_and_issues(id);
        }
        self.note_news_elsewhere(id, news.as_deref(), Instant::now());
        if news.is_none() {
            self.seed_master_stream_for_env(id);
        }
        if resubscribe_home_master && self.is_master_conversation_shown() {
            self.ensure_master_subscribed();
        }
        if is_back {
            self.upload_pending_hub_attachments(id);
        }
        if shell_loaded || is_back {
            self.send_palette_search_to_other_server(id);
        }
    }

    /// Keeps the new token of the T3 Connect account, which bridge `source` got, and tells every
    /// other bridge (including focused, system, pending additive, and pooled bridges).
    pub(super) fn cloud_token_rotated(&mut self, source: TokenRotationSource<'_>, token: String) {
        let from_pooled = match source {
            TokenRotationSource::Pooled(id) => Some(id),
            _ => None,
        };
        for server in self
            .other_servers
            .list
            .iter()
            .filter(|o| Some(o.id.as_str()) != from_pooled)
        {
            if let (Some(Way::Cloud { .. } | Way::Catalog { .. }), Some(bridge)) =
                (&server.way, &server.bridge)
            {
                bridge.send(ClientCommand::UseCloudToken(token.clone()));
            }
        }
        if !matches!(source, TokenRotationSource::System)
            && let Some(sys) = &self.system_bridge
        {
            sys.send(ClientCommand::UseCloudToken(token.clone()));
        }
        if !matches!(source, TokenRotationSource::Focused)
            && let Some(bridge) = &self.bridge
        {
            bridge.send(ClientCommand::UseCloudToken(token.clone()));
        }
        if !matches!(source, TokenRotationSource::PendingAdditive)
            && let Some(bridge) = &self.pending_additive_bridge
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

    /// Cancels reconnect backoff on pooled servers that are offline or retrying without
    /// unnecessarily probing healthy live connections.
    pub(super) fn wake_offline_other_servers(&mut self) {
        for server in self.other_servers.list_mut() {
            if server.try_again_at.take().is_some() {
                server.way = None;
            } else if matches!(server.reach, Reach::Offline)
                && let Some(bridge) = &server.bridge
            {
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
            && (self.finished_after_last_visit_elsewhere(server, thread) == Some(true)
                || (!server.tracks_visits()
                    && server.live.thread_completed_unseen.contains(&thread.id)))
    }

    /// Threads on other servers for the Dock badge, by the same rule as the open server's.
    pub(super) fn threads_to_look_at_elsewhere(&self) -> usize {
        let servers = self
            .other_servers
            .list
            .iter()
            .filter(|server| !self.is_server_hidden(&server.id));
        servers
            .map(|server| {
                let asks = child_asks_among(&server.threads);
                let threads = server
                    .threads
                    .iter()
                    .filter(|t| t.is_in_inbox() && !self.is_master_on(&server.id, &t.id));
                threads
                    .filter(|t| {
                        t.needs_attention()
                            || asks.contains_key(t.id.as_str())
                            || (self.is_unseen_elsewhere(server, t)
                                && !self.is_hub_feeder_automation_thread(&server.id, t))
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
            if self.is_server_hidden(&server.id) {
                continue;
            }
            let asks = child_asks_among(&server.threads);
            let side_chats = super::sidebar_index::side_chats_among(&server.threads);
            for thread in server.threads.iter().filter(|t| {
                t.is_listed()
                    && !t.is_archived()
                    && !self.is_master_on(&server.id, &t.id)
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
        let multi_term = query.contains(char::is_whitespace);
        let mut found = self.elsewhere(|server, t| {
            if self.thread_by_id(&t.id).is_some() {
                return false;
            }
            if server.live.thread_search_matches.contains_key(&t.id) {
                return true;
            }
            let project_title = server.project_title(&t.project_id);
            let active_prs = t.active_pull_requests();
            let matches_term = |term: &str| {
                contains_ignore_ascii_case(&t.title, term)
                    || contains_ignore_ascii_case(project_title, term)
                    || contains_ignore_ascii_case(&server.label, term)
                    || t.branch
                        .as_deref()
                        .is_some_and(|b| contains_ignore_ascii_case(b, term))
                    || t.group
                        .as_ref()
                        .is_some_and(|g| contains_ignore_ascii_case(&g.name, term))
                    || contains_ignore_ascii_case(&t.model_selection.model, term)
                    || active_prs.iter().any(|pr| {
                        let hash_num = format!("#{}", pr.number);
                        contains_ignore_ascii_case(&hash_num, term)
                            || contains_ignore_ascii_case(&pr.repository, term)
                            || pr
                                .title
                                .as_deref()
                                .is_some_and(|title| contains_ignore_ascii_case(title, term))
                    })
            };
            if multi_term {
                query.split_whitespace().all(matches_term)
            } else {
                matches_term(&query)
            }
        });
        // Include older/settled threads returned by server-side `orchestration.searchThreads` on
        // pooled live environments.
        if self.scoped_project_id.is_none() {
            for server in &self.other_servers.list {
                if self.is_server_hidden(&server.id) {
                    continue;
                }
                for extra in &server.live.thread_search_extra_threads {
                    if !extra.is_listed()
                        || extra.is_archived()
                        || self.is_master_on(&server.id, &extra.id)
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
        self.open_thread_link(link, true);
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

    /// Whether a thread on `env_id` (focused or pooled) can be snoozed right now.
    pub fn can_snooze_thread_in_env(&self, env_id: &str, thread: &ThreadShell) -> bool {
        if thread.is_settled()
            || thread.is_archived()
            || Self::snooze_blocked_reason(thread).is_some()
        {
            return false;
        }
        let env = super::master_feed::norm_env_id(env_id);
        if super::master_feed::norm_env_id(&self.environment.environment_id) == env {
            self.can_organize_threads()
        } else {
            self.other_servers.get(&env).is_some_and(|o| o.can_organize())
        }
    }

    /// Snoozes a thread on another connected server until `snoozed_until`.
    pub fn snooze_thread_elsewhere(
        &mut self,
        server_id: &str,
        thread_id: &str,
        snoozed_until: String,
        label: &str,
    ) -> bool {
        let env = super::master_feed::norm_env_id(server_id);
        let Some(server) = self.other_servers.get_mut(&env).filter(|o| o.can_organize()) else {
            return false;
        };
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else {
            return false;
        };
        if thread.is_settled() || thread.is_archived() {
            return false;
        }
        if let Some(reason) = Self::snooze_blocked_reason(thread) {
            self.set_notice_banner(reason);
            return false;
        }
        let now = now_iso8601_utc();
        let change = ThreadChange::Snooze {
            until: snoozed_until,
        };
        thread.set_place(change.moved(&thread.place(), &now));
        thread.snoozed_at = Some(now.into());
        if let Some(bridge) = &server.bridge {
            let command_id = Uuid::new_v4().to_string();
            server
                .sent
                .insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        self.master_feed.bump();
        self.sync_dock_badge();
        self.set_notice_banner(format!("Thread snoozed ({label})"));
        true
    }

    /// Wakes a snoozed thread on another connected server.
    pub fn unsnooze_thread_elsewhere(&mut self, server_id: &str, thread_id: &str) -> bool {
        let env = super::master_feed::norm_env_id(server_id);
        let Some(server) = self.other_servers.get_mut(&env).filter(|o| o.can_organize()) else {
            return false;
        };
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else {
            return false;
        };
        let change = ThreadChange::Wake;
        thread.set_place(change.moved(&thread.place(), &now_iso8601_utc()));
        if let Some(bridge) = &server.bridge {
            let command_id = Uuid::new_v4().to_string();
            server
                .sent
                .insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        self.master_feed.bump();
        self.sync_dock_badge();
        self.set_notice_banner("Thread woken");
        true
    }

    pub(super) fn apply_snooze_elsewhere_silent(
        &mut self,
        server_id: &str,
        thread_id: &str,
        snoozed_until: String,
    ) -> bool {
        let env = super::master_feed::norm_env_id(server_id);
        let Some(server) = self.other_servers.get_mut(&env).filter(|o| o.can_organize()) else {
            return false;
        };
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else {
            return false;
        };
        if thread.is_settled() || thread.is_archived() || Self::snooze_blocked_reason(thread).is_some()
        {
            return false;
        }
        let now = now_iso8601_utc();
        let change = ThreadChange::Snooze {
            until: snoozed_until,
        };
        thread.set_place(change.moved(&thread.place(), &now));
        thread.snoozed_at = Some(now.into());
        if let Some(bridge) = &server.bridge {
            let command_id = Uuid::new_v4().to_string();
            server
                .sent
                .insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        self.master_feed.bump();
        self.sync_dock_badge();
        true
    }

    pub(super) fn apply_thread_settled_elsewhere(
        &mut self,
        server_id: &str,
        thread_id: &str,
        settled: bool,
    ) -> Option<crate::app::SidebarParkMove> {
        let env = super::master_feed::norm_env_id(server_id);
        let server = self.other_servers.get_mut(&env).filter(|o| o.can_organize())?;
        let change = if settled { ThreadChange::Settle } else { ThreadChange::Unsettle };
        let thread = server.threads.iter_mut().find(|t| t.id == thread_id)?;
        if thread.is_archived() || thread.is_settled() == settled {
            return None;
        }
        let before = Self::parking_of(thread);
        thread.set_place(change.moved(&thread.place(), &now_iso8601_utc()));
        let after = Self::parking_of(thread);
        if let Some(bridge) = &server.bridge {
            let command_id = Uuid::new_v4().to_string();
            server.sent.insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        self.master_feed.bump();
        self.sync_dock_badge();
        Some(crate::app::SidebarParkMove {
            server_id: Some(env),
            thread_id: thread_id.to_owned(),
            before,
            after,
        })
    }

    /// Settles a thread of another server, or takes it back to the inbox.
    pub fn settle_thread_elsewhere(&mut self, server_id: &str, thread_id: &str, settled: bool) {
        let Some(mv) = self.apply_thread_settled_elsewhere(server_id, thread_id, settled) else {
            return;
        };
        if settled {
            self.push_park_undo(vec![mv], "Thread settled".to_owned());
        } else {
            self.invalidate_park_undo_for_env_threads(mv.server_id.as_deref(), &[mv.thread_id]);
        }
    }

    /// Marks a thread on another server as visited so peeking it from HQ immediately demotes it
    /// to read and syncs the visit timestamp to that server (covering any pending Hub alert).
    pub fn mark_thread_visited_elsewhere(&mut self, server_id: &str, thread_id: &str) {
        self.preserve_hub_thread_before_visit(server_id, thread_id);
        let min_seen_ms = self.latest_hub_decide_event_ms(server_id, thread_id);
        let now_ms = self.adjusted_epoch_ms();
        let wall_now_ms = crate::protocol::epoch_ms_now();
        let Some(server) = self.other_servers.get_mut(server_id) else {
            return;
        };
        let tracks_visits = server.tracks_visits();
        let remote_now_ms =
            wall_now_ms.saturating_add(server.live.server_clock_offset_ms.unwrap_or(0));
        server.live.thread_completed_unseen.remove(thread_id);
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else {
            return;
        };
        let finished_ms = thread
            .latest_result_completed_at()
            .or(thread.latest_run_completed_at.as_deref())
            .and_then(crate::protocol::parse_iso8601_utc_ms)
            .unwrap_or(0);
        let woke_ms = thread.snooze_woke_at_ms(wall_now_ms).unwrap_or(0);
        let prev_ms = thread
            .last_visited_at
            .as_deref()
            .and_then(crate::protocol::parse_iso8601_utc_ms)
            .unwrap_or(0);
        let at_ms = now_ms
            .max(remote_now_ms)
            .max(finished_ms)
            .max(woke_ms)
            .max(min_seen_ms.unwrap_or(0))
            .max(prev_ms);
        let at = crate::protocol::iso8601_utc_from_epoch_ms(at_ms);
        thread.last_visited_at = Some(Box::<str>::from(at.as_str()));
        if server.can_organize()
            && let Some(bridge) = &server.bridge
        {
            let command_id = Uuid::new_v4().to_string();
            let change = ThreadChange::Visit {
                at: at.clone(),
                opened: true,
            };
            server.sent.insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
            bridge.send(ClientCommand::ChangeThread {
                command_id,
                thread_id: thread_id.to_owned(),
                change,
            });
        }
        if !tracks_visits {
            self.persisted
                .thread_last_visited_at
                .insert(thread_id.to_owned(), at);
            self.save_persisted();
        }
        self.master_feed.bump();
        self.sync_dock_badge();
    }

    /// Marks a thread on another connected server unread, optimistically updating local read
    /// state and sending `thread.mark-unread` when the remote server tracks visits.
    pub fn mark_thread_unread_elsewhere(&mut self, server_id: &str, thread_id: &str) -> bool {
        self.close_thread_context_menu();
        let env = super::master_feed::norm_env_id(server_id);
        let can_mark = self
            .other_servers
            .get(&env)
            .and_then(|o| o.thread(thread_id))
            .is_some_and(|t| self.can_mark_unread_in_env(&env, t));
        if !can_mark {
            return false;
        }
        let Some(server) = self.other_servers.get_mut(&env) else {
            return false;
        };
        let tracks_visits = server.tracks_visits();
        let Some(thread) = server.threads.iter_mut().find(|t| t.id == thread_id) else {
            return false;
        };
        let is_side_chat = thread.is_side_chat();
        if tracks_visits {
            if let Some(finished) = super::read_state::result_completed_ms(thread) {
                thread.last_visited_at = Some(
                    crate::protocol::iso8601_utc_from_epoch_ms(finished - 1).into_boxed_str(),
                );
            }
            if let Some(bridge) = &server.bridge {
                let command_id = Uuid::new_v4().to_string();
                let change = ThreadChange::MarkUnread;
                server
                    .sent
                    .insert(command_id.clone(), (thread_id.to_owned(), change.clone()));
                bridge.send(ClientCommand::ChangeThread {
                    command_id,
                    thread_id: thread_id.to_owned(),
                    change,
                });
            }
        } else {
            server.live.thread_completed_unseen.insert(thread_id.to_owned());
            self.persisted.thread_last_visited_at.remove(thread_id);
            self.save_persisted();
        }
        self.revive_dismissed_hub_thread(&env, thread_id);
        self.master_feed.bump();
        self.sync_dock_badge();
        self.set_notice_banner(if is_side_chat {
            "Marked side chat unread"
        } else {
            "Marked thread unread"
        });
        true
    }
}

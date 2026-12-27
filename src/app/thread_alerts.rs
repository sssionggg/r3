#![forbid(unsafe_code)]

//! System notifications for threads that finish or need the user while r3 is in the background.
//!
//! Follows `ThreadNotificationCoordinator` in T3 Code's web app: a thread seen for the first time
//! says nothing, what is asked is announced once, and a run that only answers a line of background
//! output waits a moment, as the next one often follows at once.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{Tx, Waker};
use rune_notify::Permission;

use super::attention::request_name;
use super::sidebar_index::child_asks_among;
use super::{AppState, OtherServer, Reach, WorkspaceTab};
use crate::protocol::{ParsedThreadLink, ThreadShell, parse_iso8601_utc_ms, single_line_title};
use crate::storage::AlertWhen;

/// How long the end of a run that answers background output is held back.
const WAKE_GRACE: Duration = Duration::from_secs(5);
/// macOS may still be putting a banner up when r3 comes to the front. Taking it back then leaves
/// an empty one.
const SHOWN_AT_LEAST: Duration = Duration::from_secs(6);

const THREAD_INFO: &str = "thread";
const SERVER_INFO: &str = "server";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    NeedsYou,
    Finished,
}

/// What a thread has to say right now.
#[derive(Clone, Debug, Default)]
struct Sight {
    /// Names what the user has to look at, so that it is announced once.
    asks: Option<String>,
    /// The run that finished, and when.
    finished: Option<(Option<String>, i64)>,
    /// Its latest run only answers a line of background output.
    wake: bool,
    /// Archived, snoozed, stopped by the user or without a result: finishing is no news.
    quiet: bool,
}

#[derive(Debug, Default)]
struct Seen {
    /// What was asked since the thread last asked nothing.
    asked: HashSet<String>,
    /// The latest finished run that was announced, or that was no news.
    handled: Option<(Option<String>, i64)>,
    /// A finished run that is held back, and until when.
    held: Option<(i64, Instant)>,
}

impl Seen {
    fn is_news(&self, (run, at): &(Option<String>, i64)) -> bool {
        let Some((handled_run, handled_at)) = &self.handled else { return true };
        // The time of a run can move, as r3 stamps it itself until the server does. Rolling back
        // makes an earlier run the latest again.
        (run.is_none() || run != handled_run) && at > handled_at
    }

    fn see(&mut self, first: bool, now: &Sight, at: Instant) -> Option<Why> {
        let fresh = match &now.asks {
            Some(asks) => self.asked.insert(asks.clone()),
            None => {
                self.asked.clear();
                false
            }
        };
        let finished = now.finished.as_ref().filter(|f| self.is_news(f));
        if first || now.quiet {
            self.held = None;
            if let Some(finished) = &now.finished {
                self.handled = Some(finished.clone());
            }
            return (fresh && !first).then_some(Why::NeedsYou);
        }
        if fresh {
            self.held = None;
            return Some(Why::NeedsYou);
        }
        let Some(finished) = finished else {
            self.held = None;
            return None;
        };
        if now.wake {
            if self.held.is_none_or(|(held, _)| held != finished.1) {
                self.held = Some((finished.1, at + WAKE_GRACE));
            }
            return None;
        }
        self.held = None;
        self.handled = Some(finished.clone());
        Some(Why::Finished)
    }
}

/// What came back from the system.
#[derive(Debug)]
pub enum AlertSignal {
    Permission(Permission),
    Pressed { server: Option<String>, thread: String },
}

/// One notification, as it is posted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    pub thread_id: String,
    pub title: String,
    pub body: String,
    pub sound: bool,
}

/// How notifications reach the system and what it says comes back.
struct System {
    said: mpsc::Sender<AlertSignal>,
    heard: mpsc::Receiver<AlertSignal>,
    waker: Waker,
}

#[derive(Default)]
pub struct ThreadAlerts {
    seen: HashMap<String, Seen>,
    /// Threads with a notification that may still be up, and since when.
    shown: HashMap<String, Instant>,
    /// Whether macOS shows them. `None` until it said.
    pub permission: Option<Permission>,
    /// Only the running app talks to the system. Tests and captures don't.
    system: Option<System>,
    #[cfg(test)]
    pub posted: Vec<Alert>,
    #[cfg(test)]
    pub withdrawn: Vec<String>,
}

impl ThreadAlerts {
    /// Starts to talk to the system. Called once, by the app that has a window.
    pub fn connect(&mut self, waker: Waker) {
        let (said, heard) = mpsc::channel();
        let (pressed, wake) = (said.clone(), waker.clone());
        rune_notify::on_click(move |click| {
            let Some(thread) = click.get(THREAD_INFO) else { return };
            let server = click.get(SERVER_INFO).map(str::to_owned);
            let _ = pressed.send(AlertSignal::Pressed { server, thread: thread.to_owned() });
            wake();
        });
        self.system = Some(System { said, heard, waker });
        self.ask_permission_state();
    }

    /// Forgets all threads but these. What is up of the others stays, and still opens.
    pub(super) fn forget_threads_but(&mut self, known: &HashSet<String>) {
        self.seen.retain(|id, _| known.contains(id));
        self.shown.retain(|id, _| known.contains(id));
    }

    fn answer(system: &System) -> impl FnOnce(Permission) + Send + 'static + use<> {
        let (said, waker) = (system.said.clone(), system.waker.clone());
        move |permission| {
            let _ = said.send(AlertSignal::Permission(permission));
            waker();
        }
    }

    pub(super) fn ask_permission_state(&self) {
        if let Some(system) = &self.system {
            rune_notify::permission(Self::answer(system));
        }
    }

    fn request_permission(&self, sound: bool) {
        if let Some(system) = &self.system {
            let options = rune_notify::PermissionOptions::new().sound(sound);
            rune_notify::request_permission_with_options(options, Self::answer(system));
        }
    }

    fn post(&mut self, server: &str, alert: Alert, at: Instant) {
        if self.system.is_some() {
            let note = rune_notify::Notification::new(notification_id(&alert.thread_id), &alert.title)
                .body(&alert.body)
                .sound(alert.sound)
                .info(THREAD_INFO, &alert.thread_id)
                .info(SERVER_INFO, server);
            if !rune_notify::post(&note) {
                return;
            }
            // The first one makes macOS ask the user, and then this is what they said.
            if self.permission != Some(Permission::Allowed) {
                self.ask_permission_state();
            }
        }
        self.shown.insert(alert.thread_id.clone(), at);
        #[cfg(test)]
        self.posted.push(alert);
    }

    fn withdraw(&mut self, thread_id: &str) {
        self.shown.remove(thread_id);
        if self.system.is_some() {
            rune_notify::remove(&[&notification_id(thread_id)]);
        }
        #[cfg(test)]
        self.withdrawn.push(thread_id.to_owned());
    }
}

/// One per thread, so that a later one takes the place of the one before.
fn notification_id(thread_id: &str) -> String {
    format!("thread/{thread_id}")
}

fn thread_name(thread: &ThreadShell) -> String {
    match thread.title.trim() {
        "" => "New thread".to_owned(),
        title => single_line_title(title),
    }
}

/// What `thread` asks of the user itself, as a name for it and in words.
fn asks(thread: &ThreadShell) -> Option<(String, String)> {
    if let Some(request) = &thread.pending_runtime_request {
        let id = match request.request_id.as_str() {
            "" => thread.latest_run_id.as_deref().unwrap_or_default(),
            id => id,
        };
        return Some((format!("request/{id}"), request_name(request.request_kind.as_deref())));
    }
    if thread.waits_on_user_action() {
        let tasks = thread.pending_background_tasks.iter().filter(|t| t.needs_user_action == Some(true));
        let ids: Vec<&str> = tasks.map(|t| t.task_id.as_str()).collect();
        return Some((format!("task/{}", ids.join(",")), request_name(None)));
    }
    if thread.has_unseen_permission_denial() && !thread.is_busy() {
        let run = thread.latest_run_id.as_deref().unwrap_or_default();
        return Some((format!("permission-denied/{run}"), "Action blocked".to_owned()));
    }
    if thread.needs_attention() && !thread.is_busy() {
        let run = thread.latest_run_id.as_deref().unwrap_or_default();
        return Some((format!("failed/{run}"), "Failed".to_owned()));
    }
    None
}

fn sight_of(thread: &ThreadShell, child: Option<&ThreadShell>) -> Sight {
    let child_asks = || {
        let child = child?;
        asks(child).map(|(name, _)| format!("{}/{name}", child.id))
    };
    let asked = asks(thread)
        .filter(|_| thread.is_waiting_on_user() || thread.has_unseen_permission_denial())
        .map(|(name, _)| name);
    let asks = asked
        .or_else(child_asks)
        .or_else(|| asks(thread).map(|(name, _)| name))
        .filter(|_| !thread.is_archived());
    let over = asks.is_none() && !thread.is_working_or_waiting();
    let finished_at = thread.latest_run_completed_at.as_deref().filter(|_| over);
    Sight {
        asks,
        finished: finished_at
            .and_then(parse_iso8601_utc_ms)
            .map(|at| (thread.latest_run_id.as_deref().map(str::to_owned), at)),
        wake: thread.latest_run_background_wake == Some(true),
        quiet: !thread.is_in_inbox()
            || thread.latest_run_quiet == Some(true)
            || thread.latest_run_stop_requested == Some(true)
            || matches!(
                thread.effective_runtime_status(),
                "interrupted" | "cancelled" | "rolled_back"
            ),
    }
}

/// What the listed threads among `threads` have to say, or the one that is asked for.
fn sights_of(threads: &[ThreadShell], one: Option<&str>) -> Vec<(String, Sight)> {
    // A subagent's question shows on the thread it works for.
    let nested = |id: &str| threads.iter().any(|t| t.id == id && t.is_nested_child());
    let one = one.filter(|id| !nested(id));
    let children = child_asks_among(threads);
    threads
        .iter()
        .filter(|t| one.is_none_or(|id| id == t.id))
        .filter(|t| t.is_listed())
        .map(|t| (t.id.clone(), sight_of(t, children.get(t.id.as_str()).copied())))
        .collect()
}

impl AppState {
    /// Looks at what changed in `thread_id`, or in all threads, and tells the user what is news.
    pub(super) fn note_thread_news(&mut self, thread_id: Option<&str>, at: Instant) {
        if !self.connection.is_live() {
            return;
        }
        let mut sights = sights_of(&self.threads, thread_id);
        sights.retain(|(id, _)| !self.draft_threads.contains(id));
        if thread_id.is_none() {
            let mut there = self.thread_ids_elsewhere();
            there.extend(sights.iter().map(|(id, _)| id.clone()));
            self.alerts.seen.retain(|id, _| there.contains(id));
        }
        self.tell_news(sights, at);
    }

    /// The same for the threads of a server that is followed.
    pub(super) fn note_news_elsewhere(&mut self, server: &str, thread_id: Option<&str>, at: Instant) {
        let Some(server) = self.other_servers.get(server) else { return };
        let sights = sights_of(&server.threads, thread_id);
        self.tell_news(sights, at);
    }

    fn tell_news(&mut self, sights: Vec<(String, Sight)>, at: Instant) {
        for (id, sight) in sights {
            let first = !self.alerts.seen.contains_key(&id);
            let why = self.alerts.seen.entry(id.clone()).or_default().see(first, &sight, at);
            if let Some(why) = why {
                self.alert(&id, why, at);
            }
        }
    }

    fn alert(&mut self, thread_id: &str, why: Why, at: Instant) {
        let wanted = match self.persisted.alert_when {
            AlertWhen::Never => false,
            AlertWhen::NeedsYou => why == Why::NeedsYou,
            AlertWhen::Always => true,
        };
        if !wanted || self.any_window_focused() {
            return;
        }
        let Some((server, thread)) = self.thread_anywhere(thread_id) else { return };
        // Read on another device before r3 heard that it was over.
        let unseen = match server {
            Some(server) => self.finished_after_last_visit_elsewhere(server, thread),
            None => self.finished_after_last_visit(thread),
        };
        if why == Why::Finished && unseen == Some(false) {
            return;
        }
        let title = match why {
            Why::Finished => "Finished".to_owned(),
            Why::NeedsYou => {
                let own = asks(thread).filter(|_| thread.is_waiting_on_user());
                let threads = server.map_or(self.threads.as_slice(), |s| s.threads.as_slice());
                let child = || asks(child_asks_among(threads).get(thread_id)?);
                let Some((_, what)) = own.or_else(child).or_else(|| asks(thread)) else { return };
                what
            }
        };
        let projects = server.map_or(self.projects.as_slice(), |s| s.projects.as_slice());
        let project = projects.iter().find(|p| p.id == thread.project_id);
        let project = project.map(|p| single_line_title(&p.title)).filter(|p| !p.trim().is_empty());
        let at_server = server.map(|s| single_line_title(&s.label));
        let body: Vec<String> =
            [Some(thread_name(thread)), project, at_server].into_iter().flatten().collect();
        let body = body.join(" · ");
        let sound = self.persisted.alert_sound;
        let server = server.map_or(&self.environment.environment_id, |s| &s.id).clone();
        let alert = Alert { thread_id: thread_id.to_owned(), title, body, sound };
        self.alerts.post(&server, alert, at);
    }

    /// A thread, and its server when that isn't the open one.
    fn thread_anywhere(&self, id: &str) -> Option<(Option<&OtherServer>, &ThreadShell)> {
        let here = self.thread_by_id(id).map(|t| (None, t));
        here.or_else(|| self.other_servers.find_thread(id).map(|(server, t)| (Some(server), t)))
    }

    /// Whether the notification of a thread still says something the user doesn't know.
    fn is_still_news(&self, thread_id: &str) -> bool {
        if let Some((Some(server), thread)) = self.thread_anywhere(thread_id) {
            return thread.needs_attention()
                || self.is_unseen_elsewhere(server, thread)
                || child_asks_among(&server.threads).contains_key(thread_id);
        }
        self.thread_by_id(thread_id).is_some_and(|t| t.needs_attention())
            || self.thread_completed_unseen.contains(thread_id)
            || self.child_ask_for(thread_id).is_some()
    }

    /// Does what the system says, announces what was held back, and takes back what is old.
    pub fn poll_thread_alerts(&mut self, at: Instant, tx: &mut Tx) -> bool {
        let mut dirty = false;
        while let Some(signal) = self.alerts.system.as_ref().and_then(|s| s.heard.try_recv().ok()) {
            self.alert_signal(signal, tx);
            dirty = true;
        }
        let mut next: Option<Instant> = None;
        let mut wait_until = |when: Instant| next = Some(next.map_or(when, |n| n.min(when)));

        let mut due = Vec::new();
        for (id, seen) in &mut self.alerts.seen {
            match seen.held {
                Some((_, until)) if at >= until => due.push(id.clone()),
                Some((_, until)) => wait_until(until),
                None => {}
            }
        }
        for id in due {
            let live = match self.thread_anywhere(&id) {
                Some((Some(server), _)) => server.reach == Reach::Live,
                _ => self.connection.is_live(),
            };
            let Some(seen) = self.alerts.seen.get_mut(&id) else { continue };
            let Some((finished_at, _)) = seen.held.take() else { continue };
            if !live {
                // It is looked at again once the server is back.
                continue;
            }
            let run = self
                .thread_anywhere(&id)
                .and_then(|(_, t)| t.latest_run_id.as_deref().map(str::to_owned));
            if let Some(seen) = self.alerts.seen.get_mut(&id) {
                seen.handled = Some((run, finished_at));
            }
            self.alert(&id, Why::Finished, at);
        }

        let mut old = Vec::new();
        for (id, since) in &self.alerts.shown {
            if self.is_still_news(id) {
                continue;
            }
            match *since + SHOWN_AT_LEAST {
                until if at >= until => old.push(id.clone()),
                until => wait_until(until),
            }
        }
        for id in old {
            self.alerts.withdraw(&id);
        }
        if let Some(next) = next {
            tx.wake_after(next.saturating_duration_since(at));
        }
        dirty
    }

    pub(super) fn alert_signal(&mut self, signal: AlertSignal, tx: &mut Tx) {
        match signal {
            AlertSignal::Permission(permission) => self.alerts.permission = Some(permission),
            AlertSignal::Pressed { server, thread } => {
                // It is in a window of its own already.
                if self.popout_threads.get(&thread).is_some_and(|w| !w.is_closed()) {
                    self.pop_out_thread(&thread, tx);
                    return;
                }
                if self.alerts.system.is_some() {
                    rune_notify::bring_to_front();
                }
                tx.focus_window("main");
                self.close_modals();
                if !self.on_threads_page() {
                    self.switch_tab(WorkspaceTab::Chat);
                }
                let link = ParsedThreadLink { environment_id: server, thread_id: thread, hosted: true };
                self.open_thread_link(link, false);
                self.apply_pending_layout_effects(tx);
            }
        }
    }

    pub fn set_alert_when(&mut self, when: AlertWhen) {
        if self.persisted.alert_when == when {
            return;
        }
        self.persisted.alert_when = when;
        self.save_persisted();
        if when != AlertWhen::Never {
            self.alerts.request_permission(self.persisted.alert_sound);
        }
    }

    pub fn toggle_alert_sound(&mut self) {
        self.persisted.alert_sound = !self.persisted.alert_sound;
        self.save_persisted();
        if self.persisted.alert_sound {
            self.alerts.request_permission(true);
        }
    }

    pub fn open_alert_settings(&mut self) {
        if self.alerts.system.is_none() {
            return;
        }
        if let Err(err) = rune_notify::open_settings() {
            self.set_error_banner(format!("Couldn't open System Settings: {err}"));
        }
    }
}

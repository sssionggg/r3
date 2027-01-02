#![forbid(unsafe_code)]

//! System notifications for threads that finish or need the user while r3 is in the background.
//!
//! Shares the unified transition detector in [`super::work_news`] with the Master Control Center
//! stream (`master_feed`) so desktop notifications and Master cards can never disagree.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{Tx, Waker};
use rune_notify::Permission;

use super::sidebar_index::child_asks_among;
use super::work_news::{EnvThreadKey, Why, asks, sights_of};
use super::{AppState, OtherServer, Reach, WorkspaceTab};
use crate::protocol::{
    ParsedThreadLink, ThreadShell, is_unsafe_display_char, redact_sensitive_text, single_line_title,
    truncate_title_seed,
};
use crate::storage::AlertWhen;

/// macOS may still be putting a banner up when r3 comes to the front. Taking it back then leaves
/// an empty one.
const SHOWN_AT_LEAST: Duration = Duration::from_secs(6);

const THREAD_INFO: &str = "thread";
const SERVER_INFO: &str = "server";

fn hub_alert_text(raw: &str, limit: usize) -> String {
    let visible: String = raw
        .chars()
        .filter(|&c| c.is_whitespace() || !is_unsafe_display_char(c))
        .collect();
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_title_seed(&redact_sensitive_text(&line), limit)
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

impl AppState {
    /// Looks at what changed in `thread_id`, or in all threads, and feeds both the Master stream
    /// and system notifications.
    pub(super) fn note_thread_news(&mut self, thread_id: Option<&str>, at: Instant) {
        if !self.connection.is_live() {
            return;
        }
        let env_id = self.environment.environment_id.clone();
        let mut sights = sights_of(&self.threads, thread_id);
        sights.retain(|(id, _)| !self.draft_threads.contains(id));
        if thread_id.is_none() {
            let live_ids: HashSet<String> = sights.iter().map(|(id, _)| id.clone()).collect();
            self.work_news.retain_env_threads(&env_id, &live_ids);
        }
        self.tell_news(&env_id, sights, at);
    }

    /// The same for the threads of a server that is followed.
    pub(super) fn note_news_elsewhere(&mut self, server: &str, thread_id: Option<&str>, at: Instant) {
        let Some(other) = self.other_servers.get(server) else { return };
        let env_id = other.id.clone();
        let sights = sights_of(&other.threads, thread_id);
        if thread_id.is_none() {
            let live_ids: HashSet<String> = sights.iter().map(|(id, _)| id.clone()).collect();
            self.work_news.retain_env_threads(&env_id, &live_ids);
        }
        self.tell_news(&env_id, sights, at);
    }

    fn tell_news(
        &mut self,
        env_id: &str,
        sights: Vec<(String, super::work_news::Sight)>,
        at: Instant,
    ) {
        let fired = self.work_news.observe(env_id, sights, at);
        for (key, why) in fired {
            // Feed the Master live stream unconditionally (before OS focus / alert prefs).
            self.record_master_work_news(&key, why);
            self.alert(&key, why, at);
        }
    }

    fn alert(&mut self, key: &EnvThreadKey, why: Why, at: Instant) {
        let alert_why = match why {
            Why::NeedsYou => Why::NeedsYou,
            Why::Finished | Why::PlanReady => Why::Finished,
        };
        let wanted = match self.persisted.alert_when {
            AlertWhen::Never => false,
            AlertWhen::NeedsYou => alert_why == Why::NeedsYou,
            AlertWhen::Always => true,
        };
        if !wanted || self.any_window_focused() {
            return;
        }
        let Some((server, thread)) = self.thread_in_env_with_server(&key.env_id, &key.thread_id)
        else {
            return;
        };
        // Read on another device before r3 heard that it was over.
        let unseen = match server {
            Some(server) => self.finished_after_last_visit_elsewhere(server, thread),
            None => self.finished_after_last_visit(thread),
        };
        if alert_why == Why::Finished && unseen == Some(false) {
            return;
        }
        // Hub-feeder automations emit their own `Hub · ...` alerts for `decide` cards; don't
        // spam generic "Finished" banners on quiet polls or webhook runs.
        if why == Why::Finished && self.is_hub_feeder_automation_thread(&key.env_id, thread) {
            return;
        }
        let title = match why {
            Why::Finished => "Finished".to_owned(),
            Why::PlanReady => "Plan ready".to_owned(),
            Why::NeedsYou => {
                let own = asks(thread).filter(|_| thread.is_waiting_on_user());
                let threads = server.map_or(self.threads.as_slice(), |s| s.threads.as_slice());
                let child = || asks(child_asks_among(threads).get(key.thread_id.as_str())?);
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
        let server_id = server.map_or(&self.environment.environment_id, |s| &s.id).clone();
        let alert = Alert {
            thread_id: key.thread_id.clone(),
            title,
            body,
            sound,
        };
        self.alerts.post(&server_id, alert, at);
    }

    /// Posts a macOS desktop notification for an incoming `Decide`-level custom Hub event when
    /// notifications are enabled and r3 is unfocused.
    pub(super) fn alert_custom_hub_event(&mut self, ev: &crate::hub_events::HubCustomEvent) {
        if self.persisted.alert_when == AlertWhen::Never || self.any_window_focused() {
            return;
        }
        let label = ev
            .badge
            .as_deref()
            .filter(|b| !b.is_empty())
            .or((!ev.source.is_empty()).then_some(ev.source.as_str()))
            .unwrap_or("Event");
        let alert = Alert {
            thread_id: format!("__hub_event__:{}", ev.id),
            title: format!("Hub · {}", hub_alert_text(label, 32)),
            body: hub_alert_text(&ev.title, 72),
            sound: self.persisted.alert_sound,
        };
        let server_id = ev
            .env_id
            .clone()
            .unwrap_or_else(|| self.environment.environment_id.clone());
        self.alerts.post(&server_id, alert, Instant::now());
    }

    fn thread_in_env_with_server(
        &self,
        env_id: &str,
        thread_id: &str,
    ) -> Option<(Option<&OtherServer>, &ThreadShell)> {
        if super::master_feed::norm_env_id(&self.environment.environment_id)
            == super::master_feed::norm_env_id(env_id)
        {
            self.thread_by_id(thread_id).map(|t| (None, t))
        } else {
            self.other_servers
                .get(env_id)
                .and_then(|s| s.thread(thread_id).map(|t| (Some(s), t)))
                .or_else(|| self.thread_anywhere(thread_id))
        }
    }

    /// A thread, and its server when that isn't the open one.
    fn thread_anywhere(&self, id: &str) -> Option<(Option<&OtherServer>, &ThreadShell)> {
        let here = self.thread_by_id(id).map(|t| (None, t));
        here.or_else(|| self.other_servers.find_thread(id).map(|(server, t)| (Some(server), t)))
    }

    /// Whether the notification of a thread still says something the user doesn't know.
    fn is_still_news(&self, thread_id: &str) -> bool {
        if let Some(ev_id) = thread_id.strip_prefix("__hub_event__:") {
            return self
                .master_feed
                .custom_events
                .iter()
                .any(|e| e.id == ev_id && e.is_active() && !e.is_receipt() && !e.read);
        }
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
        let (due, mut next) = self.work_news.take_due_held(at);
        let mut wait_until = |when: Instant| next = Some(next.map_or(when, |n| n.min(when)));

        for (key, finished_at) in due {
            let live = match self.thread_in_env_with_server(&key.env_id, &key.thread_id) {
                Some((Some(server), _)) => server.reach == Reach::Live,
                _ => self.connection.is_live(),
            };
            if !live {
                // It is looked at again once the server is back.
                continue;
            }
            let run = self
                .thread_in_env(&key.env_id, &key.thread_id)
                .and_then(|t| t.latest_run_id.as_deref().map(str::to_owned));
            self.work_news.mark_handled(&key, run, finished_at);
            self.record_master_work_news(&key, Why::Finished);
            self.alert(&key, Why::Finished, at);
            dirty = true;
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
                if thread.starts_with("__hub_event__:") {
                    if self.alerts.system.is_some() {
                        rune_notify::bring_to_front();
                    }
                    tx.focus_window("main");
                    self.close_modals();
                    self.open_master_home(tx);
                    return;
                }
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

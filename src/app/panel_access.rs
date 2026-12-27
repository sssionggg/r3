#![forbid(unsafe_code)]

//! What panels ask r3 to do, and whether the user lets them: acting on threads and pull requests,
//! and reaching websites.
//!
//! r3 does here only what the user could do by hand, through the same functions as its own
//! buttons. What agents ask the user (approvals, questions, secrets) isn't among it.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use rune::Tx;
use rune_psychoscript::Completer;

use super::{AppState, Words};
use crate::client::ComposerKind;
use crate::custom::net::{
    Allowed, Answer, Asker, Job, Net, Request, Whereabouts, site_in, whereabouts_of,
};
use crate::custom::permission::{
    Action, Permissions, PrAction, ThreadAction, can_be_kept, fingerprint, is_fetch_site,
    open_permission, site_name,
};
use crate::protocol::PullRequestEntry;
use crate::ui::custom::panels::{Waiter, Want};

/// Synthetic origin key for keyboard shortcuts that open URLs (cannot collide with panel IDs,
/// which are restricted to ASCII alphanumerics, `-`, and `_`).
pub const SHORTCUT_ORIGIN: &str = "(shortcut)";

/// How many answers one panel can be waiting for.
const MAX_ASKS: usize = 100;
/// Maximum distinct pending fetch requests queued under a single site prompt.
const MAX_SITE_WAITING_REQUESTS: usize = 32;
/// Maximum coalesced waiters queued for one identical pending fetch request.
const MAX_WAITERS_PER_REQUEST: usize = 32;
/// A question takes no answer right after it appears, or changes: a press meant for what was
/// there before would land on it.
const SETTLES_IN: Duration = Duration::from_millis(400);
/// How long it may take to find out whether a pull request can be merged.
const PR_WAIT: Duration = Duration::from_secs(30);

/// What a panel waits for the user to allow.
pub enum Asked {
    Act {
        action: Action,
        /// The pull request it is about.
        pr: Option<String>,
        done: Completer,
    },
    /// The same request made again while the first waits is made once.
    Site { site: String, waiting: Vec<(Request, Vec<Waiter>)> },
    /// Show a page in the browser. Its address can tell the site as much as a request does.
    Open { site: String, url: String },
}

pub struct Ask {
    id: u64,
    pub panel: String,
    /// The fingerprint of the code that asks.
    code: String,
    pub what: Asked,
    /// Whether the user is asked now. Otherwise there is only a mark on the panel.
    open: bool,
}

impl Ask {
    /// The kind of action, fetch origin (`https://...`), or browser-open key (`open:https://...`).
    pub fn permission(&self) -> Cow<'_, str> {
        match &self.what {
            Asked::Act { action, .. } => Cow::Borrowed(action.kind()),
            Asked::Site { site, .. } => Cow::Borrowed(site.as_str()),
            Asked::Open { site, .. } => Cow::Owned(open_permission(site)),
        }
    }

    fn goes_with(&self, other: &Ask) -> bool {
        self.id == other.id
            || self.panel == other.panel
                && matches!(
                    (&self.what, &other.what),
                    (Asked::Act { action: a, .. }, Asked::Act { action: b, .. }) if a.goes_with(b)
                )
    }

    fn is_live(&self) -> bool {
        match &self.what {
            Asked::Act { done, .. } => done.is_live(),
            Asked::Site { waiting, .. } => waiting.iter().any(|(_, waiters)| waiters.waits()),
            Asked::Open { .. } => true,
        }
    }

    fn refuse(self) {
        match self.what {
            Asked::Act { done, .. } => done.complete(false),
            Asked::Site { site, waiting } => {
                for (_, waiters) in waiting {
                    Box::new(waiters).answer(Err(not_allowed(&site)));
                }
            }
            Asked::Open { .. } => {}
        }
    }
}

fn not_allowed(site: &str) -> String {
    format!("the user doesn't let this panel connect to {}", site_name(site))
}

impl Asker for Vec<Waiter> {
    fn waits(&self) -> bool {
        self.iter().any(Asker::waits)
    }

    fn answer(self: Box<Self>, answer: Result<Answer, String>) {
        for waiter in *self {
            Box::new(waiter).answer(answer.clone());
        }
    }
}

/// Cancels queued panel network jobs if permissions are revoked or panel code changes before the
/// worker thread starts executing them.
struct AuthorizedAsker {
    inner: Vec<Waiter>,
    rev: Arc<AtomicU64>,
    expected: u64,
}

impl Asker for AuthorizedAsker {
    fn waits(&self) -> bool {
        self.rev.load(Ordering::Acquire) == self.expected && self.inner.waits()
    }

    fn answer(self: Box<Self>, answer: Result<Answer, String>) {
        let out = if self.rev.load(Ordering::Acquire) == self.expected {
            answer
        } else {
            Err("permission changed before the request started".to_owned())
        };
        Box::new(self.inner).answer(out);
    }
}

/// A merge or an approval the user allowed. It can wait for a while before it is done.
struct PrJob {
    panel: String,
    /// The fingerprint of the code that asked.
    code: String,
    /// Environment ID where this PR action was authorized; never runs under a different host.
    environment_id: String,
    /// Whether the user said yes to this very one, rather than to all of its kind.
    answered: bool,
    key: String,
    what: PrAction,
    done: Completer,
    since: Instant,
    /// Whether the server was asked for it. Before that, r3 finds out whether it can be done.
    sent: bool,
}

/// Whether a pull request can be merged or approved.
#[derive(Debug, PartialEq, Eq)]
pub enum PrReady {
    Checking,
    No(String),
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    No,
    Once,
    Always,
}

/// A standing answer, for the list in Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Always,
    UntilQuit,
    Refused,
}

/// What was asked and answered since r3 started. The answers that last are in
/// `PersistedState::panel_permissions`.
#[derive(Default)]
pub struct PanelAccess {
    asks: Vec<Ask>,
    next_id: u64,
    /// Whether the user is asked to give all panels full access.
    pub confirms_full_access: bool,
    /// What panels may do until r3 quits, and may not.
    for_now: Permissions,
    refused: Permissions,
    /// Which look (`Custom::looks`) the answers were last held against.
    followed: u64,
    /// The addresses to show in the browser.
    to_open: Vec<String>,
    net: Net,
    /// Monotonically incremented whenever panel permissions are revoked or code changes so queued
    /// background network jobs re-check authorization before running.
    net_rev: Arc<AtomicU64>,
    prs: Vec<PrJob>,
    /// What the dialog shows, and since when.
    shown: Option<(Vec<u64>, Instant)>,
}

impl PanelAccess {
    /// What the dialog is about: one thing, or the same for several threads.
    pub fn question(&self) -> Vec<&Ask> {
        match self.asks.iter().find(|ask| ask.open) {
            Some(first) => {
                self.asks.iter().filter(|ask| ask.open && ask.goes_with(first)).collect()
            }
            None => Vec::new(),
        }
    }

    /// How many questions come after the one the dialog shows.
    pub fn more(&self) -> usize {
        self.asks.iter().filter(|ask| ask.open).count() - self.question().len()
    }

    pub fn is_asking(&self) -> bool {
        self.confirms_full_access || self.asks.iter().any(|ask| ask.open)
    }

    fn note_shown(&mut self) {
        let mut ids: Vec<u64> = self.question().iter().map(|ask| ask.id).collect();
        if self.confirms_full_access {
            ids.insert(0, u64::MAX);
        }
        if ids.is_empty() {
            self.shown = None;
        } else if self.shown.as_ref().is_none_or(|(before, _)| *before != ids) {
            self.shown = Some((ids, Instant::now()));
        }
    }

    fn takes_an_answer(&self) -> bool {
        self.shown.as_ref().is_some_and(|(_, since)| since.elapsed() >= SETTLES_IN)
    }

    pub(super) fn reset_server_jobs(&mut self) {
        for job in self.prs.drain(..) {
            job.done.complete(false);
        }
    }

    /// Has the dialog act as if it had appeared `ago`.
    #[cfg(test)]
    pub fn appeared(&mut self, ago: Duration) {
        if let Some((_, since)) = &mut self.shown {
            *since = Instant::now().checked_sub(ago).expect("the computer runs for longer than that");
        }
    }
}

impl AppState {
    /// Does what the panel `panel` asked for, or asks the user first.
    pub fn take_panel_wants(&mut self, panel: &str, wants: Vec<Want>, mut tx: Option<&mut Tx>) {
        for want in wants {
            match want {
                Want::Do(command) => self.run_ui_command(command, tx.as_deref_mut()),
                Want::Open(url) => self.panel_opens(panel, url),
                Want::Act(action, done) => self.panel_acts(panel, action, done, tx.as_deref_mut()),
                Want::Fetch { request, waiter, expected } => {
                    self.panel_fetches(panel, request, waiter, expected);
                }
            }
        }
        self.panel_access.note_shown();
    }

    /// The fingerprint of the code the panel `panel` runs, while it does.
    fn panel_code(&self, panel: &str) -> Option<&str> {
        if panel == SHORTCUT_ORIGIN {
            return (!self.custom.shortcuts_fingerprint.is_empty())
                .then_some(self.custom.shortcuts_fingerprint.as_str());
        }
        self.custom.panels.get(panel).map(|live| live.code())
    }

    /// Prompts for confirmation before a custom keyboard shortcut opens a URL in the browser.
    pub(super) fn shortcut_opens(&mut self, url: String) {
        self.panel_opens(SHORTCUT_ORIGIN, url);
        self.panel_access.note_shown();
    }

    /// Invalidates queued panel network jobs (called on revocation, code change, or server switch).
    pub(super) fn bump_panel_net_rev(&self) {
        self.panel_access.net_rev.fetch_add(1, Ordering::Release);
    }

    /// Whether the panel may do `what` without the user being asked. An answer is for the code it
    /// was given for.
    fn panel_may(&self, panel: &str, what: &str) -> bool {
        self.panel_code(panel).is_some_and(|code| {
            self.persisted.panel_permissions.allow(panel, code, what)
                || self.panel_access.for_now.allow(panel, code, what)
        })
    }

    /// Shows `url` in the browser. The page of a pull request on the list needs no question: it is
    /// r3's own link, with nothing of the panel's in it.
    fn panel_opens(&mut self, panel: &str, url: String) {
        let Some(site) = site_in(&url) else { return };
        if self.pull_requests.iter().any(|p| p.url == url) {
            self.panel_access.to_open.push(url);
        } else {
            self.ask_or_grant(panel, Asked::Open { site, url }, true, None);
        }
    }

    /// Opens what panels were let through to, now that there is a window to do it from.
    pub(super) fn open_for_panels(&mut self, tx: &mut Tx) -> bool {
        let urls = std::mem::take(&mut self.panel_access.to_open);
        for url in &urls {
            if let Err(why) = tx.open_url(url) {
                self.set_error_banner(format!("Couldn’t open {url}: {why}"));
            }
        }
        !urls.is_empty()
    }

    fn panel_acts(&mut self, panel: &str, action: Action, done: Completer, tx: Option<&mut Tx>) {
        let pr = match self.check_panel_action(&action) {
            Ok(entry) => entry,
            Err(why) => return done.reject(why),
        };
        if !self.panels_can_act() {
            return done.complete(false);
        }
        if let Some(entry) = &pr {
            self.recheck_pull_request_entry(entry);
        }
        let ask = Asked::Act { action, pr: pr.map(|entry| entry.key()), done };
        self.ask_or_grant(panel, ask, true, tx);
    }

    /// Whether the server takes changes now. Tells the user when not.
    fn panels_can_act(&mut self) -> bool {
        let can = self.can("orchestration:operate");
        if !can {
            self.set_error_banner(if self.connection.is_live() {
                "This session is read-only, so a panel can’t change anything either."
            } else {
                "A panel can’t do that without a connection to a server."
            });
        }
        can
    }

    /// Whether what `action` is about exists. Returns the pull request, if it is about one.
    fn check_panel_action(&self, action: &Action) -> Result<Option<PullRequestEntry>, String> {
        match action {
            Action::Thread { id, what } => {
                if self.thread_by_id(id).is_none() {
                    return Err(format!("there is no thread with the id \"{id}\""));
                }
                if matches!(what, ThreadAction::Send(_) | ThreadAction::Stop)
                    && self.draft_threads.contains(id)
                {
                    return Err("this thread hasn't started; startThread starts one".to_owned());
                }
                Ok(None)
            }
            Action::Start { project, .. } => match (self.draft_project(project.as_deref()), project) {
                (Some(_), _) => Ok(None),
                (None, Some(id)) => Err(format!("there is no project with the id \"{id}\"")),
                (None, None) => Err("there is no project to start a thread in".to_owned()),
            },
            Action::PullRequest { url, .. } => self
                .pull_requests
                .iter()
                .find(|p| !p.url.is_empty() && p.url == *url)
                .map(|p| Some(p.clone()))
                .ok_or_else(|| format!("pullRequests() has none with the url \"{url}\"")),
        }
    }

    fn panel_fetches(&mut self, panel: &str, request: Request, waiter: Waiter, expected: bool) {
        let site = request.site();
        let refused = self
            .panel_code(panel)
            .is_some_and(|code| self.panel_access.refused.allow(panel, code, &site));
        if refused && !self.panel_may(panel, &site) {
            return Box::new(waiter).answer(Err(not_allowed(&site)));
        }
        let same = self.panel_access.asks.iter_mut().find_map(|ask| match &mut ask.what {
            Asked::Site { site: other, waiting } if ask.panel == panel && *other == site => {
                Some((waiting, &mut ask.open))
            }
            _ => None,
        });
        if let Some((waiting, open)) = same {
            let news = expected && !*open;
            *open |= expected;
            if let Some((_, waiters)) = waiting.iter_mut().find(|(other, _)| *other == request) {
                if waiters.len() < MAX_WAITERS_PER_REQUEST {
                    waiters.push(waiter);
                } else {
                    Box::new(waiter)
                        .answer(Err("too many queued requests for this site".to_owned()));
                    return;
                }
            } else if waiting.len() < MAX_SITE_WAITING_REQUESTS {
                waiting.push((request, vec![waiter]));
            } else {
                Box::new(waiter).answer(Err("too many queued requests for this site".to_owned()));
                return;
            }
            if news {
                self.make_way_for_question();
            }
            return;
        }
        let ask = Asked::Site { site, waiting: vec![(request, vec![waiter])] };
        self.ask_or_grant(panel, ask, expected, None);
    }

    fn ask_or_grant(&mut self, panel: &str, what: Asked, open: bool, tx: Option<&mut Tx>) {
        let code = self.panel_code(panel).unwrap_or_default().to_owned();
        let access = &mut self.panel_access;
        access.next_id += 1;
        let ask = Ask { id: access.next_id, panel: panel.to_owned(), code, what, open };
        if self.panel_may(panel, ask.permission().as_ref()) {
            self.grant(ask, false, tx);
        } else if self.panel_access.asks.iter().filter(|a| a.panel == panel).count() >= MAX_ASKS {
            eprintln!("[r3] the panel {panel} asks for too much at once");
            ask.refuse();
        } else {
            self.panel_access.asks.push(ask);
            if open {
                self.make_way_for_question();
            }
        }
    }

    /// Takes the keyboard from whatever has it, and closes what would be over the dialog.
    fn make_way_for_question(&mut self) {
        self.close_thread_context_menu();
        self.clear_active_tooltip();
        self.custom.picking = false;
        self.custom.picked = None;
        self.composer.focused = false;
        self.pending_focus_composer = false;
        for edit in self.custom.inputs.values_mut() {
            edit.focused = false;
        }
    }

    /// Does what the user allowed: this very thing when `answered`, or all of its kind.
    fn grant(&mut self, ask: Ask, answered: bool, tx: Option<&mut Tx>) {
        let Ask { panel, code, what, .. } = ask;
        match what {
            Asked::Open { url, .. } => self.panel_access.to_open.push(url),
            Asked::Site { waiting, .. } => {
                let permissions = &self.persisted.panel_permissions;
                let own = |answers: &Permissions| {
                    let kept = answers.always.get(&panel).into_iter().flatten();
                    let kept = kept
                        .filter(|what| is_fetch_site(what) && answers.allow(&panel, &code, what));
                    kept.cloned().collect::<Vec<String>>()
                };
                let sites = own(permissions).into_iter().chain(own(&self.panel_access.for_now));
                let allowed =
                    Allowed { everything: permissions.full_access, sites: sites.collect() };
                let rev = Arc::clone(&self.panel_access.net_rev);
                let expected = rev.load(Ordering::Acquire);
                for (request, waiters) in waiting {
                    let asker = Box::new(AuthorizedAsker {
                        inner: waiters,
                        rev: Arc::clone(&rev),
                        expected,
                    });
                    self.panel_access.net.send(Job { request, allowed: allowed.clone(), asker });
                }
            }
            // The connection can be lost while the question is there.
            Asked::Act { done, .. } if !self.panels_can_act() => done.complete(false),
            Asked::Act { action: Action::PullRequest { what, .. }, pr, done } => {
                let key = pr.unwrap_or_default();
                let since = Instant::now();
                let environment_id = self.environment.environment_id.clone();
                let job = PrJob {
                    panel,
                    code,
                    environment_id,
                    answered,
                    key,
                    what,
                    done,
                    since,
                    sent: false,
                };
                self.panel_access.prs.push(job);
                self.schedule_banner_wake(PR_WAIT);
                self.run_panel_prs();
            }
            Asked::Act { action, done, .. } => {
                let did = self.act_for_panel(action);
                if let Err(why) = &did {
                    self.set_error_banner(why.clone());
                }
                done.complete(did.is_ok());
            }
        }
        if let Some(tx) = tx {
            self.apply_pending_layout_effects(tx);
        }
    }

    fn act_for_panel(&mut self, action: Action) -> Result<(), String> {
        let (id, what) = match action {
            Action::Thread { id, what } => (id, what),
            Action::Start { project, text } => {
                let project = self
                    .draft_project(project.as_deref())
                    .cloned()
                    .ok_or("The project for the new thread is gone.")?;
                let model = self.preferred_new_thread_model(&project);
                let access = self.new_thread_runtime_mode.clone();
                let worktree = self.new_thread_worktree && !self.is_project_scratch(&project);
                let title = String::new();
                return self
                    .create_or_launch_thread(
                        project,
                        title,
                        model,
                        access,
                        worktree,
                        None,
                        Some(Words::Panel(text)),
                        None,
                        None,
                    )
                    .map(|_| ())
                    .ok_or_else(|| "The thread couldn’t be started.".to_owned());
            }
            Action::PullRequest { .. } => return Err("That takes a pull request.".to_owned()),
        };
        let thread = self.thread_by_id(&id).ok_or("The thread is gone.")?;
        let title = crate::protocol::single_line_title(&thread.title);
        match what {
            ThreadAction::Send(text) => {
                self.send_text_to_thread(&id, Words::Panel(text), ComposerKind::Main);
            }
            ThreadAction::Stop => self.stop_thread_by_id(&id),
            ThreadAction::Settle(on) if !self.can_settle_thread(thread) => {
                let what = if on { "settled" } else { "moved back" };
                return Err(format!("“{title}” is archived, so it can’t be {what}."));
            }
            ThreadAction::Settle(on) => {
                if thread.is_settled() != on {
                    self.set_thread_settled(&id, on);
                }
            }
            ThreadAction::Pin(on) => {
                if thread.is_pinned() != on {
                    self.toggle_pin_thread_by_id(&id);
                }
            }
            ThreadAction::Snooze(Some(_)) if !self.can_snooze_thread(thread) => {
                return Err(match Self::snooze_blocked_reason(thread) {
                    Some(why) => why.to_owned(),
                    None => format!("“{title}” is settled or archived, so it can’t be snoozed."),
                });
            }
            ThreadAction::Snooze(Some(until)) => self.snooze_thread_preset(&id, &until),
            ThreadAction::Snooze(None) => self.unsnooze_thread(&id),
            ThreadAction::Archive => {
                if !thread.is_archived() {
                    self.toggle_archive_thread_by_id(&id);
                }
            }
            ThreadAction::Delete => self.delete_thread_by_id(&id),
        }
        Ok(())
    }

    /// Whether the pull request `key` can be merged or approved, going by what its host said last.
    pub fn pr_ready(&self, key: &str, what: PrAction) -> PrReady {
        let no = |why: &str| PrReady::No(why.to_owned());
        let Some((view, gate)) = self.pr_view(key).zip(self.pr_gate(key)) else {
            return no("r3 doesn’t have it any more");
        };
        if view.loading || view.action_busy.is_some() {
            return PrReady::Checking;
        }
        if let Some(why) = &view.error {
            return PrReady::No(why.trim_end_matches('.').to_owned());
        }
        let live = self.connection.is_live();
        let state = match (&view.detail, live) {
            (Some(detail), _) => Some(&detail.state),
            (None, true) => return no("it couldn’t be loaded"),
            (None, false) => view.fallback_state.as_ref(),
        };
        if let Some(state) = state.filter(|state| !state.eq_ignore_ascii_case("open")) {
            return PrReady::No(format!("it is already {}", state.to_lowercase()));
        }
        if what == PrAction::Approve {
            return if gate.approved {
                no("it is already approved")
            } else if gate.can_approve {
                PrReady::Yes
            } else {
                no("you can’t approve it")
            };
        }
        if gate.is_draft {
            return no("it is still a draft");
        }
        if gate.conflicting {
            return no("it has conflicts");
        }
        if let Some(pending) = gate.merge_pending {
            return PrReady::No(format!("its merge is under way already ({})", pending.to_lowercase()));
        }
        if !gate.merge_ready() || view.is_auto_merge_armed() {
            return no("you can’t merge it");
        }
        match view.stack_merge_payload(live) {
            Ok(_) => PrReady::Yes,
            Err(_) if view.stack_requested && !view.stack_loaded => PrReady::Checking,
            Err(why) => PrReady::No(why),
        }
    }

    /// Gets on with the merges and approvals the user allowed.
    fn run_panel_prs(&mut self) -> bool {
        let jobs = std::mem::take(&mut self.panel_access.prs);
        let before = jobs.len();
        for mut job in jobs {
            let verb = match job.what {
                PrAction::Merge => "merged",
                PrAction::Approve => "approved",
            };
            // The user may have thought better of it, or of the panel, since they allowed it.
            let kind = match job.what {
                PrAction::Merge => "merge-pull-requests",
                PrAction::Approve => "approve-pull-requests",
            };
            let same_env = self.environment.environment_id == job.environment_id;
            let same = self.panel_code(&job.panel) == Some(job.code.as_str());
            let may = same && (job.answered || self.panel_may(&job.panel, kind));
            let why = match self.pr_ready(&job.key, job.what) {
                _ if !same_env => {
                    "the active environment changed before the pull request action ran".to_owned()
                }
                _ if job.sent => {
                    self.panel_access.prs.push(job);
                    continue;
                }
                _ if !may => "the panel that asked for it may not do that any more".to_owned(),
                PrReady::Checking if job.since.elapsed() < PR_WAIT => {
                    self.panel_access.prs.push(job);
                    continue;
                }
                PrReady::Checking => "its host didn’t say in time whether it can be".to_owned(),
                PrReady::No(why) => why,
                PrReady::Yes => {
                    match job.what {
                        PrAction::Merge => self.run_pr_merge(&job.key, "merge"),
                        PrAction::Approve => self.approve_pr(&job.key),
                    }
                    if !self.connection.is_live() {
                        job.done.complete(true);
                        continue;
                    }
                    if self.pr_view(&job.key).is_some_and(|view| view.action_busy.is_some()) {
                        job.sent = true;
                        self.panel_access.prs.push(job);
                        continue;
                    }
                    "the server wasn’t asked".to_owned()
                }
            };
            self.set_error_banner(format!("{} wasn’t {verb}: {why}.", job.key));
            job.done.complete(false);
        }
        self.panel_access.prs.len() != before
    }

    /// Tells the panel that asked for it how the merge or approval of `key` went.
    pub(super) fn note_pr_action_ended(&mut self, key: &str, worked: bool) {
        let (ended, rest) = std::mem::take(&mut self.panel_access.prs)
            .into_iter()
            .partition(|job| job.sent && job.key == key);
        self.panel_access.prs = rest;
        for job in ended {
            job.done.complete(worked);
        }
    }

    /// The user's answer to the open question, unless the question only just appeared.
    pub fn answer_panel(&mut self, reply: Reply, tx: &mut Tx) {
        if self.panel_access.takes_an_answer() {
            self.settle_panel_question(reply, Some(tx));
        }
    }

    /// Says no, which closing the dialog does too.
    pub fn refuse_panel(&mut self) {
        self.settle_panel_question(Reply::No, None);
    }

    fn settle_panel_question(&mut self, reply: Reply, tx: Option<&mut Tx>) {
        if std::mem::take(&mut self.panel_access.confirms_full_access) {
            if reply != Reply::No {
                self.set_panel_full_access(true, tx);
            }
            return self.panel_access.note_shown();
        }
        let question = self.panel_access.question();
        let Some(first) = question.first() else { return };
        let (panel, what) = (first.panel.clone(), first.permission().into_owned());
        if reply != Reply::No
            && let Asked::Act { action: Action::PullRequest { what, .. }, pr: Some(key), .. } =
                &first.what
            && self.pr_ready(key, *what) != PrReady::Yes
        {
            return;
        }
        let is_site = matches!(first.what, Asked::Site { .. });
        let code = first.code.clone();
        let ids: Vec<u64> = question.iter().map(|ask| ask.id).collect();
        // A no to one thing it wants to do is a no to the rest of them. Sites are each their own.
        let refuses = |ask: &Ask| {
            ids.contains(&ask.id)
                || !is_site && ask.panel == panel && !matches!(ask.what, Asked::Site { .. })
        };
        let (answered, rest): (Vec<Ask>, Vec<Ask>) = std::mem::take(&mut self.panel_access.asks)
            .into_iter()
            .partition(|ask| if reply == Reply::No { refuses(ask) } else { ids.contains(&ask.id) });
        self.panel_access.asks = rest;
        self.custom.panels.note_answer(&panel, reply != Reply::No);
        match reply {
            Reply::No => {
                if is_site {
                    self.panel_access.refused.keep(&panel, &code, &what);
                }
                answered.into_iter().for_each(Ask::refuse);
            }
            Reply::Once | Reply::Always => {
                if reply == Reply::Always && can_be_kept(&what) {
                    self.persisted.panel_permissions.keep(&panel, &code, &what);
                    self.save_persisted();
                } else if is_site {
                    self.panel_access.for_now.keep(&panel, &code, &what);
                }
                self.grant_all(answered, tx);
            }
        }
        self.panel_access.note_shown();
    }

    /// Does all of `answered`, and whatever else waits that is allowed by now.
    fn grant_all(&mut self, answered: Vec<Ask>, mut tx: Option<&mut Tx>) {
        let waiting = std::mem::take(&mut self.panel_access.asks);
        let (allowed, rest): (Vec<Ask>, Vec<Ask>) = waiting
            .into_iter()
            .partition(|ask| self.panel_may(&ask.panel, ask.permission().as_ref()));
        self.panel_access.asks = rest;
        for ask in answered {
            self.grant(ask, true, tx.as_deref_mut());
        }
        for ask in allowed {
            self.grant(ask, false, tx.as_deref_mut());
        }
    }

    /// Where the site that `ask` is about is, if it is about one.
    pub fn place_asked_about(&self, ask: &Ask) -> Option<Whereabouts> {
        match &ask.what {
            Asked::Site { site, .. } | Asked::Open { site, .. } => Some(whereabouts_of(site)),
            Asked::Act { .. } => None,
        }
    }

    /// Asks before panels stop asking. The way back needs no question.
    pub fn choose_panel_full_access(&mut self, on: bool) {
        if on == self.persisted.panel_permissions.full_access {
            return;
        }
        if on {
            self.panel_access.confirms_full_access = true;
            self.make_way_for_question();
            self.panel_access.note_shown();
        } else {
            self.set_panel_full_access(false, None);
        }
    }

    fn set_panel_full_access(&mut self, on: bool, tx: Option<&mut Tx>) {
        self.persisted.panel_permissions.full_access = on;
        if !on {
            self.bump_panel_net_rev();
        }
        self.save_persisted();
        if on {
            for panel in std::mem::take(&mut self.panel_access.refused).always.into_keys() {
                self.custom.panels.restart(&panel);
            }
            self.grant_all(Vec::new(), tx);
        }
    }

    /// The answers that spare the user a question, by panel.
    pub fn standing_answers(&self) -> Vec<(&str, &str, Standing)> {
        let mut all = Vec::new();
        for (answers, standing) in [
            (&self.persisted.panel_permissions, Standing::Always),
            (&self.panel_access.for_now, Standing::UntilQuit),
            (&self.panel_access.refused, Standing::Refused),
        ] {
            for (panel, kept) in &answers.always {
                all.extend(kept.iter().map(|what| (panel.as_str(), what.as_str(), standing)));
            }
        }
        all.sort_by_key(|(panel, ..)| *panel);
        all
    }

    /// Forgets an answer, so that r3 asks again.
    pub fn ask_again(&mut self, panel: &str, what: &str) {
        self.persisted.panel_permissions.forget(panel, what);
        self.panel_access.for_now.forget(panel, what);
        self.bump_panel_net_rev();
        if self.panel_access.refused.forget(panel, what) {
            // What it fetches when it starts, it only asks for then.
            self.custom.panels.restart(panel);
        }
        self.save_persisted();
    }

    /// The name of the project a thread asked for by a panel starts in.
    pub fn panel_thread_project(&self, requested: Option<&str>) -> Option<&str> {
        self.draft_project(requested).map(|p| p.title.as_str())
    }

    /// The site the panel `id` waits to be let through to.
    pub fn panel_waits_for(&self, id: &str) -> Option<&str> {
        self.panel_access.asks.iter().find_map(|ask| match &ask.what {
            Asked::Site { site, .. } if ask.panel == id => Some(site.as_str()),
            _ => None,
        })
    }

    /// Asks the user what the panel `id` waits for.
    pub fn open_panel_question(&mut self, id: &str) {
        for ask in self.panel_access.asks.iter_mut().filter(|ask| ask.panel == id) {
            ask.open = true;
        }
        self.make_way_for_question();
        self.panel_access.note_shown();
    }

    /// Forgets questions nobody waits for any more, and answers about code that is gone.
    pub(super) fn poll_panel_access(&mut self) -> bool {
        let mut asks = std::mem::take(&mut self.panel_access.asks);
        let count = asks.len();
        asks.retain(|ask| {
            ask.is_live() && self.panel_code(&ask.panel) == Some(ask.code.as_str())
        });
        let mut dirty = asks.len() != count;
        self.panel_access.asks = asks;
        // While the files can't be read, nothing says which panels there are.
        let looks = self.custom.looks;
        if self.panel_access.followed != looks && self.custom.disk_errors.is_empty() {
            self.panel_access.followed = looks;
            let sources = &self.custom.doc.sources;
            let shortcuts_fp = &self.custom.shortcuts_fingerprint;
            let code = |panel: &str| {
                if panel == SHORTCUT_ORIGIN {
                    (!shortcuts_fp.is_empty()).then(|| shortcuts_fp.clone())
                } else {
                    sources.get(panel).map(|source| fingerprint(source))
                }
            };
            let revoked = self.panel_access.for_now.follow(code);
            self.panel_access.refused.follow(code);
            let persisted_revoked = self.persisted.panel_permissions.follow(code);
            if revoked || persisted_revoked {
                self.bump_panel_net_rev();
            }
            if persisted_revoked {
                self.save_persisted();
                dirty = true;
            }
        }
        dirty |= self.run_panel_prs();
        self.panel_access.note_shown();
        dirty
    }
}

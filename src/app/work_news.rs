#![forbid(unsafe_code)]

//! Unified thread-transition detector shared by both macOS system notifications (`thread_alerts`)
//! and the in-app Master Control Center live stream (`master_feed`).
//!
//! Keyed by `(environment_id, thread_id)` so threads on multiple connected servers can never
//! collide, and evaluated strictly before OS window-focus or notification-preference filtering so
//! the Master stream always stays accurate even when desktop alerts are muted or r3 is focused.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::attention::request_name;
use super::sidebar_index::child_asks_among;
use crate::protocol::{ThreadShell, parse_iso8601_utc_ms};

/// How long the end of a run that only answers background output is held back before firing.
pub(super) const WAKE_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Why {
    NeedsYou,
    Finished,
    PlanReady,
}

/// Environment-qualified thread key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnvThreadKey {
    pub env_id: String,
    pub thread_id: String,
}

impl EnvThreadKey {
    pub fn new(env_id: impl Into<String>, thread_id: impl Into<String>) -> Self {
        let raw = env_id.into();
        let trimmed = raw.trim();
        let env_id = if trimmed.is_empty() {
            "local".to_owned()
        } else {
            trimmed.to_owned()
        };
        Self {
            env_id,
            thread_id: thread_id.into(),
        }
    }
}

/// What a thread has to say right now.
#[derive(Clone, Debug, Default)]
pub(super) struct Sight {
    /// Names what the user has to look at, so that it is announced once.
    pub asks: Option<String>,
    /// The run that finished, and when (epoch ms).
    pub finished: Option<(Option<String>, i64)>,
    /// Whether an actionable proposed plan is waiting on the user.
    pub plan_ready: bool,
    /// Its latest run only answers a line of background output.
    pub wake: bool,
    /// Archived, snoozed, stopped by the user or without a result: finishing is no news.
    pub quiet: bool,
}

#[derive(Debug, Default)]
pub(super) struct Seen {
    /// What was asked since the thread last asked nothing.
    pub asked: HashSet<String>,
    /// The latest finished run that was announced, or that was no news.
    pub handled: Option<(Option<String>, i64)>,
    /// A finished run that is held back, and until when.
    pub held: Option<(i64, Instant)>,
    /// Whether the current actionable proposed plan was already announced.
    pub plan_announced: bool,
}

impl Seen {
    fn is_news(&self, (run, at): &(Option<String>, i64)) -> bool {
        let Some((handled_run, handled_at)) = &self.handled else {
            return true;
        };
        // The time of a run can move, as r3 stamps it itself until the server does. Rolling back
        // makes an earlier run the latest again.
        (run.is_none() || run != handled_run) && at > handled_at
    }

    pub(super) fn see(&mut self, first: bool, now: &Sight, at: Instant) -> Option<Why> {
        let fresh_ask = match &now.asks {
            Some(asks) => self.asked.insert(asks.clone()),
            None => {
                self.asked.clear();
                false
            }
        };
        let fresh_plan = if now.plan_ready {
            let was = self.plan_announced;
            self.plan_announced = true;
            !was
        } else {
            self.plan_announced = false;
            false
        };
        let finished = now.finished.as_ref().filter(|f| self.is_news(f));
        if first || now.quiet {
            self.held = None;
            if let Some(finished) = &now.finished {
                self.handled = Some(finished.clone());
            }
            if fresh_ask && !first {
                return Some(Why::NeedsYou);
            }
            if fresh_plan && !first && !now.quiet {
                return Some(Why::PlanReady);
            }
            return None;
        }
        if fresh_ask {
            self.held = None;
            return Some(Why::NeedsYou);
        }
        if fresh_plan {
            self.held = None;
            if let Some(finished) = finished {
                self.handled = Some(finished.clone());
            }
            return Some(Why::PlanReady);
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

/// Identifies a thread's blocking ask (identity token, human title).
pub(super) fn asks(thread: &ThreadShell) -> Option<(String, String)> {
    if let Some(request) = &thread.pending_runtime_request {
        let id = match request.request_id.as_str() {
            "" => thread.latest_run_id.as_deref().unwrap_or_default(),
            id => id,
        };
        return Some((
            format!("request/{id}"),
            request_name(request.request_kind.as_deref()),
        ));
    }
    if thread.waits_on_user_action() {
        let tasks = thread
            .pending_background_tasks
            .iter()
            .filter(|t| t.needs_user_action == Some(true));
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

pub(super) fn sight_of(thread: &ThreadShell, child: Option<&ThreadShell>) -> Sight {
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
    let quiet = !thread.is_in_inbox()
        || thread.latest_run_quiet == Some(true)
        || thread.latest_run_stop_requested == Some(true)
        || matches!(
            thread.effective_runtime_status(),
            "interrupted" | "cancelled" | "rolled_back"
        );
    Sight {
        asks,
        finished: finished_at
            .and_then(parse_iso8601_utc_ms)
            .map(|at| (thread.latest_run_id.as_deref().map(str::to_owned), at)),
        plan_ready: over && !quiet && thread.has_actionable_plan(),
        wake: thread.latest_run_background_wake == Some(true),
        quiet,
    }
}

/// What the listed threads among `threads` have to say, or the one that is asked for.
pub(super) fn sights_of(threads: &[ThreadShell], one: Option<&str>) -> Vec<(String, Sight)> {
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

/// Unified news tracker across all environments.
#[derive(Debug, Default)]
pub struct WorkNewsEngine {
    pub(super) seen: HashMap<EnvThreadKey, Seen>,
}

impl WorkNewsEngine {
    /// Observes `(env_id, thread_id, sight)` transitions and returns all newly triggered news.
    pub(super) fn observe(
        &mut self,
        env_id: &str,
        sights: Vec<(String, Sight)>,
        at: Instant,
    ) -> Vec<(EnvThreadKey, Why)> {
        let mut fired = Vec::new();
        for (thread_id, sight) in sights {
            let key = EnvThreadKey::new(env_id, thread_id);
            let first = !self.seen.contains_key(&key);
            if let Some(why) = self.seen.entry(key.clone()).or_default().see(first, &sight, at) {
                fired.push((key, why));
            }
        }
        fired
    }

    pub(super) fn retain_env_threads(&mut self, env_id: &str, live_ids: &HashSet<String>) {
        let norm = EnvThreadKey::new(env_id, "").env_id;
        self.seen
            .retain(|k, _| k.env_id != norm || live_ids.contains(&k.thread_id));
    }

    pub(super) fn forget_env(&mut self, env_id: &str) {
        let norm = EnvThreadKey::new(env_id, "").env_id;
        self.seen.retain(|k, _| k.env_id != norm);
    }

    /// Collects held background-wake completions whose grace period has elapsed and returns the
    /// earliest remaining deadline for scheduling a timer wake.
    pub(super) fn take_due_held(&mut self, at: Instant) -> (Vec<(EnvThreadKey, i64)>, Option<Instant>) {
        let mut due = Vec::new();
        let mut next: Option<Instant> = None;
        for (key, seen) in &mut self.seen {
            match seen.held {
                Some((finished_at, until)) if at >= until => {
                    seen.held = None;
                    due.push((key.clone(), finished_at));
                }
                Some((_, until)) => {
                    next = Some(next.map_or(until, |n| n.min(until)));
                }
                None => {}
            }
        }
        (due, next)
    }

    pub(super) fn mark_handled(&mut self, key: &EnvThreadKey, run: Option<String>, finished_at: i64) {
        if let Some(seen) = self.seen.get_mut(key) {
            seen.handled = Some((run, finished_at));
        }
    }
}

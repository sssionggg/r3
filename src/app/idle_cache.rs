#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use crate::protocol::ThreadShell;

/// Caps background HTTP `/bounded` prefetches per shell update so a reconnect after a long
/// absence never floods the server (matches `packages/client-runtime/src/state/idleThreadPages.ts`).
pub const MAX_IDLE_PAGES_PER_UPDATE: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeenThreadRun {
    pub working: bool,
    pub run_id: Option<Box<str>>,
}

/// Returns up to `MAX_IDLE_PAGES_PER_UPDATE` listed threads that transitioned from working to
/// idle (or finished a new run between updates) since the previous snapshot, newest-finished first.
///
/// Threads seen for the first time are recorded without being returned so cold launch never
/// prefetches every existing thread. Actively read, settled, snoozed, and archived threads are
/// excluded.
pub fn threads_that_went_idle(
    seen: &mut HashMap<String, SeenThreadRun>,
    threads: &[ThreadShell],
    excluded: &HashSet<String>,
) -> Vec<String> {
    let mut next_seen: HashMap<String, SeenThreadRun> = HashMap::with_capacity(threads.len());
    let mut idle: Vec<&ThreadShell> = Vec::new();

    for thread in threads {
        if !thread.is_listed() || thread.is_archived() {
            continue;
        }
        let working = thread.is_working_or_waiting();
        let run_id = thread
            .latest_run_id
            .clone()
            .or_else(|| thread.active_run_id.clone());
        let previous = seen.get(&thread.id);
        next_seen.insert(
            thread.id.clone(),
            SeenThreadRun {
                working,
                run_id: run_id.clone(),
            },
        );
        let Some(prev) = previous else {
            continue;
        };
        if working {
            continue;
        }
        // A run can start and finish between two updates while the app was closed/backgrounded.
        if !prev.working && prev.run_id == run_id {
            continue;
        }
        if thread.is_settled() || thread.is_snoozed() || excluded.contains(&thread.id) {
            continue;
        }
        idle.push(thread);
    }

    *seen = next_seen;

    idle.sort_by(|a, b| {
        let a_ts = a
            .latest_run_completed_at
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(a.updated_at.as_str());
        let b_ts = b
            .latest_run_completed_at
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(b.updated_at.as_str());
        b_ts.cmp(a_ts)
    });
    idle.truncate(MAX_IDLE_PAGES_PER_UPDATE);
    idle.into_iter().map(|t| t.id.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_thread(id: &str, status: &str, run_id: Option<&str>, completed_at: Option<&str>) -> ThreadShell {
        ThreadShell {
            id: id.to_owned(),
            project_id: "p1".to_owned(),
            title: id.to_owned(),
            status: status.to_owned(),
            latest_run_id: run_id.map(Box::<str>::from),
            latest_run_completed_at: completed_at.map(Box::<str>::from),
            updated_at: completed_at.unwrap_or("2026-12-20T00:00:00Z").to_owned(),
            ..ThreadShell::default()
        }
    }

    #[test]
    fn first_sighting_never_prefetches_then_working_to_idle_triggers() {
        let mut seen = HashMap::new();
        let excluded = HashSet::new();
        let initial = vec![
            mk_thread("t1", "running", Some("r1"), None),
            mk_thread("t2", "idle", Some("r2"), Some("2026-12-20T01:00:00Z")),
        ];
        assert!(threads_that_went_idle(&mut seen, &initial, &excluded).is_empty());

        let updated = vec![
            mk_thread("t1", "idle", Some("r1"), Some("2026-12-20T02:00:00Z")),
            mk_thread("t2", "idle", Some("r3"), Some("2026-12-20T03:00:00Z")),
        ];
        let idle = threads_that_went_idle(&mut seen, &updated, &excluded);
        // Both t2 (new run completed while away, newer) and t1 (running -> idle) qualify, newest first.
        assert_eq!(idle, vec!["t2".to_owned(), "t1".to_owned()]);

        // Repeating unchanged idle state does not re-trigger.
        assert!(threads_that_went_idle(&mut seen, &updated, &excluded).is_empty());
    }

    #[test]
    fn skips_active_settled_snoozed_and_caps_at_eight() {
        let mut seen = HashMap::new();
        let mut excluded = HashSet::new();
        excluded.insert("t-active".to_owned());

        let mut initial: Vec<ThreadShell> = (0..12)
            .map(|i| mk_thread(&format!("t-{i:02}"), "running", Some("r1"), None))
            .collect();
        initial.push(mk_thread("t-active", "running", Some("r1"), None));
        let mut settled = mk_thread("t-settled", "running", Some("r1"), None);
        settled.settled_at = Some("2026-12-20T01:00:00Z".into());
        initial.push(settled);
        let mut snoozed = mk_thread("t-snoozed", "running", Some("r1"), None);
        snoozed.snoozed_until = Some("2099-01-01T00:00:00Z".into());
        initial.push(snoozed);
        assert!(threads_that_went_idle(&mut seen, &initial, &excluded).is_empty());

        for (idx, t) in initial.iter_mut().enumerate() {
            t.status = "idle".to_owned();
            t.latest_run_completed_at = Some(format!("2026-12-20T00:{idx:02}:00Z").into());
        }
        let idle = threads_that_went_idle(&mut seen, &initial, &excluded);
        assert_eq!(idle.len(), MAX_IDLE_PAGES_PER_UPDATE);
        assert!(!idle.iter().any(|id| id == "t-active" || id == "t-settled" || id == "t-snoozed"));
        assert_eq!(idle[0], "t-11");
    }
}

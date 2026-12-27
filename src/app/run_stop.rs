#![forbid(unsafe_code)]

//! Stopping a thread. Stop asks the agent, which ends its turn cleanly and keeps its session.
//! Force stop ends its processes, and is offered once the agent didn't answer.

use super::AppState;
use crate::client::ClientCommand;
use crate::protocol::{ForceStopOutcome, ProjectedSubagent, RunStop, RunStops, ThreadShell};

impl AppState {
    /// Whether `child_thread_id` (representing a subagent) can be stopped individually without
    /// stopping its parent thread. Matches upstream `canStopNativeSubagent`.
    pub fn can_stop_subagent_child(&self, child_thread_id: &str) -> bool {
        let sub_shell = self.all_threads_iter().find(|t| t.id == child_thread_id);
        let live_rec = self.subagent_record_for_child(child_thread_id);
        let is_provider_native = sub_shell.is_some_and(ThreadShell::is_provider_native_subagent)
            || live_rec.is_some_and(|r| r.origin.as_deref() == Some("provider_native"));
        if is_provider_native {
            live_rec.is_some_and(ProjectedSubagent::can_stop_native)
        } else {
            true
        }
    }

    /// Stops one subagent. For stoppable provider-native subagents, dispatches `subagent.stop` on
    /// the parent thread only (leaving the parent's turn running). For app-owned subagents, sends
    /// best-effort `subagent.stop` on the parent and stops the child thread.
    pub fn stop_subagent_child(&mut self, child_thread_id: &str) {
        let live_rec = self.subagent_record_for_child(child_thread_id).cloned();
        let is_provider_native = self
            .all_threads_iter()
            .find(|t| t.id == child_thread_id)
            .is_some_and(ThreadShell::is_provider_native_subagent)
            || live_rec
                .as_ref()
                .is_some_and(|r| r.origin.as_deref() == Some("provider_native"));

        if is_provider_native {
            let Some(rec) = live_rec.filter(ProjectedSubagent::can_stop_native) else {
                return;
            };
            let Some(run_id) = rec.run_id.filter(|r| !r.is_empty()) else {
                return;
            };
            if rec.thread_id.is_empty() || rec.id.is_empty() {
                return;
            }
            if !self.connection.is_live() {
                if let Some(subs) = self.thread_subagents.get_mut(&rec.thread_id)
                    && let Some(entry) = subs.iter_mut().find(|s| s.id == rec.id)
                {
                    entry.status = "cancelled".to_owned();
                }
                return;
            }
            self.send_live(ClientCommand::StopSubagent {
                thread_id: rec.thread_id,
                run_id,
                subagent_id: rec.id,
                best_effort: false,
            });
            return;
        }

        if let Some(rec) = live_rec
            && !rec.thread_id.is_empty()
            && !rec.id.is_empty()
            && let Some(run_id) = rec.run_id.filter(|r| !r.is_empty())
            && self.connection.is_live()
        {
            self.send_live(ClientCommand::StopSubagent {
                thread_id: rec.thread_id,
                run_id,
                subagent_id: rec.id,
                best_effort: true,
            });
        }
        self.stop_thread_by_id(child_thread_id);
    }

    pub fn stop_thread_by_id(&mut self, thread_id: &str) {
        if self.error_banner_stop_thread.as_deref() == Some(thread_id) {
            self.clear_error_banner();
        }
        if !self.connection.is_live() {
            if let Some(thr) = self.threads.iter_mut().find(|t| t.id == thread_id) {
                thr.status = "idle".to_owned();
                thr.active_run_id = None;
            }
            return;
        }
        let thread_id = thread_id.to_owned();
        if self.environment.capabilities.thread_stop == Some(true) {
            self.send_live(ClientCommand::StopThread(thread_id));
            return;
        }
        let run_id = self
            .thread_by_id(&thread_id)
            .and_then(|t| t.active_run_id.as_deref().or(t.latest_run_id.as_deref()).map(str::to_owned))
            .or_else(|| self.active_run_ids.get(&thread_id).cloned());
        self.send_live(match run_id {
            Some(run_id) => ClientCommand::InterruptRun { thread_id, run_id },
            None => ClientCommand::ForceStopThread { thread_id, run_id: None },
        });
    }

    pub(super) fn set_run_stops(&mut self, thread_id: &str, stops: RunStops) {
        if stops.is_empty() {
            self.run_stops.remove(thread_id);
        } else {
            self.run_stops.insert(thread_id.to_owned(), stops);
        }
    }

    /// A Stop that the agent has not finished yet.
    pub fn run_stop(&self, thread_id: &str) -> Option<&RunStop> {
        let thread = self.thread_by_id(thread_id)?;
        let stops = self.run_stops.get(thread_id)?;
        match thread.active_run_id.as_deref() {
            Some(run_id) => stops.of(run_id),
            // The turn is over, but what it left running didn't stop.
            None => stops.of(thread.latest_run_id.as_deref()?).filter(|stop| {
                stop.unresponsive && !thread.pending_background_tasks.is_empty()
            }),
        }
    }

    pub fn can_force_stop(&self) -> bool {
        self.environment.capabilities.thread_force_stop == Some(true)
            && self.can("orchestration:operate")
    }

    pub fn force_stop(&mut self, thread_id: &str) {
        let Some(run_id) = self.run_stop(thread_id).map(|stop| stop.run_id.clone()) else {
            return;
        };
        if self.can_force_stop()
            && !self.force_stopping.contains(thread_id)
            && self.send_live(ClientCommand::ForceStopThread {
                thread_id: thread_id.to_owned(),
                run_id: Some(run_id),
            })
        {
            self.force_stopping.insert(thread_id.to_owned());
        }
    }

    pub(super) fn force_stop_finished(
        &mut self,
        thread_id: &str,
        result: Result<ForceStopOutcome, String>,
    ) {
        self.force_stopping.remove(thread_id);
        match result {
            Ok(ForceStopOutcome::Stopped) => {}
            Ok(ForceStopOutcome::Releasing) => {
                self.set_notice_banner("The turn stopped. The agent is still shutting down.");
            }
            Ok(ForceStopOutcome::Shared(others)) => {
                let who = match others {
                    0 => "other threads".to_owned(),
                    1 => "1 other thread".to_owned(),
                    n => format!("{n} other threads"),
                };
                self.set_notice_banner(format!(
                    "The turn stopped. The agent’s process also works for {who}, so it kept running."
                ));
            }
            Err(error) => {
                self.set_error_banner(format!("Couldn’t force stop the agent. {error}"));
            }
        }
    }
}

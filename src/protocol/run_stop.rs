#![forbid(unsafe_code)]

//! Whether a Stop still waits for the agent. The thread's items say when it was asked for, when
//! the agent failed to answer it in time, and when it is done.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ThreadProjection;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct RunStop {
    pub run_id: String,
    pub requested_at: Option<String>,
    /// The agent did not confirm the stop in time, so only Force stop can end it.
    pub unresponsive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunStopChange {
    Requested(RunStop),
    /// Taken back before it reached the agent.
    Withdrawn(String),
    Done(String),
}

impl RunStopChange {
    pub fn from_item(item: &Value) -> Option<Self> {
        let text = |key: &str| {
            item.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
        };
        let cancelled = item.get("status").and_then(Value::as_str) == Some("cancelled");
        let run_id = text("runId")?;
        match item.get("type").and_then(Value::as_str)? {
            "run_interrupt_request" if cancelled => Some(Self::Withdrawn(run_id)),
            "run_interrupt_request" => Some(Self::Requested(RunStop {
                run_id,
                requested_at: text("startedAt").or_else(|| text("updatedAt")),
                unresponsive: text("unresponsiveAt").is_some(),
            })),
            "run_interrupt_result" if !cancelled => Some(Self::Done(run_id)),
            _ => None,
        }
    }
}

/// The stops of one thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct RunStops {
    pending: HashMap<String, RunStop>,
    done: HashSet<String>,
}

impl RunStops {
    pub fn from_projection(projection: &ThreadProjection) -> Self {
        let mut stops = Self::default();
        let visible = projection.visible_turn_items.iter().map(|projected| &projected.item);
        for change in projection.turn_items.iter().chain(visible).filter_map(RunStopChange::from_item)
        {
            stops.apply(change);
        }
        stops
    }

    pub fn apply(&mut self, change: RunStopChange) {
        match change {
            RunStopChange::Requested(stop) => {
                if !self.done.contains(&stop.run_id) {
                    self.pending.insert(stop.run_id.clone(), stop);
                }
            }
            RunStopChange::Withdrawn(run_id) => {
                self.pending.remove(&run_id);
            }
            RunStopChange::Done(run_id) => {
                self.pending.remove(&run_id);
                self.done.insert(run_id);
            }
        }
    }

    pub fn of(&self, run_id: &str) -> Option<&RunStop> {
        self.pending.get(run_id)
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.done.is_empty()
    }
}

/// How `orchestration.forceStopThread` ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForceStopOutcome {
    Stopped,
    /// The server still takes the agent's session down.
    Releasing,
    /// The agent's process also works for this many other threads, so it goes on.
    Shared(usize),
}

impl ForceStopOutcome {
    pub fn from_wire(result: &Value) -> Self {
        match result.get("outcome").and_then(Value::as_str) {
            Some("releasing") => Self::Releasing,
            Some("shared") => Self::Shared(
                result.get("sharedWithThreadIds").and_then(Value::as_array).map_or(0, Vec::len),
            ),
            _ => Self::Stopped,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn request(extra: Value) -> Value {
        let mut item = json!({
            "type": "run_interrupt_request", "runId": "run-1", "status": "running",
            "startedAt": "2026-12-24T10:00:00Z",
        });
        item.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        item
    }

    #[test]
    fn a_stop_waits_until_the_agent_is_done() {
        let mut stops = RunStops::default();
        let mut apply = |item: &Value| {
            stops.apply(RunStopChange::from_item(item).expect("a change"));
            stops.of("run-1").cloned()
        };
        let asked = apply(&request(json!({}))).unwrap();
        assert_eq!(asked.requested_at.as_deref(), Some("2026-12-24T10:00:00Z"));
        assert!(!asked.unresponsive);
        assert!(apply(&request(json!({ "unresponsiveAt": "2026-12-24T10:00:20Z" }))).unwrap().unresponsive);
        assert_eq!(apply(&json!({ "type": "run_interrupt_result", "runId": "run-1" })), None);
        assert_eq!(apply(&request(json!({ "status": "completed" }))), None, "it stays done");
    }

    #[test]
    fn a_stop_that_was_taken_back_can_be_asked_for_again() {
        let mut stops = RunStops::default();
        for (item, waits) in [
            (request(json!({})), true),
            (request(json!({ "status": "cancelled" })), false),
            (request(json!({})), true),
        ] {
            stops.apply(RunStopChange::from_item(&item).unwrap());
            assert_eq!(stops.of("run-1").is_some(), waits);
        }
        assert_eq!(RunStopChange::from_item(&json!({ "type": "reasoning", "runId": "run-1" })), None);
    }
}

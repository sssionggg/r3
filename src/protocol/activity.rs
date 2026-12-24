#![forbid(unsafe_code)]

use std::collections::HashMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::{ConversationMessage, ThreadProjection, ThreadRunRecord};

/// A compact index of records r3 already receives. Store no message text or paths.
/// Keep server IDs so a live event, history page and reconnect can safely overlap.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ThreadActivity {
    pub prompts: HashMap<String, Prompt>,
    pub runs: HashMap<String, RunInterval>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub at_ms: i64,
    pub words: usize,
    pub mobile: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunInterval {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl RunInterval {
    pub fn new(start: Option<&str>, end: Option<&str>) -> Option<Self> {
        let start_ms = start?.parse::<Timestamp>().ok()?.as_millisecond();
        let end_ms = end?.parse::<Timestamp>().ok()?.as_millisecond();
        (start_ms < end_ms).then_some(Self { start_ms, end_ms })
    }
}

impl ThreadActivity {
    pub fn is_empty(&self) -> bool {
        self.prompts.is_empty() && self.runs.is_empty()
    }

    pub fn from_projection(thread: &str, projection: &ThreadProjection) -> Self {
        let mut activity = Self::default();
        for msg in &projection.messages {
            activity.message(thread, msg);
        }
        for run in &projection.runs {
            activity.run(thread, run);
        }
        activity
    }

    pub fn message(&mut self, thread: &str, msg: &ConversationMessage) {
        // A user-role message can also be a scheduled task, agent or system wake.
        if msg.role != "user"
            || msg.created_by != "user"
            || msg.scheduled_task_id.is_some()
            || msg.id.is_empty()
            || (!msg.thread_id.is_empty() && msg.thread_id != thread)
        {
            return;
        }
        if let Ok(at) = msg.created_at.parse::<Timestamp>() {
            self.prompts.insert(
                msg.id.clone(),
                Prompt {
                    at_ms: at.as_millisecond(),
                    words: msg.text.split_whitespace().count(),
                    mobile: (!msg.creation_source.is_empty())
                        .then_some(msg.creation_source == "mobile"),
                },
            );
        }
    }

    pub fn run(&mut self, thread: &str, run: &ThreadRunRecord) {
        // startedAt excludes queue time. workStartedAt can refer to an earlier
        // run in a continuation, and a rollback's completedAt is the rewind time.
        if !run.id.is_empty()
            && (run.thread_id.is_empty() || run.thread_id == thread)
            && matches!(
                run.status.as_str(),
                "completed" | "interrupted" | "failed" | "cancelled"
            )
            && let Some(interval) =
                RunInterval::new(run.started_at.as_deref(), run.completed_at.as_deref())
        {
            self.runs.insert(run.id.clone(), interval);
        }
    }

    pub fn retain_since(&mut self, cutoff: i64) {
        self.prompts.retain(|_, p| p.at_ms >= cutoff);
        self.runs.retain(|_, r| r.end_ms >= cutoff);
    }

    pub fn merge(&mut self, incoming: Self) -> bool {
        let mut changed = false;
        for (id, prompt) in incoming.prompts {
            changed |= self.prompts.insert(id, prompt) != Some(prompt);
        }
        for (id, interval) in incoming.runs {
            changed |= self.runs.insert(id, interval) != Some(interval);
        }
        changed
    }
}

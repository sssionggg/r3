#![forbid(unsafe_code)]

//! The form for a scheduled task, starting one, and answers to what a workflow asks.

use super::*;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::hub_events::{
    CustomEventAction, CustomEventLevel, HubRoute, cli_command, parse_payload, source_of,
};
use crate::client::{ClientCommand, ScheduledTaskInput, build_launch_workspace_strategy};
use crate::protocol::{
    ScheduledTaskListResult, ServerProviderModel, WorkflowChoice, WorkflowDefinitionChangeResult,
    WorkflowDefinitionFile, WorkflowDefinitionFiles, WorkflowDefinitionProblem,
};

/// Validates a workflow definition filename against upstream
/// `DEFINITION_FILE = /^[A-Za-z0-9_][\w.-]*\.(ts|mts|js|mjs)$/`.
pub fn is_valid_workflow_definition_filename(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".ts")
        .or_else(|| name.strip_suffix(".mts"))
        .or_else(|| name.strip_suffix(".js"))
        .or_else(|| name.strip_suffix(".mjs"))
    else {
        return false;
    };
    let mut bytes = stem.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The longest a task can wait between runs: a year.
const MAX_INTERVAL_MINUTES: u64 = 365 * 24 * 60;

/// Reads how many minutes a task waits between runs, or says what is wrong with the text.
pub fn parse_interval_minutes(text: &str) -> Result<u64, &'static str> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Enter how many minutes to wait between runs.");
    }
    let is_negative = text
        .strip_prefix('-')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    if is_negative {
        return Err("Wait at least 1 minute between runs.");
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Enter the minutes between runs as a whole number.");
    }
    match text.parse::<u64>() {
        Ok(0) => Err("Wait at least 1 minute between runs."),
        Ok(minutes) if minutes <= MAX_INTERVAL_MINUTES => Ok(minutes),
        // More digits than fit is too long as well.
        _ => Err("Wait at most 525,600 minutes, which is a year, between runs."),
    }
}

/// Reads a time of day as the server takes it, or says what is wrong with the text.
pub fn parse_time_of_day(text: &str) -> Result<String, &'static str> {
    const WRONG: &str = "Enter the time as hours and minutes, like 09:00 or 17:30.";
    let number = |part: &str, below: u8| {
        let is_number = part.bytes().all(|b| b.is_ascii_digit());
        part.parse::<u8>().ok().filter(|n| is_number && *n < below)
    };
    let (hours, minutes) = text.trim().split_once(':').ok_or(WRONG)?;
    if hours.len() > 2 || minutes.len() != 2 {
        return Err(WRONG);
    }
    let (hours, minutes) = number(hours, 24).zip(number(minutes, 60)).ok_or(WRONG)?;
    Ok(format!("{hours:02}:{minutes:02}"))
}

/// Reads an ISO-8601 date and time with an explicit UTC or `±HH:MM` offset, matching
/// `isIsoWithOffset` in `packages/contracts/src/scheduledTask.ts`.
pub fn parse_iso_with_offset(text: &str) -> Result<String, &'static str> {
    const WRONG: &str =
        "Enter an ISO date and time with an offset, like 2026-12-31T09:00:00Z or 2026-12-31T09:00:00+08:00.";
    let s = text.trim();
    let (date, rest) = s.split_once('T').ok_or(WRONG)?;
    let mut dparts = date.split('-');
    let (Some(y_str), Some(m_str), Some(d_str), None) =
        (dparts.next(), dparts.next(), dparts.next(), dparts.next())
    else {
        return Err(WRONG);
    };
    if y_str.len() != 4 || m_str.len() != 2 || d_str.len() != 2 {
        return Err(WRONG);
    }
    if ![y_str, m_str, d_str].iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
        return Err(WRONG);
    }
    let year: u32 = y_str.parse().map_err(|_| WRONG)?;
    let month: u32 = m_str.parse().map_err(|_| WRONG)?;
    let day: u32 = d_str.parse().map_err(|_| WRONG)?;
    if !(1..=12).contains(&month) {
        return Err(WRONG);
    }
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(WRONG),
    };
    if day < 1 || day > max_day {
        return Err(WRONG);
    }
    // Split time and offset (`Z` or `[+-]HH:MM`).
    let (time_part, offset_part) = if let Some(t) = rest.strip_suffix('Z') {
        (t, "Z")
    } else if let Some(idx) = rest.rfind(['+', '-']) {
        let (t, off) = rest.split_at(idx);
        let body = &off[1..];
        let (oh, om) = body.split_once(':').ok_or(WRONG)?;
        if oh.len() != 2
            || om.len() != 2
            || !oh.bytes().all(|b| b.is_ascii_digit())
            || !om.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(WRONG);
        }
        let oh_n: u8 = oh.parse().map_err(|_| WRONG)?;
        let om_n: u8 = om.parse().map_err(|_| WRONG)?;
        if oh_n > 23 || om_n > 59 {
            return Err(WRONG);
        }
        (t, off)
    } else {
        return Err(WRONG);
    };
    let (hms, frac) = match time_part.split_once('.') {
        Some((h, f)) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return Err(WRONG);
            }
            (h, Some(f))
        }
        None => (time_part, None),
    };
    let tparts: Vec<&str> = hms.split(':').collect();
    if !(tparts.len() == 2 || tparts.len() == 3)
        || (frac.is_some() && tparts.len() != 3)
        || !tparts.iter().all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(WRONG);
    }
    let hh: u8 = tparts[0].parse().map_err(|_| WRONG)?;
    let mm: u8 = tparts[1].parse().map_err(|_| WRONG)?;
    let ss: u8 = if tparts.len() == 3 { tparts[2].parse().map_err(|_| WRONG)? } else { 0 };
    if hh > 23 || mm > 59 || ss > 59 {
        return Err(WRONG);
    }
    let _ = offset_part;
    Ok(s.to_owned())
}

/// When a task runs, as the form asks for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskRepeat {
    #[default]
    Interval,
    Daily,
    Weekly,
    Once,
    /// As it is now: a schedule the form can't write, such as a webhook.
    Kept,
}

/// Where a task runs, as the form asks for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskWorkspace {
    #[default]
    Root,
    Worktree,
    /// As it is now: a place the form can't pick, such as a worktree that exists already.
    Kept,
}

impl TaskWorkspace {
    fn of(strategy: &Value) -> Self {
        match strategy.get("type").and_then(Value::as_str) {
            Some("root") | None => Self::Root,
            Some("worktree") => Self::Worktree,
            Some(_) => Self::Kept,
        }
    }
}

/// The form for a scheduled task, a new one or one on the list. `None` leaves a choice to its
/// default, which is what the task has now when there is one.
#[derive(Clone)]
pub struct TaskForm {
    /// The task that is being changed, as it was when the form opened.
    pub editing: Option<Box<ScheduledTaskSummary>>,
    pub title: TextEdit,
    pub prompt: TextEdit,
    pub repeats: TaskRepeat,
    pub minutes: TextEdit,
    /// The time of day, for a daily or weekly task.
    pub time: TextEdit,
    /// The days of a weekly task, from Sunday.
    pub weekdays: [bool; 7],
    /// ISO-8601 timestamp with offset, for a one-time (`type: "once"`) task.
    pub run_at: TextEdit,
    pub project_id: Option<String>,
    pub model: Option<ModelSelection>,
    pub project_menu_open: bool,
    pub model_menu_open: bool,
    pub workspace: TaskWorkspace,
    pub access: Option<String>,
    /// Where runs go (`new_thread` | `continue` | `fresh_session`). `None` keeps stored/default.
    pub thread_mode: Option<String>,
    /// How runs send in a continuing thread (`queue` | `auto`). `None` keeps stored/default.
    pub send_mode: Option<String>,
    /// Optional shell command run before each run; only starts if it exits 0.
    pub gate_script: TextEdit,
    /// When true on an edited bound task, sends `unbindThread: true` on save.
    pub unbind_thread: bool,
    /// Whether the advanced options section (thread mode, send mode, gate script) is expanded.
    pub advanced_open: bool,
    pub enabled: Option<bool>,
    /// Waiting for the server to take the task.
    pub saving: bool,
    /// Why the server doesn't have it.
    pub error: Option<String>,
}

impl Default for TaskForm {
    fn default() -> Self {
        Self {
            editing: None,
            title: TextEdit::new(""),
            prompt: TextEdit::new(""),
            repeats: TaskRepeat::default(),
            minutes: TextEdit::new("60"),
            time: TextEdit::new("09:00"),
            // Mondays.
            weekdays: std::array::from_fn(|day| day == 1),
            run_at: TextEdit::new(""),
            project_id: None,
            model: None,
            project_menu_open: false,
            model_menu_open: false,
            workspace: TaskWorkspace::default(),
            access: None,
            thread_mode: None,
            send_mode: None,
            gate_script: TextEdit::new(""),
            unbind_thread: false,
            advanced_open: false,
            enabled: None,
            saving: false,
            error: None,
        }
    }
}

/// An answer to a workflow's question that is being written or sent.
#[derive(Clone, Default)]
pub struct WorkflowReply {
    /// The choice that `reason` is for.
    pub choice: Option<String>,
    pub reason: TextEdit,
    /// The choice on its way to the server.
    pub sending: Option<String>,
    pub error: Option<String>,
}

/// Interactive editor state for workflow definition files (`workflows.getDefinition` / save / delete).
#[derive(Clone, Default)]
pub struct WorkflowDefinitionsState {
    pub open: bool,
    pub loading: bool,
    pub saving: bool,
    pub deleting: bool,
    pub data: Option<WorkflowDefinitionFiles>,
    pub error: Option<String>,
    pub selected_file: Option<String>,
    pub editor: TextEdit,
    pub new_file_name: TextEdit,
    pub save_problems: Vec<WorkflowDefinitionProblem>,
    /// Exact `(name, source)` submitted by the in-flight `workflows.saveDefinition` RPC so a
    /// concurrent file switch cannot corrupt cached baselines on completion.
    pub pending_save_source: Option<(String, String)>,
}

impl WorkflowDefinitionsState {
    pub fn is_dirty(&self) -> bool {
        let Some(sel) = self.selected_file.as_deref() else {
            return false;
        };
        match self.data.as_ref().and_then(|d| d.files.iter().find(|f| f.name == sel)) {
            Some(file) => self.editor.text != file.source,
            None => !self.editor.text.is_empty(),
        }
    }

    pub fn selected_file_entry(&self) -> Option<&WorkflowDefinitionFile> {
        let sel = self.selected_file.as_deref()?;
        self.data.as_ref()?.files.iter().find(|f| f.name == sel)
    }
}

impl TaskForm {
    /// The form filled in with what `task` is now.
    pub fn for_task(task: &ScheduledTaskSummary) -> Self {
        let mut form = Self {
            title: TextEdit::new(task.title.clone()),
            prompt: TextEdit::new(task.prompt.clone()),
            repeats: TaskRepeat::Kept,
            project_id: Some(task.project_id.clone()),
            workspace: TaskWorkspace::of(&task.workspace_strategy),
            gate_script: TextEdit::new(task.gate_script.clone().unwrap_or_default()),
            advanced_open: task.effective_thread_mode() != "new_thread"
                || task.effective_send_mode() != "queue"
                || task.gate_script.as_deref().is_some_and(|g| !g.trim().is_empty()),
            editing: Some(Box::new(task.clone())),
            ..Self::default()
        };
        let schedule = &task.schedule;
        match schedule.get("type").and_then(Value::as_str) {
            Some("interval") => {
                let every = schedule.get("everyMs").and_then(Value::as_u64).unwrap_or_default();
                let minutes = (every / 60_000).to_string();
                if every.is_multiple_of(60_000) && parse_interval_minutes(&minutes).is_ok() {
                    form.repeats = TaskRepeat::Interval;
                    form.minutes = TextEdit::new(minutes);
                }
            }
            Some("fixed_time") => {
                let time = schedule.get("timeOfDay").and_then(Value::as_str);
                if let Some(time) = time.and_then(|time| parse_time_of_day(time).ok()) {
                    let on = schedule.get("weekdays").and_then(Value::as_array);
                    let days: [bool; 7] = std::array::from_fn(|day| {
                        on.is_some_and(|on| on.iter().any(|d| d.as_u64() == Some(day as u64)))
                    });
                    form.time = TextEdit::new(time);
                    form.repeats = TaskRepeat::Daily;
                    if days.contains(&true) && days.contains(&false) {
                        form.repeats = TaskRepeat::Weekly;
                        form.weekdays = days;
                    }
                }
            }
            Some("once") => {
                if let Some(run_at) = schedule.get("runAt").and_then(Value::as_str) {
                    form.repeats = TaskRepeat::Once;
                    form.run_at = TextEdit::new(run_at.to_owned());
                }
            }
            _ => {}
        }
        form
    }

    pub(crate) fn task_id(&self) -> Option<&str> {
        self.editing.as_deref().map(|task| task.id.as_str())
    }

    /// Whether it says something else than the task it was opened for.
    pub fn is_changed(&self) -> bool {
        let Some(task) = self.editing.as_deref() else {
            return false;
        };
        let was = Self::for_task(task);
        self.title.text != was.title.text
            || self.prompt.text != was.prompt.text
            || self.repeats != was.repeats
            || self.minutes.text != was.minutes.text
            || self.time.text != was.time.text
            || self.weekdays != was.weekdays
            || self.run_at.text != was.run_at.text
            || self.project_id != was.project_id
            || self.workspace != was.workspace
            || self.model.is_some()
            || self.access.is_some()
            || self.thread_mode.is_some()
            || self.send_mode.is_some()
            || self.gate_script.text.trim() != was.gate_script.text.trim()
            || self.unbind_thread
            || self.enabled.is_some()
    }

    /// Whether a brand-new task form holds unsaved text written by the user.
    pub fn has_unsaved_new_draft(&self) -> bool {
        self.editing.is_none()
            && (!self.title.text.trim().is_empty() || !self.prompt.text.trim().is_empty())
    }

    /// The schedule as the server takes it, or what is wrong with it.
    pub fn schedule(&self) -> Result<Value, &'static str> {
        match self.repeats {
            TaskRepeat::Interval => {
                let minutes = parse_interval_minutes(&self.minutes.text)?;
                Ok(json!({ "type": "interval", "everyMs": minutes * 60_000 }))
            }
            TaskRepeat::Daily => {
                let time = parse_time_of_day(&self.time.text)?;
                Ok(json!({ "type": "fixed_time", "timeOfDay": time }))
            }
            TaskRepeat::Weekly => {
                let time = parse_time_of_day(&self.time.text)?;
                let days: Vec<usize> = (0..7).filter(|day| self.weekdays[*day]).collect();
                match days.len() {
                    0 => Err("Pick at least one day."),
                    // No days is how the server writes all of them.
                    7 => Ok(json!({ "type": "fixed_time", "timeOfDay": time })),
                    _ => Ok(json!({ "type": "fixed_time", "timeOfDay": time, "weekdays": days })),
                }
            }
            TaskRepeat::Once => {
                let run_at = parse_iso_with_offset(&self.run_at.text)?;
                Ok(json!({ "type": "once", "runAt": run_at }))
            }
            TaskRepeat::Kept => {
                Ok(self.editing.as_deref().map(|task| task.schedule.clone()).unwrap_or_default())
            }
        }
    }

    pub fn menu_open(&self) -> bool {
        self.project_menu_open || self.model_menu_open
    }

    pub fn close_menus(&mut self) {
        self.project_menu_open = false;
        self.model_menu_open = false;
    }
}

impl AppState {
    /// Projects a task can run in.
    pub fn new_task_projects(&self) -> impl Iterator<Item = &ProjectShell> {
        self.projects
            .iter()
            .filter(|p| p.archived_at.is_none() && !self.is_project_scratch(p))
    }

    /// The picked project, or the one a new thread would start in. A task that is there already
    /// never moves to another project by itself.
    pub fn new_task_project(&self) -> Option<&ProjectShell> {
        if self.new_task.editing.is_some() {
            return self.new_task.project_id.as_deref().and_then(|id| self.project_for(id));
        }
        self.new_task
            .project_id
            .as_deref()
            .and_then(|id| self.draft_project(Some(id)))
            .or_else(|| self.draft_project(None))
    }

    /// Models that can run unattended, with their provider.
    pub fn new_task_models(
        &self,
    ) -> impl Iterator<Item = (&ServerProvider, &ServerProviderModel)> {
        self.providers
            .iter()
            .filter(|p| p.is_usable() && !p.is_signed_out())
            .flat_map(|p| p.models.iter().map(move |m| (p, m)))
            .filter(|(_, m)| m.is_legacy != Some(true))
    }

    /// The picked model, or the one the task has. A new task gets the project's default, the
    /// server's, then the first one listed. Mirrors `scheduledTaskDefaultModel` in
    /// `packages/client-runtime/src/scheduledTaskModel.ts`.
    pub fn new_task_model(&self) -> Option<ModelSelection> {
        if self.new_task.model.is_none()
            && let Some(kept) = self.kept_task_model()
        {
            return Some(kept.clone());
        }
        if let Some(picked) = self.new_task.model.as_ref().filter(|m| self.can_run_unattended(m)) {
            return Some(picked.clone());
        }
        self.default_task_model(self.new_task_project())
    }

    /// The model for a task in `project` when nobody picked one.
    pub(super) fn default_task_model(&self, project: Option<&ProjectShell>) -> Option<ModelSelection> {
        [
            project.and_then(|p| self.default_models.by_project.get(&p.id)),
            project.and_then(|p| p.default_model_selection.as_deref()),
            self.default_models.server.as_ref(),
        ]
        .into_iter()
        .flatten()
        .find(|selection| self.can_run_unattended(selection))
        .cloned()
        .or_else(|| {
            let (provider, model) = self
                .new_task_models()
                .find(|(_, m)| m.is_default == Some(true))
                .or_else(|| self.new_task_models().next())?;
            Some(ModelSelection::new(&provider.instance_id, &model.slug))
        })
    }

    fn kept_task_model(&self) -> Option<&ModelSelection> {
        self.new_task.editing.as_deref()?.model_selection.as_ref()
    }

    /// Picks a model. The one the task has already comes back with the options it had.
    pub fn pick_task_model(&mut self, picked: ModelSelection) {
        let is_kept = self.kept_task_model().is_some_and(|kept| {
            kept.provider_label() == picked.provider_label() && kept.model == picked.model
        });
        self.new_task.model = (!is_kept).then_some(picked);
    }

    /// The existing thread this edited task stays bound to when saved (moving a task to another
    /// project, switching to `new_thread`, or unbinding clears it on the server).
    pub fn edited_task_bound_thread_id(&self) -> Option<&str> {
        let task = self.new_task.editing.as_deref()?;
        if self.new_task.unbind_thread
            || self.new_task.project_id.as_deref() != Some(task.project_id.as_str())
            || self.new_task_thread_mode() == "new_thread"
        {
            return None;
        }
        task.bound_thread_id()
    }

    /// Where runs go (`new_thread` | `continue` | `fresh_session`).
    pub fn new_task_thread_mode(&self) -> &str {
        self.new_task.thread_mode.as_deref().unwrap_or_else(|| {
            self.new_task
                .editing
                .as_deref()
                .map(|t| t.effective_thread_mode())
                .unwrap_or("new_thread")
        })
    }

    pub fn pick_task_thread_mode(&mut self, mode: &str) {
        let default_mode = self
            .new_task
            .editing
            .as_deref()
            .map(|t| t.effective_thread_mode())
            .unwrap_or("new_thread");
        self.new_task.thread_mode = (mode != default_mode).then(|| mode.to_owned());
    }

    /// How runs send when continuing a thread (`queue` | `auto`).
    pub fn new_task_send_mode(&self) -> &str {
        self.new_task.send_mode.as_deref().unwrap_or_else(|| {
            self.new_task
                .editing
                .as_deref()
                .and_then(|t| t.send_mode.as_deref())
                .filter(|m| !m.is_empty())
                .unwrap_or("queue")
        })
    }

    pub fn pick_task_send_mode(&mut self, mode: &str) {
        let default_mode = self
            .new_task
            .editing
            .as_deref()
            .and_then(|t| t.send_mode.as_deref())
            .filter(|m| !m.is_empty())
            .unwrap_or("queue");
        self.new_task.send_mode = (mode != default_mode).then(|| mode.to_owned());
    }

    /// The bound thread shell for the edited task, if it is loaded in memory.
    pub fn edited_task_bound_thread(&self) -> Option<&ThreadShell> {
        self.edited_task_bound_thread_id().and_then(|tid| self.thread_by_id(tid))
    }

    /// Updates the runtime mode on the thread bound to the scheduled task currently being edited.
    pub fn set_bound_task_thread_runtime_mode(&mut self, thread_id: &str, mode: &str) {
        if !self.can("orchestration:operate") || self.new_task.saving {
            return;
        }
        if self.edited_task_bound_thread_id() != Some(thread_id) {
            return;
        }
        self.set_thread_runtime_mode(thread_id, mode);
        let label = crate::ui::theme::runtime_mode_label(mode);
        self.set_notice_banner(format!("Bound thread access set to {label}"));
    }

    /// What the task's agent may do without asking.
    pub fn new_task_access(&self) -> &str {
        self.new_task.access.as_deref().unwrap_or_else(|| self.default_task_access())
    }

    fn default_task_access(&self) -> &str {
        if let Some(mode) = self
            .new_task
            .editing
            .as_deref()
            .map(|task| task.runtime_mode.as_str())
            .filter(|mode| !mode.is_empty())
        {
            return mode;
        }
        if self.persisted.scheduled_tasks_allow_full_access {
            "full-access"
        } else if self.new_thread_runtime_mode == "full-access" {
            "auto"
        } else {
            &self.new_thread_runtime_mode
        }
    }

    /// Picks the access. For a new task it holds even when the setting for new threads changes.
    pub fn pick_task_access(&mut self, mode: &str) {
        let is_kept = self.new_task.editing.is_some() && mode == self.default_task_access();
        self.new_task.access = (!is_kept).then(|| mode.to_owned());
    }

    /// The access a task can have. "Auto edits" is only there for a task that has it.
    pub fn new_task_access_options(&self) -> Vec<&'static str> {
        let mut modes = vec!["full-access", "auto", "approval-required"];
        if self.default_task_access() == "auto-accept-edits" {
            modes.insert(2, "auto-accept-edits");
        }
        modes
    }

    /// Whether the task runs on its schedule.
    pub fn new_task_enabled(&self) -> bool {
        self.new_task.enabled.unwrap_or_else(|| self.is_edited_task_enabled())
    }

    fn is_edited_task_enabled(&self) -> bool {
        let Some(edited) = self.new_task.editing.as_deref() else {
            return true;
        };
        // It can have been paused since the form opened.
        self.scheduled_tasks.iter().find(|t| t.id == edited.id).unwrap_or(edited).enabled
    }

    pub fn set_new_task_enabled(&mut self, enabled: bool) {
        self.new_task.enabled = (enabled != self.is_edited_task_enabled()).then_some(enabled);
    }

    /// Where the task runs. A worktree it had in one project is none of another's.
    pub fn new_task_workspace(&self) -> TaskWorkspace {
        match self.new_task.workspace {
            TaskWorkspace::Kept if self.kept_task_workspace().is_none() => TaskWorkspace::Root,
            workspace => workspace,
        }
    }

    /// Whether the task has a place that the form can't write, but can leave as it is.
    pub fn can_keep_task_workspace(&self) -> bool {
        self.new_task.editing.as_deref().is_some_and(|task| {
            self.new_task.project_id.as_deref() == Some(task.project_id.as_str())
                && TaskWorkspace::of(&task.workspace_strategy) == TaskWorkspace::Kept
        })
    }

    /// The place the task has, while that is what the form says.
    fn kept_task_workspace(&self) -> Option<&Value> {
        let task = self.new_task.editing.as_deref()?;
        let is_kept = self.new_task.project_id.as_deref() == Some(task.project_id.as_str())
            && TaskWorkspace::of(&task.workspace_strategy) == self.new_task.workspace
            && task.workspace_strategy.is_object();
        is_kept.then_some(&task.workspace_strategy)
    }

    pub fn new_task_workspace_strategy(&self) -> Value {
        if let Some(kept) = self.kept_task_workspace() {
            return kept.clone();
        }
        let project = self.new_task_project();
        let base = project.map(|p| self.resolve_worktree_base_ref(&p.id, None, None));
        build_launch_workspace_strategy(
            self.new_task_workspace() == TaskWorkspace::Worktree,
            base.as_deref(),
        )
    }

    /// The form has all a task needs, and none is on its way.
    pub fn new_task_ready(&self) -> bool {
        !self.new_task.saving
            && !self.new_task.title.text.trim().is_empty()
            && !self.new_task.prompt.text.trim().is_empty()
            && self.new_task.schedule().is_ok()
            && self.new_task_project().is_some()
            && self.new_task_model().is_some()
    }

    fn can_run_unattended(&self, selection: &ModelSelection) -> bool {
        self.providers
            .iter()
            .find(|p| p.instance_id == selection.provider_label())
            .is_some_and(|p| {
                // A model that is not listed can be a custom one.
                let legacy = p
                    .models
                    .iter()
                    .any(|m| m.slug == selection.model && m.is_legacy == Some(true));
                p.is_usable() && !p.is_signed_out() && !legacy
            })
    }

    /// Opens the form for a new task, with what was written in it before.
    pub fn open_new_task(&mut self) {
        self.open_task_form(None);
    }

    /// Opens the form for a task on the list, with the changes that were left in it.
    pub fn edit_scheduled_task(&mut self, id: &str) {
        self.open_task_form(Some(id));
    }

    /// Switches to the Automations tab and opens the editor for `id` (or queues it until the
    /// scheduled task list finishes loading).
    pub fn open_scheduled_task(&mut self, id: &str, tx: &mut rune::Tx) {
        self.pending_open_scheduled_task = Some(id.to_owned());
        self.switch_tab(WorkspaceTab::Automations);
        if self.scheduled_tasks.iter().any(|t| t.id == id) {
            self.pending_open_scheduled_task = None;
            if self.can("orchestration:operate") {
                self.edit_scheduled_task(id);
                self.apply_pending_layout_effects(tx);
                tx.scroll_into_view("sched-new-form");
            } else {
                tx.scroll_into_view(format!("sched/{id}"));
            }
        } else if self.scheduled_tasks_feed != FeedState::Ready {
            self.refresh_automations();
        }
    }

    fn open_task_form(&mut self, id: Option<&str>) {
        let is_shown = self.new_task.task_id() == id;
        if self.new_task.saving && !is_shown {
            return;
        }
        // An edit without changes starts again from the task as it is now.
        if !is_shown || (id.is_some() && !self.new_task.saving && !self.new_task.is_changed()) {
            let left = self.task_drafts.remove(&id.map(str::to_owned));
            let form = match (left, id) {
                (Some(left), _) => left,
                (None, None) => TaskForm::default(),
                (None, Some(id)) => match self.scheduled_tasks.iter().find(|t| t.id == id) {
                    Some(task) => TaskForm::for_task(task),
                    None => return,
                },
            };
            let mut before = std::mem::replace(&mut self.new_task, form);
            if before.editing.is_none() || before.is_changed() {
                before.close_menus();
                self.task_drafts.insert(before.task_id().map(str::to_owned), before);
            }
        }
        self.new_task_form_open = true;
        self.pending_focus_key = Some("sched-new-title".to_owned());
    }

    /// Closes the form and keeps what it says for the next time. A task on its way still arrives.
    pub fn close_task_form(&mut self) {
        if !self.new_task_form_open {
            return;
        }
        self.new_task_form_open = false;
        self.new_task.close_menus();
        if !self.new_task.saving {
            self.new_task.error = None;
        }
        self.pending_focus_key = Some(match self.new_task.task_id() {
            Some(id) => format!("sched-edit/{id}"),
            None => "sched-new-btn".to_owned(),
        });
    }

    /// Closes the form and drops the changes to a task. A new task stays written.
    pub fn cancel_task_form(&mut self) {
        self.close_task_form();
        if self.new_task.editing.is_some() && !self.new_task.saving {
            self.clear_task_form();
        }
    }

    /// Goes back to the new task that was being written before, if any.
    fn clear_task_form(&mut self) {
        self.new_task = self.task_drafts.remove(&None).unwrap_or_default();
    }

    pub fn save_scheduled_task(&mut self) {
        if !self.can("orchestration:operate") {
            return;
        }
        let title = self.new_task.title.text.trim().to_owned();
        let prompt = self.new_task.prompt.text.trim().to_owned();
        if title.is_empty() || prompt.is_empty() {
            self.set_error_banner("Enter both a task title and prompt.");
            return;
        }
        if self.needs_server_to_send() {
            return;
        }
        if matches!(self.connection, ConnectionState::Connected { ws_live: false, .. }) {
            self.set_error_banner("Reconnecting to the server. Save the task again in a moment.");
            return;
        }
        if self.new_task.saving {
            return;
        }
        // The form says what is wrong with it.
        let Ok(schedule) = self.new_task.schedule() else {
            return;
        };
        let Some(project_id) = self.new_task_project().map(|p| p.id.clone()) else {
            self.set_error_banner("Pick a project for this task first.");
            return;
        };
        let Some(model_selection) = self.new_task_model() else {
            self.set_error_banner("No provider is ready to run this task. Set one up first.");
            return;
        };
        let edited = self.new_task.editing.as_deref();
        let trimmed_gate = self.new_task.gate_script.text.trim();
        let prev_gate = edited.and_then(|t| t.gate_script.as_deref()).unwrap_or("").trim();
        let gate_script = if trimmed_gate == prev_gate {
            None
        } else if trimmed_gate.is_empty() {
            Some(None)
        } else {
            Some(Some(trimmed_gate.to_owned()))
        };
        let thread_modes_supported = !self.connection.is_live()
            || self.environment.capabilities.scheduled_task_thread_modes == Some(true)
            || edited.is_some_and(|t| t.thread_mode.is_some());
        let thread_mode = if thread_modes_supported {
            self.new_task.thread_mode.clone()
        } else {
            None
        };
        let send_mode = if self.new_task_thread_mode() == "continue" {
            self.new_task.send_mode.clone()
        } else {
            None
        };
        let task = ScheduledTaskInput {
            id: edited.map(|task| task.id.clone()),
            title,
            prompt,
            enabled: self.new_task_enabled(),
            schedule,
            project_id,
            workspace_strategy: self.new_task_workspace_strategy(),
            model_selection,
            runtime_mode: self.new_task_access().to_owned(),
            interaction_mode: edited
                .map(|task| task.interaction_mode.clone())
                .filter(|mode| !mode.is_empty())
                .unwrap_or_else(|| "default".to_owned()),
            thread_mode,
            send_mode,
            gate_script,
            unbind_thread: self.new_task.unbind_thread,
        };
        if self.connection.is_live() {
            self.new_task.close_menus();
            self.new_task.saving = true;
            self.new_task.error = None;
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|bridge| bridge.try_send(ClientCommand::SaveScheduledTask(Box::new(task))));
            if !sent {
                self.new_task.saving = false;
                self.new_task.error = Some("Not connected to the server. Try saving again.".to_owned());
            }
        } else {
            self.save_demo_task(task);
            self.new_task_form_open = false;
            self.clear_task_form();
            self.notice_banner = Some("Scheduled task saved (Demo)".to_owned());
        }
    }

    pub(super) fn save_demo_task(&mut self, input: ScheduledTaskInput) {
        let at = self.scheduled_tasks.iter().position(|t| Some(&t.id) == input.id.as_ref());
        let before = at.map(|i| self.scheduled_tasks.remove(i)).unwrap_or_else(|| {
            ScheduledTaskSummary {
                id: format!("sched-{}", Uuid::new_v4()),
                next_run_at: Some("in 1h".to_owned()),
                ..Default::default()
            }
        });
        let thread_id = if input.unbind_thread || input.thread_mode.as_deref() == Some("new_thread") {
            None
        } else {
            before.thread_id
        };
        let gate_script = match input.gate_script {
            Some(next) => next,
            None => before.gate_script,
        };
        let saved = ScheduledTaskSummary {
            title: input.title,
            prompt: input.prompt,
            enabled: input.enabled,
            schedule: input.schedule,
            project_id: input.project_id,
            thread_id,
            thread_mode: input.thread_mode.or(before.thread_mode),
            send_mode: input.send_mode.or(before.send_mode),
            gate_script,
            workspace_strategy: input.workspace_strategy,
            model_selection: Some(input.model_selection),
            runtime_mode: input.runtime_mode,
            interaction_mode: input.interaction_mode,
            ..before
        };
        self.scheduled_tasks.insert(at.unwrap_or(0), saved);
    }

    /// The form keeps what was written until the server has the task.
    pub(super) fn finish_scheduled_task(&mut self, result: Result<(), String>) {
        // The form can be about another server's task by now.
        let was_saving = std::mem::take(&mut self.new_task.saving);
        match result {
            Ok(()) => {
                if was_saving {
                    self.new_task_form_open = false;
                    self.clear_task_form();
                }
                self.set_notice_banner("Scheduled task saved");
            }
            Err(error) => {
                if !was_saving || !self.new_task_form_open {
                    self.set_error_banner(error.clone());
                }
                if was_saving {
                    self.new_task.error = Some(error);
                }
            }
        }
    }

    pub fn run_scheduled_task_now(&mut self, id: String) {
        if self.connection.is_live() {
            if self.starting_tasks.insert(id.clone()) {
                let sent = self
                    .bridge
                    .as_ref()
                    .is_some_and(|bridge| bridge.try_send(ClientCommand::RunScheduledTaskNow(id.clone())));
                if !sent {
                    self.starting_tasks.remove(&id);
                    self.set_error_banner("Not connected to the server. Try starting the task again.");
                }
            }
        } else if let Some(t) = self.scheduled_tasks.iter_mut().find(|t| t.id == id) {
            t.run_count += 1;
            t.last_run_status = Some("succeeded".to_owned());
            self.notice_banner = Some(format!("Triggered \"{}\" (Demo)", t.title));
        }
    }

    pub(super) fn finish_starting_task(
        &mut self,
        id: &str,
        result: Result<Option<Box<ScheduledTaskSummary>>, String>,
    ) {
        self.starting_tasks.remove(id);
        match result {
            Ok(Some(task)) => {
                let title = task.title.clone();
                let status = task.last_run_status.clone();
                let run_error = task.last_run_error.clone();
                let queued = task.last_run_queued == Some(true);
                if let Some(slot) = self.scheduled_tasks.iter_mut().find(|t| t.id == task.id) {
                    *slot = *task;
                }
                if status.as_deref() == Some("failed") {
                    let detail = run_error
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("The run could not start.");
                    self.set_error_banner(format!("“{title}” failed to run: {detail}"));
                } else if queued {
                    self.set_notice_banner(format!("Queued “{title}”"));
                } else {
                    self.set_notice_banner(format!("Started “{title}”"));
                }
            }
            Ok(None) => self.set_notice_banner(
                match self.scheduled_tasks.iter().find(|t| t.id == id) {
                    Some(task) => format!("Started “{}”", task.title),
                    None => "Scheduled task started".to_owned(),
                },
            ),
            Err(error) => self.set_error_banner(error),
        }
    }

    pub(super) fn show_scheduled_tasks(&mut self, loaded: ScheduledTaskListResult) {
        self.scheduled_tasks = loaded.tasks;
        self.scheduled_tasks_zone = loaded.time_zone;
        self.scheduled_tasks_feed = FeedState::Ready;
        self.scheduled_tasks_subscribed = true;
        let tasks = &self.scheduled_tasks;
        self.task_drafts
            .retain(|id, _| id.as_ref().is_none_or(|id| tasks.iter().any(|t| &t.id == id)));
        if let Some(pending_id) = self.pending_open_scheduled_task.take()
            && self.active_tab == WorkspaceTab::Automations
            && self.can("orchestration:operate")
            && self.scheduled_tasks.iter().any(|t| t.id == pending_id)
        {
            self.edit_scheduled_task(&pending_id);
        }
        self.master_feed.bump();
        self.dock_badge_cache_key = None;
        self.sync_dock_badge();
    }

    /// Answers a workflow's question. A choice that needs a reason asks for one first.
    pub fn choose_workflow_answer(&mut self, run_id: String, name: String, choice: &WorkflowChoice) {
        if !choice.require_reason {
            self.answer_workflow_question(run_id, name, choice.value.clone());
            return;
        }
        let focus = workflow_reason_key(&run_id, &name);
        let reply = self.workflow_replies.entry((run_id, name)).or_default();
        if reply.sending.is_none() {
            reply.choice = Some(choice.value.clone());
            reply.error = None;
            self.pending_focus_key = Some(focus);
        }
    }

    /// Goes back to the choices. The reason stays for when one is picked again.
    pub fn cancel_workflow_reason(&mut self, run_id: &str, name: &str) {
        let key = (run_id.to_owned(), name.to_owned());
        if let Some(reply) = self.workflow_replies.get_mut(&key) {
            reply.choice = None;
            reply.error = None;
        }
    }

    /// Sends the answer, with its reason when the choice needs one.
    pub fn answer_workflow_question(&mut self, run_id: String, name: String, choice: String) {
        if !self.can("orchestration:operate") {
            return;
        }
        let needs_reason = self
            .workflows
            .questions
            .iter()
            .find(|q| q.run_id == run_id && q.name == name)
            .is_some_and(|q| q.ask().choices.iter().any(|c| c.value == choice && c.require_reason));
        let reply = self.workflow_replies.entry((run_id.clone(), name.clone())).or_default();
        if reply.sending.is_some() {
            return;
        }
        let reason = reply.reason.text.trim().to_owned();
        if needs_reason && reason.is_empty() {
            reply.choice = Some(choice);
            reply.error = Some("Enter a reason for this choice.".to_owned());
            return;
        }
        reply.sending = Some(choice.clone());
        reply.error = None;
        if self.connection.is_live() {
            let reason = needs_reason.then_some(reason);
            self.send_live(ClientCommand::AnswerWorkflowQuestion { run_id, name, choice, reason });
            return;
        }
        if let Some(run) = self.workflows.runs.iter_mut().find(|r| r.run_id == run_id) {
            run.status = "running".to_owned();
            run.detail = Some(format!("Answered: {choice}"));
        }
        self.finish_workflow_answer(run_id, name, Ok(()));
    }

    pub(super) fn finish_workflow_answer(
        &mut self,
        run_id: String,
        name: String,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                // The list that follows no longer has the question.
                self.workflows.questions.retain(|q| !(q.run_id == run_id && q.name == name));
                let reply = self.workflow_replies.remove(&(run_id, name));
                self.set_notice_banner(match reply.and_then(|r| r.sending) {
                    Some(choice) => format!("Answered the workflow with “{choice}”"),
                    None => "Answered the workflow".to_owned(),
                });
            }
            Err(error) => {
                let on_screen = self.active_tab == WorkspaceTab::Automations;
                if let Some(reply) = self.workflow_replies.get_mut(&(run_id, name)) {
                    reply.sending = None;
                    reply.error = Some(error.clone());
                }
                if !on_screen {
                    self.set_error_banner(error);
                }
            }
        }
    }

    pub fn rotate_scheduled_task_webhook_token(&mut self, id: String) {
        if !self.can("orchestration:operate") {
            return;
        }
        if self.connection.is_live() {
            if self.rotating_webhook_tasks.insert(id.clone()) {
                let sent = self.bridge.as_ref().is_some_and(|bridge| {
                    bridge.try_send(ClientCommand::RotateScheduledTaskWebhookToken(id.clone()))
                });
                if !sent {
                    self.rotating_webhook_tasks.remove(&id);
                    self.set_error_banner(
                        "Not connected to the server. Try rotating the webhook token again.",
                    );
                }
            }
        } else if let Some(task) = self.scheduled_tasks.iter_mut().find(|t| t.id == id) {
            if let Some(wh) = task.webhook.as_mut() {
                let suffix = Uuid::new_v4().simple().to_string();
                let short = &suffix[..12];
                wh.path = format!("/api/webhooks/{short}");
                wh.url = Some(format!("https://demo.t3.local/api/webhooks/{short}"));
            }
            self.set_notice_banner("Webhook token rotated (Demo)");
        }
    }

    pub(super) fn finish_rotate_webhook_token(
        &mut self,
        id: &str,
        result: Result<Box<ScheduledTaskSummary>, String>,
    ) {
        self.rotating_webhook_tasks.remove(id);
        match result {
            Ok(task) => {
                if let Some(slot) = self.scheduled_tasks.iter_mut().find(|t| t.id == task.id) {
                    *slot = *task;
                }
                self.set_notice_banner("Webhook token rotated");
            }
            Err(error) => self.set_error_banner(error),
        }
    }

    pub fn toggle_webhook_deliveries(&mut self, id: String) {
        if self.webhook_deliveries_task.as_deref() == Some(id.as_str()) {
            self.webhook_deliveries_task = None;
            self.webhook_deliveries.clear();
            self.webhook_deliveries_loading = false;
            self.webhook_deliveries_error = None;
            self.selected_webhook_delivery_id = None;
            self.selected_webhook_delivery = None;
            self.selected_webhook_delivery_loading = false;
            return;
        }
        self.webhook_deliveries_task = Some(id.clone());
        self.webhook_deliveries.clear();
        self.webhook_deliveries_error = None;
        self.selected_webhook_delivery_id = None;
        self.selected_webhook_delivery = None;
        self.selected_webhook_delivery_loading = false;
        self.refresh_webhook_deliveries(id);
    }

    pub fn refresh_webhook_deliveries(&mut self, id: String) {
        if self.connection.is_live() {
            self.webhook_deliveries_loading = true;
            self.webhook_deliveries_error = None;
            let sent = self.bridge.as_ref().is_some_and(|bridge| {
                bridge.try_send(ClientCommand::ListScheduledTaskWebhookDeliveries(id))
            });
            if !sent {
                self.webhook_deliveries_loading = false;
                self.webhook_deliveries_error =
                    Some("Not connected to the server.".to_owned());
            }
        } else {
            self.webhook_deliveries_loading = false;
            self.webhook_deliveries_error = None;
        }
    }

    pub fn select_webhook_delivery(&mut self, task_id: String, delivery_id: String) {
        if self.selected_webhook_delivery_id.as_deref() == Some(delivery_id.as_str()) {
            self.selected_webhook_delivery_id = None;
            self.selected_webhook_delivery = None;
            self.selected_webhook_delivery_loading = false;
            return;
        }
        self.selected_webhook_delivery_id = Some(delivery_id.clone());
        self.selected_webhook_delivery = None;
        if self.connection.is_live() {
            self.selected_webhook_delivery_loading = true;
            let sent = self.bridge.as_ref().is_some_and(|bridge| {
                bridge.try_send(ClientCommand::GetScheduledTaskWebhookDelivery {
                    id: task_id,
                    delivery_id,
                })
            });
            if !sent {
                self.selected_webhook_delivery_loading = false;
                self.set_error_banner("Not connected to the server.");
            }
        } else {
            self.selected_webhook_delivery_loading = false;
        }
    }

    pub(super) fn finish_webhook_deliveries_loaded(
        &mut self,
        id: &str,
        result: Result<Vec<crate::protocol::ScheduledTaskWebhookDeliverySummary>, String>,
    ) {
        if self.webhook_deliveries_task.as_deref() != Some(id) {
            return;
        }
        self.webhook_deliveries_loading = false;
        match result {
            Ok(deliveries) => {
                self.webhook_deliveries = deliveries;
                self.webhook_deliveries_error = None;
            }
            Err(error) => {
                self.webhook_deliveries_error = Some(error);
            }
        }
    }

    pub(super) fn finish_webhook_delivery_loaded(
        &mut self,
        id: &str,
        delivery_id: &str,
        result: Result<Box<crate::protocol::ScheduledTaskWebhookDelivery>, String>,
    ) {
        if self.webhook_deliveries_task.as_deref() != Some(id)
            || self.selected_webhook_delivery_id.as_deref() != Some(delivery_id)
        {
            return;
        }
        self.selected_webhook_delivery_loading = false;
        match result {
            Ok(delivery) => {
                self.selected_webhook_delivery = Some(*delivery);
            }
            Err(error) => {
                self.set_error_banner(error);
            }
        }
    }

    pub fn toggle_workflow_definitions(&mut self) {
        self.workflow_defs.open = !self.workflow_defs.open;
        if self.workflow_defs.open && self.workflow_defs.data.is_none() && !self.workflow_defs.loading
        {
            self.load_workflow_definitions();
        }
    }

    pub fn load_workflow_definitions(&mut self) {
        if self.connection.is_live() {
            if !self.can("filesystem:read") {
                self.workflow_defs.loading = false;
                self.workflow_defs.error = Some(
                    "Your permissions on this server don’t allow reading workflow definitions."
                        .to_owned(),
                );
                return;
            }
            self.workflow_defs.loading = true;
            self.workflow_defs.error = None;
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|b| b.try_send(ClientCommand::LoadWorkflowDefinitions));
            if !sent {
                self.workflow_defs.loading = false;
                self.workflow_defs.error = Some("Not connected to the server.".to_owned());
            }
        } else if self.bridge.is_none() {
            let demo = WorkflowDefinitionFiles {
                directory: "~/.t3/workflows".to_owned(),
                single: false,
                files: vec![WorkflowDefinitionFile {
                    name: "release-gate.ts".to_owned(),
                    source: "// Demo workflow definition\nexport default defineWorkflow({\n  name: \"release-gate\",\n  version: 1,\n});\n".to_owned(),
                    workflows: vec!["release-gate@1".to_owned()],
                    problems: Vec::new(),
                }],
                problems: Vec::new(),
                revision: 1,
                problem: None,
            };
            self.finish_workflow_definitions_loaded(Ok(Box::new(demo)));
        } else {
            self.workflow_defs.loading = false;
            self.workflow_defs.error = Some("Not connected to the server.".to_owned());
        }
    }

    pub fn select_workflow_definition_file(&mut self, name: String) {
        if self.workflow_defs.selected_file.as_deref() == Some(name.as_str()) {
            return;
        }
        let source = self
            .workflow_defs
            .data
            .as_ref()
            .and_then(|d| d.files.iter().find(|f| f.name == name))
            .map(|f| f.source.clone())
            .unwrap_or_default();
        self.workflow_defs.selected_file = Some(name);
        self.workflow_defs.editor = TextEdit::new(source);
        self.workflow_defs.save_problems.clear();
        self.workflow_defs.error = None;
    }

    pub fn create_workflow_definition_file(&mut self) {
        if self.workflow_defs.data.as_ref().is_some_and(|d| d.single) {
            self.workflow_defs.error =
                Some("This server uses a single workflow definition file.".to_owned());
            return;
        }
        let name = self.workflow_defs.new_file_name.text.trim().to_owned();
        if name.is_empty() {
            self.workflow_defs.error = Some("Enter a file name, like triage.ts.".to_owned());
            return;
        }
        // Mirror upstream `DEFINITION_FILE = /^[A-Za-z0-9_][\w.-]*\.(ts|mts|js|mjs)$/`
        // (`apps/server/src/workflows/WorkflowRuntime.ts:55`).
        if !is_valid_workflow_definition_filename(&name) {
            self.workflow_defs.error = Some(
                "Use a file name like triage.ts (letters, digits, _, ., - ending in .ts, .mts, .js, or .mjs)."
                    .to_owned(),
            );
            return;
        }
        self.workflow_defs.new_file_name = TextEdit::new("");
        self.workflow_defs.selected_file = Some(name.clone());
        let existing = self
            .workflow_defs
            .data
            .as_ref()
            .and_then(|d| d.files.iter().find(|f| f.name == name))
            .map(|f| f.source.clone());
        self.workflow_defs.editor = TextEdit::new(existing.unwrap_or_default());
        self.workflow_defs.save_problems.clear();
        self.workflow_defs.error = None;
    }

    pub fn save_workflow_definition(&mut self) {
        if !self.can("terminal:operate")
            || self.workflow_defs.saving
            || self.workflow_defs.deleting
        {
            return;
        }
        let Some(name) = self.workflow_defs.selected_file.clone() else {
            return;
        };
        let source = self.workflow_defs.editor.text.clone();
        if self.connection.is_live() {
            self.workflow_defs.saving = true;
            self.workflow_defs.pending_save_source = Some((name.clone(), source.clone()));
            self.workflow_defs.error = None;
            let sent = self.bridge.as_ref().is_some_and(|b| {
                b.try_send(ClientCommand::SaveWorkflowDefinition {
                    name: name.clone(),
                    source: source.clone(),
                })
            });
            if !sent {
                self.workflow_defs.saving = false;
                self.workflow_defs.pending_save_source = None;
                self.workflow_defs.error =
                    Some("Not connected to the server. Try saving again.".to_owned());
            }
        } else if self.bridge.is_none() {
            if let Some(defs) = self.workflow_defs.data.as_mut() {
                if let Some(file) = defs.files.iter_mut().find(|f| f.name == name) {
                    file.source = source;
                } else {
                    defs.files.push(WorkflowDefinitionFile {
                        name: name.clone(),
                        source,
                        workflows: Vec::new(),
                        problems: Vec::new(),
                    });
                }
                defs.revision += 1;
            }
            self.workflow_defs.save_problems.clear();
            self.set_notice_banner(format!("Saved {name} (Demo)"));
        } else {
            self.workflow_defs.error =
                Some("Not connected to the server. Try saving again.".to_owned());
        }
    }

    pub fn delete_workflow_definition(&mut self, name: String) {
        if !self.can("terminal:operate")
            || self.workflow_defs.saving
            || self.workflow_defs.deleting
        {
            return;
        }
        if self.workflow_defs.data.as_ref().is_some_and(|d| d.single) {
            return;
        }
        if self.connection.is_live() {
            self.workflow_defs.deleting = true;
            self.workflow_defs.error = None;
            let sent = self
                .bridge
                .as_ref()
                .is_some_and(|b| b.try_send(ClientCommand::DeleteWorkflowDefinition { name }));
            if !sent {
                self.workflow_defs.deleting = false;
                self.workflow_defs.error =
                    Some("Not connected to the server. Try deleting again.".to_owned());
            }
        } else if self.bridge.is_none() {
            if let Some(defs) = self.workflow_defs.data.as_mut() {
                defs.files.retain(|f| f.name != name);
                defs.revision += 1;
                let next = defs.files.first().map(|f| (f.name.clone(), f.source.clone()));
                if let Some((next_name, next_src)) = next {
                    self.workflow_defs.selected_file = Some(next_name);
                    self.workflow_defs.editor = TextEdit::new(next_src);
                } else {
                    self.workflow_defs.selected_file = None;
                    self.workflow_defs.editor = TextEdit::new("");
                }
            }
            self.set_notice_banner(format!("Deleted {name} (Demo)"));
        } else {
            self.workflow_defs.error =
                Some("Not connected to the server. Try deleting again.".to_owned());
        }
    }

    pub(super) fn finish_workflow_definitions_loaded(
        &mut self,
        result: Result<Box<WorkflowDefinitionFiles>, String>,
    ) {
        self.workflow_defs.loading = false;
        match result {
            Ok(defs) => {
                let was_dirty = self.workflow_defs.is_dirty();
                let prev_selected = self.workflow_defs.selected_file.clone();
                // Keep `prev_selected` while the editor has unsaved changes — even when it is a
                // newly created file not yet on the server — so reloading never re-points Save at
                // another file.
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
                        self.workflow_defs.editor = TextEdit::new(file.source.clone());
                    } else if next_selected.is_none() {
                        self.workflow_defs.editor = TextEdit::new("");
                    }
                }
                self.workflow_defs.selected_file = next_selected;
                self.workflow_defs.data = Some(*defs);
                self.workflow_defs.error = None;
            }
            Err(error) => {
                self.workflow_defs.error = Some(error);
            }
        }
    }

    pub(super) fn finish_workflow_definition_saved(
        &mut self,
        name: String,
        result: Result<WorkflowDefinitionChangeResult, String>,
    ) {
        self.workflow_defs.saving = false;
        let saved_source = self
            .workflow_defs
            .pending_save_source
            .take()
            .filter(|(n, _)| n == &name)
            .map(|(_, src)| src);
        match result {
            Ok(res) if !res.changed => {
                self.workflow_defs.save_problems = res.problems.clone();
                let detail = res
                    .problems
                    .first()
                    .map(|p| p.message.clone())
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| format!("The server refused to save {name}."));
                self.workflow_defs.error = Some(detail);
            }
            Ok(res) => {
                self.workflow_defs.save_problems = res.problems.clone();
                self.workflow_defs.error = None;
                if let Some(defs) = self.workflow_defs.data.as_mut()
                    && let Some(source) = saved_source
                {
                    if let Some(file) = defs.files.iter_mut().find(|f| f.name == name) {
                        file.source = source;
                    } else {
                        defs.files.push(WorkflowDefinitionFile {
                            name: name.clone(),
                            source,
                            workflows: Vec::new(),
                            problems: res.problems.clone(),
                        });
                    }
                }
                if res.problems.is_empty() {
                    self.set_notice_banner(format!("Saved workflow definition {name}"));
                } else {
                    self.set_notice_banner(format!(
                        "Saved {name} with {} problem{}",
                        res.problems.len(),
                        if res.problems.len() == 1 { "" } else { "s" }
                    ));
                }
                if self.connection.is_live() {
                    self.load_workflow_definitions();
                }
            }
            Err(error) => {
                self.workflow_defs.error = Some(error);
            }
        }
    }

    pub(super) fn finish_workflow_definition_deleted(
        &mut self,
        name: String,
        result: Result<WorkflowDefinitionChangeResult, String>,
    ) {
        self.workflow_defs.deleting = false;
        match result {
            Ok(res) if !res.changed => {
                self.workflow_defs.save_problems = res.problems.clone();
                let detail = res
                    .problems
                    .first()
                    .map(|p| p.message.clone())
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| format!("The server refused to delete {name}."));
                self.workflow_defs.error = Some(detail);
            }
            Ok(res) => {
                self.workflow_defs.save_problems = res.problems;
                self.workflow_defs.error = None;
                if let Some(defs) = self.workflow_defs.data.as_mut() {
                    defs.files.retain(|f| f.name != name);
                    if self.workflow_defs.selected_file.as_deref() == Some(name.as_str()) {
                        let next = defs.files.first().map(|f| (f.name.clone(), f.source.clone()));
                        if let Some((next_name, next_src)) = next {
                            self.workflow_defs.selected_file = Some(next_name);
                            self.workflow_defs.editor = TextEdit::new(next_src);
                        } else {
                            self.workflow_defs.selected_file = None;
                            self.workflow_defs.editor = TextEdit::new("");
                        }
                    }
                }
                self.set_notice_banner(format!("Deleted workflow definition {name}"));
                if self.connection.is_live() {
                    self.load_workflow_definitions();
                }
            }
            Err(error) => {
                self.workflow_defs.error = Some(error);
            }
        }
    }

    /// Forgets the workflows and tasks that a server listed. What is written in the form stays.
    pub(super) fn reset_automations(&mut self, preserve_dirty_workflow_defs: bool) {
        self.workflows = WorkflowRunsSnapshot::default();
        self.workflows_feed = FeedState::Loading;
        self.workflow_replies.clear();
        if preserve_dirty_workflow_defs && self.workflow_defs.is_dirty() {
            self.workflow_defs.loading = false;
            self.workflow_defs.saving = false;
            self.workflow_defs.deleting = false;
            self.workflow_defs.pending_save_source = None;
            self.workflow_defs.error = None;
        } else {
            self.workflow_defs = WorkflowDefinitionsState::default();
        }
        self.scheduled_tasks.clear();
        self.scheduled_tasks_feed = FeedState::Loading;
        self.scheduled_tasks_subscribed = false;
        self.scheduled_tasks_zone = None;
        self.pending_open_scheduled_task = None;
        self.starting_tasks.clear();
        self.rotating_webhook_tasks.clear();
        self.webhook_deliveries_task = None;
        self.webhook_deliveries.clear();
        self.webhook_deliveries_loading = false;
        self.webhook_deliveries_error = None;
        self.selected_webhook_delivery_id = None;
        self.selected_webhook_delivery = None;
        self.selected_webhook_delivery_loading = false;
    }

    /// Drops the changes to tasks of a server that was left. A new task that was being written
    /// stays, as it can go to the next one.
    pub(super) fn forget_task_edits(&mut self) {
        self.task_drafts.retain(|id, _| id.is_none());
        if self.new_task.editing.is_some() {
            self.new_task_form_open = false;
            self.clear_task_form();
        }
    }
}

/// The key of the field that takes the reason for an answer.
pub fn workflow_reason_key(run_id: &str, name: &str) -> String {
    format!("wf-reason/{run_id}/{name}")
}

/// What the tester on the Automations page starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HubTestPreset {
    Alert,
    Deploy,
    PrCheck,
    Resolve,
}

impl HubTestPreset {
    pub const ALL: [Self; 4] = [Self::Alert, Self::Deploy, Self::PrCheck, Self::Resolve];

    /// The name in element keys.
    pub fn name(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Deploy => "deploy",
            Self::PrCheck => "pr-check",
            Self::Resolve => "resolve",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Alert => "Push alert",
            Self::Deploy => "Push deploy",
            Self::PrCheck => "PR check",
            Self::Resolve => "Resolve key",
        }
    }

    fn json(self) -> &'static str {
        match self {
            Self::Alert => {
                r#"{
  "key": "test:alert",
  "level": "decide",
  "source": "monitor",
  "badge": "Alert",
  "title": "Error rate is above 2%",
  "summary": "A test from r3’s Automations page",
  "prompt": "Find out why the error rate went up."
}"#
            }
            Self::Deploy => {
                r#"{
  "key": "test:deploy",
  "level": "unread",
  "source": "deploys",
  "badge": "Live",
  "title": "Deployed to production",
  "summary": "A test from r3’s Automations page"
}"#
            }
            Self::PrCheck => {
                r#"{
  "key": "test:checks",
  "level": "unread",
  "source": "github",
  "badge": "CI failed",
  "title": "Check failed on #412",
  "summary": "A test from r3’s Automations page",
  "repo": "acme/api",
  "pr": 412
}"#
            }
            Self::Resolve => {
                r#"{
  "action": "resolve",
  "key": "test:alert",
  "summary": "Handled"
}"#
            }
        }
    }
}

/// Trying `r3 hub` out from the Automations page.
#[derive(Clone, Debug)]
pub struct HubTester {
    pub is_open: bool,
    pub shows_guide: bool,
    pub preset: HubTestPreset,
    pub json: TextEdit,
    /// What the last run did, or why it couldn't.
    pub result: Option<Result<String, String>>,
}

impl Default for HubTester {
    fn default() -> Self {
        let preset = HubTestPreset::Alert;
        Self {
            is_open: false,
            shows_guide: false,
            preset,
            json: TextEdit::new(preset.json()),
            result: None,
        }
    }
}

impl AppState {
    pub fn pick_hub_test(&mut self, preset: HubTestPreset) {
        self.hub_tester.preset = preset;
        self.hub_tester.json = TextEdit::new(preset.json());
        self.hub_tester.result = None;
    }

    /// The commands that do what the tester's JSON does.
    pub fn hub_test_commands(&self) -> Result<Vec<String>, String> {
        let events = parse_payload(&self.hub_tester.json.text)?;
        Ok(events.iter().map(cli_command).collect())
    }

    /// Does what the command would do, right here.
    pub fn run_hub_test(&mut self) {
        let events = match parse_payload(&self.hub_tester.json.text) {
            Ok(events) => events,
            Err(error) => {
                self.hub_tester.result = Some(Err(error));
                return;
            }
        };
        let is_push = events.iter().any(|e| e.action == CustomEventAction::Upsert);
        let landed = events
            .iter()
            .find(|e| e.action == CustomEventAction::Upsert)
            .map(|e| self.hub_source_route(&source_of(e)).and_then(HubRoute::level).unwrap_or(e.level));
        let applied = self.push_hub_custom_events(events, None);
        self.master_feed.flush(true);
        self.hub_tester.result = Some(match (applied, is_push) {
            (0, true) => Err("Nothing went to Hub: events from this source are off.".to_owned()),
            (0, false) => Err("Nothing in Hub has that key. Push it first.".to_owned()),
            (_, true) => Ok(match landed.unwrap_or_default() {
                CustomEventLevel::Decide => "It is in Hub, under Needs you.",
                CustomEventLevel::Unread => "It is in Hub’s stream.",
                CustomEventLevel::Receipt => "It is with Hub’s quiet receipts.",
            }
            .to_owned()),
            (_, false) => Ok("Done. Hub moved it out of the way.".to_owned()),
        });
    }
}

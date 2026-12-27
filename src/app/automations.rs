#![forbid(unsafe_code)]

//! The form for a scheduled task, starting one, and answers to what a workflow asks.

use super::*;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::client::{ClientCommand, ScheduledTaskInput, build_launch_workspace_strategy};
use crate::protocol::{ScheduledTaskListResult, ServerProviderModel, WorkflowChoice};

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

/// When a task runs, as the form asks for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskRepeat {
    #[default]
    Interval,
    Daily,
    Weekly,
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
    pub project_id: Option<String>,
    pub model: Option<ModelSelection>,
    pub project_menu_open: bool,
    pub model_menu_open: bool,
    pub workspace: TaskWorkspace,
    pub access: Option<String>,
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
            project_id: None,
            model: None,
            project_menu_open: false,
            model_menu_open: false,
            workspace: TaskWorkspace::default(),
            access: None,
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

impl TaskForm {
    /// The form filled in with what `task` is now.
    pub fn for_task(task: &ScheduledTaskSummary) -> Self {
        let mut form = Self {
            title: TextEdit::new(task.title.clone()),
            prompt: TextEdit::new(task.prompt.clone()),
            repeats: TaskRepeat::Kept,
            project_id: Some(task.project_id.clone()),
            workspace: TaskWorkspace::of(&task.workspace_strategy),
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
            || self.project_id != was.project_id
            || self.workspace != was.workspace
            || self.model.is_some()
            || self.access.is_some()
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
        let project = self.new_task_project();
        [
            self.new_task.model.as_ref(),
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
    /// project unbinds it on the server, matching `ScheduledTaskService.ts`).
    pub fn edited_task_bound_thread_id(&self) -> Option<&str> {
        let task = self.new_task.editing.as_deref()?;
        if self.new_task.project_id.as_deref() != Some(task.project_id.as_str()) {
            return None;
        }
        task.bound_thread_id()
    }

    /// The bound thread shell for the edited task, if it is loaded in memory.
    pub fn edited_task_bound_thread(&self) -> Option<&ThreadShell> {
        self.edited_task_bound_thread_id().and_then(|tid| self.thread_by_id(tid))
    }

    /// What the task's agent may do without asking.
    pub fn new_task_access(&self) -> &str {
        self.new_task.access.as_deref().unwrap_or_else(|| self.default_task_access())
    }

    fn default_task_access(&self) -> &str {
        self.new_task
            .editing
            .as_deref()
            .map(|task| task.runtime_mode.as_str())
            .filter(|mode| !mode.is_empty())
            .unwrap_or(&self.new_thread_runtime_mode)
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
                tx.scroll_into_view(format!("sched-{id}"));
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

    fn save_demo_task(&mut self, input: ScheduledTaskInput) {
        let at = self.scheduled_tasks.iter().position(|t| Some(&t.id) == input.id.as_ref());
        let before = at.map(|i| self.scheduled_tasks.remove(i)).unwrap_or_else(|| {
            ScheduledTaskSummary {
                id: format!("sched-{}", Uuid::new_v4()),
                next_run_at: Some("in 1h".to_owned()),
                ..Default::default()
            }
        });
        let saved = ScheduledTaskSummary {
            title: input.title,
            prompt: input.prompt,
            enabled: input.enabled,
            schedule: input.schedule,
            project_id: input.project_id,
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

    /// Forgets the workflows and tasks that a server listed. What is written in the form stays.
    pub(super) fn reset_automations(&mut self) {
        self.workflows = WorkflowRunsSnapshot::default();
        self.workflows_feed = FeedState::Loading;
        self.workflow_replies.clear();
        self.scheduled_tasks.clear();
        self.scheduled_tasks_feed = FeedState::Loading;
        self.scheduled_tasks_subscribed = false;
        self.scheduled_tasks_zone = None;
        self.pending_open_scheduled_task = None;
        self.starting_tasks.clear();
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

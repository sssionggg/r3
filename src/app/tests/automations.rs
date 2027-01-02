#![forbid(unsafe_code)]

//! A scheduled task is changed without losing what the form doesn't show, runs with the access and
//! in the place that were picked, and doesn't lose what was written while it is on its way.

use std::sync::mpsc::Receiver;

use serde_json::{Value, json};

use super::integrity::{apply, click, commands, live, reads, settle};
use super::*;
use crate::app::automations::parse_time_of_day;
use crate::client::{ClientCommand, ScheduledTaskInput};
use crate::protocol::ScheduledTaskListResult;

const TASK: &str = "sched-2";

/// The page with the demo's tasks on it, after `set_up`.
fn page(set_up: impl FnOnce(&mut AppState)) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.switch_tab(WorkspaceTab::Automations);
    set_up(&mut state);
    let mut rt = Runtime::new(state, view, (1360.0, 1300.0), Env::new(true, 1.0));
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    commands(&sent);
    (rt, sent)
}

fn task(state: &mut AppState) -> &mut ScheduledTaskSummary {
    state.scheduled_tasks.iter_mut().find(|t| t.id == TASK).expect("a demo task")
}

fn edit(id: &str) -> String {
    format!("sched-edit/{id}")
}

fn saved(sent: &Receiver<ClientCommand>) -> Vec<ScheduledTaskInput> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SaveScheduledTask(task) => Some(*task),
            _ => None,
        })
        .collect()
}

/// Presses Create or Save, and what that sends.
fn save(rt: &mut Runtime<AppState>, sent: &Receiver<ClientCommand>) -> ScheduledTaskInput {
    click(rt, "sched-create-btn");
    let mut sent = saved(sent);
    assert_eq!(sent.len(), 1, "it goes out once");
    sent.remove(0)
}

fn finish(rt: &mut Runtime<AppState>, result: Result<(), &str>) {
    apply(rt, ClientEvent::ScheduledTaskSaved(result.map_err(str::to_owned)));
}

fn write_new(rt: &mut Runtime<AppState>) {
    click(rt, "sched-new-btn");
    rt.update(|s, _| {
        s.new_task.title = TextEdit::new("Nightly lint");
        s.new_task.prompt = TextEdit::new("Run the linter");
    });
    settle(rt);
}

fn escape(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent::from(Key::Escape));
    settle(rt);
}

fn is_disabled(rt: &Runtime<AppState>, key: &str) -> bool {
    let found = rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    found.unwrap_or_else(|| panic!("{key} is on screen")).disabled
}

#[test]
fn a_task_is_changed_where_it_is_listed() {
    let (mut rt, sent) = page(|_| {});
    let at = rect_of(&rt, "sched/sched-2").unwrap().1;
    click(&mut rt, &edit(TASK));
    assert!(rt.find("sched/sched-2").is_none(), "the form is in its place");
    assert!((rect_of(&rt, "sched-new-form").unwrap().1 - at).abs() < 1.0);
    assert!(rt.find("sched/sched-1").is_some());

    // It says what the task is now.
    let form = &rt.state.new_task;
    assert_eq!(form.title.text, "Hourly Relay Health Check");
    assert_eq!(form.prompt.text, "Inspect relay latency and QUIC reconnect counts.");
    assert_eq!((form.repeats, form.minutes.text.as_str()), (TaskRepeat::Interval, "60"));
    assert_eq!(rt.state.new_task_project().unwrap().id, "proj-connect");
    assert_eq!(rt.state.new_task_workspace(), TaskWorkspace::Worktree);
    assert_eq!(rt.state.new_task_access(), "full-access");
    assert_eq!(rt.state.new_task_model().unwrap().model, "gpt-5.4");
    assert!(!rt.state.new_task_enabled());
    assert!(!reads(&rt, "Changes not saved") && reads(&rt, "Save changes"));

    rt.update(|s, _| s.new_task.title = TextEdit::new("Relay health"));
    click(&mut rt, "sched-new-enabled");
    assert!(reads(&rt, "Changes not saved"));
    let task = save(&mut rt, &sent);
    assert_eq!(task.id.as_deref(), Some(TASK));
    assert_eq!((task.title.as_str(), task.enabled), ("Relay health", true));
    assert_eq!(task.schedule, json!({ "type": "interval", "everyMs": 3_600_000 }));
    assert_eq!(
        task.workspace_strategy,
        json!({ "type": "worktree", "baseRef": "main", "startFromOrigin": true })
    );

    finish(&mut rt, Ok(()));
    assert!(!rt.state.new_task_form_open);
    assert!(rt.find("sched/sched-2").is_some());
    click(&mut rt, "sched-new-btn");
    assert_eq!(rt.state.new_task.title.text, "", "a new task starts empty");
    assert!(rt.state.new_task.editing.is_none());
}

#[test]
fn what_the_form_cannot_write_is_sent_back_as_it_was() {
    let webhook = json!({ "type": "webhook", "signature": { "header": "X-Sig" } });
    let path = format!("/w/{}", "relay-".repeat(40));
    let place = json!({ "type": "existing_worktree", "worktreePath": path, "branch": "r" });
    let mut model = crate::protocol::ModelSelection::new("gone", "retired-1");
    model.options = Some(json!([{ "id": "effort", "value": "high" }]));
    let (mut rt, sent) = page(|s| {
        let task = task(s);
        task.schedule = webhook.clone();
        task.workspace_strategy = place.clone();
        task.model_selection = Some(model.clone());
        task.runtime_mode = "auto-accept-edits".to_owned();
        task.interaction_mode = "plan".to_owned();
    });
    click(&mut rt, &edit(TASK));
    assert!(reads(&rt, "On a webhook") && reads(&rt, "/w/relay"));
    let (x, _, w, _) = rect_of(&rt, "sched-new-workspace").unwrap();
    let (form_x, _, form_w, _) = rect_of(&rt, "sched-new-form").unwrap();
    assert!(x + w <= form_x + form_w, "a long path stays in the form");
    assert!(rt.find("sched-access/auto-accept-edits").is_some());
    rt.update(|s, _| s.new_task.prompt = TextEdit::new("Inspect the relay"));
    settle(&mut rt);
    let sent_back = save(&mut rt, &sent);
    assert_eq!(sent_back.prompt, "Inspect the relay");
    assert_eq!(sent_back.schedule, webhook);
    assert_eq!(sent_back.workspace_strategy, place);
    assert_eq!(sent_back.model_selection, model, "with its options, though no provider has it");
    assert_eq!(sent_back.runtime_mode, "auto-accept-edits");
    assert_eq!(sent_back.interaction_mode, "plan");
    finish(&mut rt, Err("Later"));

    // Its worktree is of its project. Elsewhere it can't run there.
    rt.update(|s, _| s.new_task.project_id = Some("proj-t3code".to_owned()));
    settle(&mut rt);
    assert!(rt.find("sched-workspace/kept").is_none());
    let moved = save(&mut rt, &sent);
    assert_eq!(moved.project_id, "proj-t3code");
    assert_eq!(moved.workspace_strategy, json!({ "type": "root" }));
}

#[test]
fn a_task_stays_in_its_project_when_that_is_not_there() {
    let (mut rt, sent) = page(|s| task(s).project_id = "proj-gone".to_owned());
    click(&mut rt, &edit(TASK));
    assert!(rt.state.new_task_project().is_none(), "another one is up to the user");
    assert!(is_disabled(&rt, "sched-create-btn"));
    rt.update(|s, _| s.save_scheduled_task());
    assert!(saved(&sent).is_empty());
}

#[test]
fn times_of_day_are_read_as_the_server_reads_them() {
    let right = [("09:00", "09:00"), ("9:05", "09:05"), (" 23:59 ", "23:59"), ("0:00", "00:00")];
    for (typed, time) in right {
        assert_eq!(parse_time_of_day(typed).as_deref(), Ok(time));
    }
    for wrong in [
        "", "9", "24:00", "12:60", "12:5", "012:30", "9:00 am", "-1:00", "+9:00", ":30", "9:",
        "9:00:00",
    ] {
        assert!(parse_time_of_day(wrong).is_err(), "{wrong:?} is no time");
    }
}

#[test]
fn a_task_runs_daily_or_on_the_days_that_are_picked() {
    let (mut rt, sent) = page(|s| s.scheduled_tasks_zone = Some("Europe/Paris".to_owned()));
    write_new(&mut rt);
    assert!(rt.find("sched-new-minutes").is_some() && rt.find("sched-new-time").is_none());

    click(&mut rt, "sched-repeat/daily");
    assert!(rt.find("sched-new-minutes").is_none() && rt.find("sched-new-days").is_none());
    assert!(reads(&rt, "server time (Europe/Paris)"), "the server's clock counts, not this one");
    rt.update(|s, _| s.new_task.time = TextEdit::new("7:30"));
    settle(&mut rt);
    let daily = save(&mut rt, &sent);
    assert_eq!(daily.id, None);
    assert_eq!(daily.schedule, json!({ "type": "fixed_time", "timeOfDay": "07:30" }));
    finish(&mut rt, Err("Later"));

    click(&mut rt, "sched-repeat/weekly");
    let schedule = |rt: &Runtime<AppState>| rt.state.new_task.schedule();
    let on = |days: Value| {
        Ok(json!({ "type": "fixed_time", "timeOfDay": "07:30", "weekdays": days }))
    };
    assert_eq!(schedule(&rt), on(json!([1])));
    click(&mut rt, "sched-day/1");
    assert!(reads(&rt, "Pick at least one day.") && is_disabled(&rt, "sched-create-btn"));
    click(&mut rt, "sched-day/6");
    click(&mut rt, "sched-day/0");
    assert_eq!(save(&mut rt, &sent).schedule, on(json!([0, 6])).unwrap(), "Sunday is 0");
    finish(&mut rt, Err("Later"));

    for day in 1..6 {
        click(&mut rt, &format!("sched-day/{day}"));
    }
    let every_day = json!({ "type": "fixed_time", "timeOfDay": "07:30" });
    assert_eq!(schedule(&rt), Ok(every_day), "all days are written as none");

    rt.update(|s, _| s.new_task.time = TextEdit::new("noon"));
    settle(&mut rt);
    assert!(rt.find("sched-new-error").is_some() && is_disabled(&rt, "sched-create-btn"));
}

#[test]
fn a_task_on_some_days_opens_with_those_days() {
    let opened = |schedule: Value| {
        let (mut rt, _) = page(|s| task(s).schedule = schedule);
        click(&mut rt, &edit(TASK));
        assert!(!rt.state.new_task.is_changed());
        rt.state.new_task.clone()
    };
    let form = opened(json!({ "type": "fixed_time", "timeOfDay": "9:05", "weekdays": [1, 3] }));
    assert_eq!((form.repeats, form.time.text.as_str()), (TaskRepeat::Weekly, "09:05"));
    assert_eq!(form.weekdays, [false, true, false, true, false, false, false]);
    assert_eq!(
        opened(json!({ "type": "fixed_time", "timeOfDay": "18:00" })).repeats,
        TaskRepeat::Daily
    );
    // The form counts whole minutes, so these stay as they are.
    let odd = json!({ "type": "interval", "everyMs": 90_000 });
    let form = opened(odd.clone());
    assert_eq!((form.repeats, form.schedule()), (TaskRepeat::Kept, Ok(odd)));
}

#[test]
fn access_and_place_are_picked_and_full_access_warns() {
    let (mut rt, sent) = page(|s| s.new_thread_runtime_mode = "approval-required".to_owned());
    write_new(&mut rt);
    assert!(rt.find("sched-access-warning").is_none());
    assert_eq!(rt.state.new_task_access(), "approval-required", "as new threads are set to");
    assert!(rt.find("sched-access/auto-accept-edits").is_none());

    // What was picked holds, also when new threads get more access later.
    click(&mut rt, "sched-access/approval-required");
    rt.update(|s, _| s.new_thread_runtime_mode = "full-access".to_owned());
    settle(&mut rt);
    assert_eq!(rt.state.new_task_access(), "approval-required");

    click(&mut rt, "sched-access/full-access");
    assert!(rt.find("sched-access-warning").is_some());
    assert!(reads(&rt, "without asking you"));
    let task = save(&mut rt, &sent);
    assert_eq!(task.runtime_mode, "full-access");
    assert_eq!(task.workspace_strategy, json!({ "type": "root" }));
    finish(&mut rt, Err("Later"));

    click(&mut rt, "sched-access/auto");
    assert!(rt.find("sched-access-warning").is_none());
    click(&mut rt, "sched-workspace/worktree");
    let task = save(&mut rt, &sent);
    assert_eq!(task.runtime_mode, "auto");
    assert_eq!(task.workspace_strategy["type"], "worktree");
    let base = task.workspace_strategy["baseRef"].as_str().expect("the server needs one");
    assert!(!base.is_empty());
}

#[test]
fn nothing_in_the_form_changes_while_it_is_on_its_way() {
    let (mut rt, sent) = page(|_| {});
    write_new(&mut rt);
    click(&mut rt, "sched-repeat/weekly");
    let task = save(&mut rt, &sent);
    assert!(is_disabled(&rt, "sched-day/2") && is_disabled(&rt, "sched-create-btn"));
    for key in [
        "sched-new-title",
        "sched-new-prompt",
        "sched-new-time",
        "sched-day/2",
        "sched-repeat/daily",
        "sched-workspace/worktree",
        "sched-access/full-access",
        "sched-new-project-trigger",
        "sched-new-model-trigger",
    ] {
        click(&mut rt, key);
        rt.key(KeyEvent::from(Key::Text("x".to_owned())));
    }
    let form = &rt.state.new_task;
    assert!(!form.menu_open());
    assert_eq!(form.title.text, "Nightly lint");
    assert_eq!(form.prompt.text, "Run the linter");
    assert_eq!(form.schedule(), Ok(task.schedule));
    assert_eq!(rt.state.new_task_workspace_strategy(), task.workspace_strategy);
    assert_eq!(rt.state.new_task_access(), task.runtime_mode);

    // It can be put out of sight, not taken back, and no other can be started.
    assert!(reads(&rt, "Hide"));
    click(&mut rt, "sched-new-cancel");
    assert!(rt.find("sched-new-form").is_none() && rt.state.new_task.saving);
    assert!(is_disabled(&rt, &edit(TASK)));
    assert!(reads(&rt, "Creating task…"));
    click(&mut rt, "sched-new-btn");
    assert!(rt.find("sched-new-form").is_some() && reads(&rt, "Creating…"));
    escape(&mut rt);
    assert!(rt.find("sched-new-form").is_none() && rt.state.new_task.saving);

    finish(&mut rt, Err("The model is gone"));
    assert_eq!(rt.state.error_banner.as_deref(), Some("The model is gone"));
    assert!(!rt.state.new_task_form_open, "it doesn't jump into view");
    click(&mut rt, "sched-new-btn");
    assert!(rt.find("sched-new-failed").is_some() && reads(&rt, "The model is gone"));
    assert_eq!(rt.state.new_task.title.text, "Nightly lint");
    assert!(!reads(&rt, "Hide") && !is_disabled(&rt, "sched-create-btn"));
}

#[test]
fn the_form_comes_into_view_when_it_opens() {
    let at = |h: f32| {
        let mut state = AppState::new_with_fixtures();
        state.switch_tab(WorkspaceTab::Automations);
        let mut rt = Runtime::new(state, view, (1360.0, h), Env::new(true, 1.0));
        settle(&mut rt);
        rt.update(|_, tx| tx.scroll_into_view(edit(TASK)));
        settle(&mut rt);
        click(&mut rt, &edit(TASK));
        rt
    };
    let rt = at(860.0);
    let (_, y, _, h) = rect_of(&rt, "sched-create-btn").unwrap();
    assert!(y + h <= 852.0, "its buttons can be pressed: {y}");
    // One that doesn't fit starts at its top, where the writing starts.
    let rt = at(520.0);
    let (_, y, _, h) = rect_of(&rt, "sched-new-title").unwrap();
    assert!(y >= 49.0 && y + h <= 512.0, "{y}");
}

#[test]
fn escape_closes_the_form_and_keeps_what_it_says() {
    let (mut rt, _sent) = page(|_| {});
    write_new(&mut rt);
    // What lies over the page comes first.
    rt.update(|s, _| s.open_modal(ActiveModal::Settings));
    settle(&mut rt);
    escape(&mut rt);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.new_task_form_open);
    click(&mut rt, "sched-delete/sched-1");
    assert!(rt.state.pending_delete.is_some());
    escape(&mut rt);
    assert!(rt.state.pending_delete.is_none() && rt.state.new_task_form_open);
    escape(&mut rt);
    assert!(!rt.state.new_task_form_open);
    click(&mut rt, "sched-new-btn");
    assert_eq!(rt.state.new_task.title.text, "Nightly lint");

    // Also from a field, and for a task that is being changed.
    click(&mut rt, &edit(TASK));
    rt.update(|s, _| s.new_task.prompt = TextEdit::new("Only the latency"));
    click(&mut rt, "sched-new-prompt");
    escape(&mut rt);
    assert!(!rt.state.new_task_form_open);
    click(&mut rt, &edit(TASK));
    assert_eq!(rt.state.new_task.prompt.text, "Only the latency");
    assert!(reads(&rt, "Changes not saved"));
}

#[test]
fn a_change_to_a_task_does_not_cost_the_new_one_that_was_being_written() {
    let (mut rt, sent) = page(|_| {});
    write_new(&mut rt);
    click(&mut rt, &edit(TASK));
    rt.update(|s, _| s.new_task.title = TextEdit::new("Renamed"));
    click(&mut rt, "sched-new-btn");
    assert_eq!(rt.state.new_task.title.text, "Nightly lint");
    click(&mut rt, &edit(TASK));
    assert_eq!(rt.state.new_task.title.text, "Renamed");

    // Cancel drops the change to the task.
    click(&mut rt, "sched-new-cancel");
    click(&mut rt, &edit(TASK));
    assert_eq!(rt.state.new_task.title.text, "Hourly Relay Health Check");
    save(&mut rt, &sent);
    finish(&mut rt, Ok(()));
    click(&mut rt, "sched-new-btn");
    assert_eq!(rt.state.new_task.title.text, "Nightly lint");
}

#[test]
fn a_change_outlives_a_reconnect_but_not_its_server_or_its_task() {
    let left_open = || {
        let (mut rt, sent) = page(|_| {});
        write_new(&mut rt);
        click(&mut rt, &edit(TASK));
        rt.update(|s, _| s.new_task.title = TextEdit::new("Renamed"));
        settle(&mut rt);
        (rt, sent)
    };
    let connect = |rt: &mut Runtime<AppState>, environment: &str| {
        let mut descriptor = rt.state.environment.clone();
        descriptor.environment_id = environment.to_owned();
        let event = ClientEvent::Connected {
            base_url: "http://127.0.0.1:3773".to_owned(),
            bearer_token: String::new(),
            descriptor: Box::new(descriptor),
            ws_live: true,
            paired_over_https: false,
            via_t3_connect: false,
        };
        apply(rt, event);
    };
    let (mut rt, _sent) = left_open();
    let same = rt.state.environment.environment_id.clone();
    connect(&mut rt, &same);
    assert!(rt.state.scheduled_tasks.is_empty(), "the list is on its way");
    assert!(rt.find("sched-new-form").is_some());
    assert_eq!(rt.state.new_task.title.text, "Renamed");

    connect(&mut rt, "env-elsewhere");
    assert!(!rt.state.new_task_form_open);
    assert!(rt.state.new_task.editing.is_none());
    assert_eq!(rt.state.new_task.title.text, "Nightly lint", "a new task can go anywhere");

    // One that was left goes with its task.
    let (mut rt, _sent) = left_open();
    click(&mut rt, "sched-new-btn");
    let tasks = rt.state.scheduled_tasks.clone();
    let without = tasks.iter().filter(|t| t.id != TASK).cloned().collect();
    for tasks in [without, tasks] {
        let list = ScheduledTaskListResult { tasks, time_zone: None };
        apply(&mut rt, ClientEvent::ScheduledTasksLoaded(list));
    }
    click(&mut rt, &edit(TASK));
    assert_eq!(rt.state.new_task.title.text, "Hourly Relay Health Check");
}

#[test]
fn run_now_says_so_until_the_server_answers() {
    let (mut rt, sent) = page(|_| {});
    let runs = |sent: &Receiver<ClientCommand>| {
        let all = commands(sent);
        all.iter().filter(|c| matches!(c, ClientCommand::RunScheduledTaskNow(_))).count()
    };
    let run = format!("sched-run/{TASK}");
    let answer = |rt: &mut Runtime<AppState>,
                  result: Result<Option<Box<crate::protocol::ScheduledTaskSummary>>, &str>| {
        let result = result.map_err(str::to_owned);
        apply(rt, ClientEvent::ScheduledTaskStarted { id: TASK.to_owned(), result });
    };
    click(&mut rt, &run);
    assert!(reads(&rt, "Starting…") && is_disabled(&rt, &run));
    assert!(!is_disabled(&rt, "sched-run/sched-1"), "the others can still start");
    click(&mut rt, &run);
    assert_eq!(runs(&sent), 1, "once is enough");
    answer(&mut rt, Ok(None));
    assert!(!reads(&rt, "Starting…") && !is_disabled(&rt, &run));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Started “Hourly Relay Health Check”"));

    // Returned failed task must report failure rather than claiming it started.
    click(&mut rt, &run);
    let mut failed_task = rt
        .state
        .scheduled_tasks
        .iter()
        .find(|t| t.id == TASK)
        .unwrap()
        .clone();
    failed_task.last_run_status = Some("failed".to_owned());
    failed_task.last_run_error = Some("Provider quota exceeded".to_owned());
    answer(&mut rt, Ok(Some(Box::new(failed_task))));
    assert!(
        rt.state
            .error_banner
            .as_deref()
            .is_some_and(|m| m.contains("Provider quota exceeded"))
    );

    // Returned queued task reports queued delivery accurately.
    click(&mut rt, &run);
    let mut queued_task = rt
        .state
        .scheduled_tasks
        .iter()
        .find(|t| t.id == TASK)
        .unwrap()
        .clone();
    queued_task.last_run_status = Some("succeeded".to_owned());
    queued_task.last_run_error = None;
    queued_task.last_run_queued = Some(true);
    answer(&mut rt, Ok(Some(Box::new(queued_task))));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Queued “Hourly Relay Health Check”"));

    click(&mut rt, &run);
    answer(&mut rt, Err("It is running already"));
    assert!(!is_disabled(&rt, &run));
    assert_eq!(rt.state.error_banner.as_deref(), Some("It is running already"));
}

#[test]
fn editing_a_bound_task_shows_its_bound_threads_effective_access() {
    let (mut rt, sent) = page(|s| {
        if let Some(t) = s.threads.first_mut() {
            t.runtime_mode = "full-access".to_owned();
        }
        let bound_tid = s.threads.first().unwrap().id.clone();
        if let Some(task) = s.scheduled_tasks.iter_mut().find(|t| t.id == "sched-1") {
            task.runtime_mode = "approval-required".to_owned();
            task.thread_id = Some(bound_tid);
            task.thread_mode = Some("continue".to_owned());
        }
    });
    let bound_tid = rt.state.threads.first().unwrap().id.clone();
    click(&mut rt, "sched-edit/sched-1");
    assert!(
        rt.find("sched-access-warning").is_some(),
        "bound task on a full-access thread must show the full-access warning"
    );
    assert!(
        rt.find("sched-access/approval-required").is_none(),
        "bound task must not pretend approval-required choices override the bound thread"
    );
    assert!(rt.find("sched-new-access/bound-restrict").is_some());
    assert!(rt.find("sched-new-access/bound-open-thread").is_some());

    // Switching the bound thread down to least-privilege mode sends SetThreadRuntimeMode and clears the warning.
    click(&mut rt, "sched-new-access/bound-restrict");
    let restrict_cmd = commands(&sent).into_iter().find_map(|c| match c {
        ClientCommand::SetThreadRuntimeMode { thread_id, runtime_mode } => {
            Some((thread_id, runtime_mode))
        }
        _ => None,
    });
    assert_eq!(restrict_cmd, Some((bound_tid.clone(), "auto".to_owned())));
    assert!(rt.find("sched-access-warning").is_none());
    assert!(rt.find("sched-new-access/bound-full-access").is_some());

    // Granting full access directly on the bound thread sends SetThreadRuntimeMode("full-access").
    click(&mut rt, "sched-new-access/bound-full-access");
    let grant_cmd = commands(&sent).into_iter().find_map(|c| match c {
        ClientCommand::SetThreadRuntimeMode { thread_id, runtime_mode } => {
            Some((thread_id, runtime_mode))
        }
        _ => None,
    });
    assert_eq!(grant_cmd, Some((bound_tid.clone(), "full-access".to_owned())));
    assert!(rt.find("sched-access-warning").is_some());

    // "Open thread" jumps straight to the bound thread in Chat.
    click(&mut rt, "sched-new-access/bound-open-thread");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(bound_tid.as_str()));
}

#[test]
fn new_task_default_access_respects_scheduled_task_full_access_setting() {
    let (mut rt, _sent) = page(|s| {
        s.new_thread_runtime_mode = "full-access".to_owned();
        s.persisted.scheduled_tasks_allow_full_access = false;
    });
    write_new(&mut rt);
    assert_eq!(
        rt.state.new_task_access(),
        "auto",
        "without scheduled-task full access enabled, new tasks default to auto even when new threads are full-access"
    );
    assert!(rt.find("sched-access-warning").is_none());

    // Enabling the setting switches unpicked new tasks to full-access even if new threads are supervised.
    rt.update(|s, _| {
        s.new_thread_runtime_mode = "approval-required".to_owned();
        s.set_scheduled_tasks_allow_full_access(true);
    });
    settle(&mut rt);
    assert_eq!(rt.state.new_task_access(), "full-access");
    assert!(rt.find("sched-access-warning").is_some());
}

#[test]
fn automation_prompt_folds_into_task_titled_bubble_and_opens_automation() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("selected thread");
    let prompt = "Run the 12-hour health check:\n\n1. Execute monitor.py\n2. Close duplicates.";
    state.timelines.insert(
        tid.clone(),
        vec![
            TimelineItem::UserMessage {
                id: "u-auto".to_owned(),
                message_id: "m-auto".to_owned(),
                text: prompt.to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-27T03:03:00Z".to_owned(),
                automation: Some(Box::new(crate::protocol::AutomationPrompt {
                    scheduled_task_id: Some("sched-1".to_owned()),
                })),
            },
            assistant_msg("a-auto", "All metrics look healthy."),
        ],
    );
    let mut rt = Runtime::new(state, view, (1360.0, 900.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    commands(&sent);

    // Folded by default: shows "Automation" + task title ("Morning PR & CI Digest"), hides body.
    assert!(rt.find("automation-toggle/u-auto").is_some());
    assert!(reads(&rt, "Automation"));
    assert!(reads(&rt, "Morning PR & CI Digest"));
    assert!(!reads(&rt, "Close duplicates."));
    assert!(rt.find("automation-open/u-auto").is_none());

    // Clicking the folded header reveals the full prompt body, Copy button, and "Open automation".
    click(&mut rt, "automation-toggle/u-auto");
    assert!(reads(&rt, "Close duplicates."));
    assert!(rt.find("automation-open/u-auto").is_some());
    assert!(rt.find("msg-copy/u-auto").is_some());

    // Clicking Copy marks the automation message copied; clicking the header again folds it back.
    click(&mut rt, "msg-copy/u-auto");
    assert_eq!(rt.state.copied_message_id.as_deref(), Some("u-auto"));
    click(&mut rt, "automation-toggle/u-auto");
    assert!(!reads(&rt, "Close duplicates."));
    assert!(rt.find("automation-open/u-auto").is_none());

    // Expanding again and clicking "Open automation" navigates to Automations and edits sched-1.
    click(&mut rt, "automation-toggle/u-auto");
    click(&mut rt, "automation-open/u-auto");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Automations);
    assert!(rt.state.new_task_form_open);
    assert_eq!(rt.state.new_task.task_id(), Some("sched-1"));
}

#[test]
fn automation_prompt_subscribes_for_task_title_and_reveals_for_find() {
    let (mut state, sent) = live();
    let tid = state.selected_thread.clone().expect("selected thread");
    state.scheduled_tasks.clear();
    state.scheduled_tasks_feed = FeedState::Loading;
    state.scheduled_tasks_subscribed = false;
    state.timelines.insert(tid.clone(), Vec::new());

    let mut rt = Runtime::new(state, view, (1360.0, 900.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    commands(&sent);

    // Loading a thread timeline with an automation prompt subscribes to scheduled tasks on demand
    // and falls back to the first line until the task title arrives.
    let prompt = "Run the 12-hour health check:\n\nInspect needle-grafana-alert in logs.";
    apply(
        &mut rt,
        ClientEvent::ThreadTimelineLoaded {
            thread_id: tid.clone(),
            items: vec![
                TimelineItem::UserMessage {
                    id: "u-auto-live".to_owned(),
                    message_id: "m-auto-live".to_owned(),
                    text: prompt.to_owned(),
                    attachments: Vec::new(),
                    timestamp: "2026-12-27T03:03:00Z".to_owned(),
                    automation: Some(Box::new(crate::protocol::AutomationPrompt {
                        scheduled_task_id: Some("task-health".to_owned()),
                    })),
                },
                assistant_msg("a-auto-live", "Healthy."),
            ],
            run_ids: HashMap::new(),
            history_cursor: None,
            has_more_history: false,
            snapshot_sequence: None,
        },
    );
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::SubscribeScheduledTasks)),
        "opening a thread with an automation prompt must subscribe to scheduled tasks for its title"
    );
    assert!(reads(&rt, "Run the 12-hour health check:"));
    assert!(!reads(&rt, "needle-grafana-alert"));

    // Once scheduled tasks arrive, the folded bubble updates live to the task's title.
    let mut loaded_task = AppState::new_with_fixtures().scheduled_tasks[0].clone();
    loaded_task.id = "task-health".to_owned();
    loaded_task.title = "12h Health Monitor".to_owned();
    apply(
        &mut rt,
        ClientEvent::ScheduledTasksLoaded(ScheduledTaskListResult {
            tasks: vec![loaded_task],
            time_zone: None,
        }),
    );
    assert!(reads(&rt, "12h Health Monitor"));
    assert!(!reads(&rt, "needle-grafana-alert"));

    // Find in thread auto-reveals a folded automation prompt when the active match is inside it.
    rt.update(|s, _| {
        s.open_thread_find();
        s.thread_find_query = rune::TextEdit::new("needle-grafana-alert");
    });
    settle(&mut rt);
    assert!(
        reads(&rt, "needle-grafana-alert"),
        "active find match inside a folded automation prompt must reveal its body"
    );
}

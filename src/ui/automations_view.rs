#![forbid(unsafe_code)]

use rune::{Cursor, El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::{
    ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Markdown, Placement,
    SegmentedControl, Switch, TextArea, TextInput,
};
use serde_json::Value;

use crate::app::{
    AppState, DeleteTarget, FeedState, HubTestPreset, RefreshTarget, TaskForm, TaskRepeat, TaskWorkspace,
    open_external_url, workflow_reason_key,
};
use crate::hub_events::{HubRoute, cli::GUIDE, source_label};
use crate::protocol::{ScheduledTaskSummary, WorkflowQuestion, format_next_run_in};
use crate::ui::custom::kit::solid;
use crate::ui::master_home::{hub_route_choice, row_glyph, source_mark};
use crate::ui::theme::{
    Button, CONTROL_H_MD, ICON_ALERT, ICON_CHEVRON_DOWN, ICON_PLUS, ICON_SPARK, ICON_TRASH,
    TabStop as _, count_label, elevate_raised, field_kit, h_hairline, icon_tooltip, meta_font,
    meta_text, num, refresh_icon_button, scroll_pane, sentence_case, small_button, status_label,
    status_text, switch_kit,
};

const DAYS: [(&str, &str); 7] = [
    ("Sun", "Sunday"),
    ("Mon", "Monday"),
    ("Tue", "Tuesday"),
    ("Wed", "Wednesday"),
    ("Thu", "Thursday"),
    ("Fri", "Friday"),
    ("Sat", "Saturday"),
];

fn count(n: usize, one: &str, many: &str) -> String {
    count_label(n, one, many)
}

struct TaskPickerTrigger {
    key: &'static str,
    aria_label: &'static str,
    value: Option<String>,
    placeholder: &'static str,
    open: bool,
    disabled: bool,
    on_press: fn(&mut AppState, &mut Tx),
}

fn new_task_picker_trigger(spec: TaskPickerTrigger, k: &Kit) -> El {
    let c = &k.c;
    let has_value = spec.value.is_some();
    let display = spec.value.unwrap_or_else(|| spec.placeholder.to_owned());
    let base = row()
        .key(spec.key)
        .role("button")
        .label(spec.aria_label)
        .disabled(spec.disabled)
        .w(200.0)
        .h(CONTROL_H_MD)
        .px(10.0)
        .gap(8.0)
        .radius(k.radius.sm)
        .center_y()
        .fill(if spec.open { c.layer_02 } else { c.bg_base })
        .border(1.0, if spec.open { c.border_strong } else { c.border_weak })
        .child(
            text(display)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .font(k.ty.ui)
                .color(if has_value && !spec.disabled {
                    c.text_base
                } else {
                    c.text_faint
                })
                .truncate(),
        )
        .child(icon(&ICON_CHEVRON_DOWN, 12.0).color(c.icon_muted).shrink_by(0.0));
    if spec.disabled {
        return base;
    }
    base.tab_stop(k)
        .hover_fill(c.layer_02)
        .cursor(Cursor::Pointer)
        .on_press(spec.on_press)
}

/// Which project a task runs in.
fn new_task_project_trigger(s: &AppState, k: &Kit) -> El {
    let current = s.new_task_project().map(|p| p.title.clone());
    new_task_picker_trigger(
        TaskPickerTrigger {
            key: "sched-new-project-trigger",
            aria_label: "Project",
            value: current,
            placeholder: if s.new_task.editing.is_some() {
                "Pick a project"
            } else {
                "Add a project first"
            },
            open: s.new_task.project_menu_open,
            disabled: s.new_task.saving,
            on_press: crate::ui::native_menus::open_new_task_project_menu,
        },
        k,
    )
}

/// Which model runs a task.
fn new_task_model_trigger(s: &AppState, k: &Kit) -> El {
    let bound = s.edited_task_bound_thread_id().is_some();
    let current = s
        .edited_task_bound_thread()
        .map(|t| (*t.model_selection).clone())
        .filter(|m| !m.model.is_empty())
        .or_else(|| s.new_task_model());
    let display = if bound && s.edited_task_bound_thread().is_none() {
        Some("Bound thread’s model".to_owned())
    } else {
        current.as_ref().map(|m| s.model_name(m))
    };
    new_task_picker_trigger(
        TaskPickerTrigger {
            key: "sched-new-model-trigger",
            aria_label: "Model",
            value: display,
            placeholder: "No provider is ready",
            open: s.new_task.model_menu_open,
            disabled: s.new_task.saving || bound,
            on_press: crate::ui::native_menus::open_new_task_model_menu,
        },
        k,
    )
}

/// Choices side by side, of which one is picked. Each has a key, a label and a value.
fn choices<T: Copy + PartialEq + 'static>(
    key: &str,
    label: &str,
    options: &[(&str, &str, T)],
    picked: T,
    locked: bool,
    on_pick: impl Fn(&mut AppState, T) + Clone + 'static,
    k: &Kit,
) -> El {
    let labels: Vec<&str> = options.iter().map(|(_, label, _)| *label).collect();
    let values: Vec<T> = options.iter().map(|(_, _, value)| *value).collect();
    let mut control = SegmentedControl::new(&labels, values.iter().position(|v| *v == picked))
        .key(key)
        .label(label)
        .fit()
        .aria_disabled(locked);
    for (i, (option, ..)) in options.iter().enumerate() {
        control = control.segment_key(i, format!("{key}/{option}"));
    }
    // The row keeps it as wide as what it says.
    row().child(control.on_pick(move |s: &mut AppState, i, _| on_pick(s, values[i])).build(k))
}

fn labelled(label: &str, control: El, k: &Kit) -> El {
    col()
        .gap(5.0)
        .min_w(0.0)
        .child(text(label).font(k.ty.small_medium).color(k.c.text_muted))
        .child(control)
}

fn note(line: impl Into<String>, k: &Kit) -> El {
    text(line.into()).font(k.ty.small).color(k.c.text_muted).wrap()
}

/// One of the days a weekly task runs on.
fn day_pill(s: &AppState, day: usize, k: &Kit) -> El {
    let c = &k.c;
    let on = s.new_task.weekdays[day];
    let locked = s.new_task.saving;
    let (short, name) = DAYS[day];
    let pill = row()
        .key(format!("sched-day/{day}"))
        .h(28.0)
        .min_w(42.0)
        .px(8.0)
        .center()
        .radius(k.radius.sm)
        .border(1.0, if on { c.bg_accent } else { c.border_base })
        .fill(if on { c.bg_accent.alpha(0.16) } else { c.layer_02.alpha(0.0) })
        .role("checkbox")
        .label(name)
        .checked(on)
        .disabled(locked)
        .child(
            text(short)
                .font(k.ty.small_medium)
                .color(if on && !locked { c.text_base } else { c.text_muted }),
        );
    if locked {
        return pill;
    }
    pill.cursor(Cursor::Pointer)
        .hover_fill(if on { c.bg_accent.alpha(0.24) } else { c.layer_02 })
        .tab_stop(k)
        .on_press(move |s: &mut AppState| {
            let day = &mut s.new_task.weekdays[day];
            *day = !*day;
        })
}

/// When the task runs: every few minutes, or at a time of day on all days or some.
fn schedule_field(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let fk = field_kit(k);
    let form = &s.new_task;
    let mut kinds = vec![
        ("minutes", "Every N minutes", TaskRepeat::Interval),
        ("daily", "Daily", TaskRepeat::Daily),
        ("weekly", "Weekly", TaskRepeat::Weekly),
    ];
    if s.environment.capabilities.one_time_schedules == Some(true)
        || form.repeats == TaskRepeat::Once
        || !s.connection.is_live()
    {
        kinds.push(("once", "Once", TaskRepeat::Once));
    }
    let kept = form.editing.as_deref().filter(|task| {
        // Only what the form can't write is offered as it is.
        TaskForm::for_task(task).repeats == TaskRepeat::Kept
    });
    if kept.is_some() {
        kinds.push(("kept", "Keep as it is", TaskRepeat::Kept));
    }
    // Together on a line, also where the parts go under each other.
    let line = || row().gap(8.0).center_y();
    let word = |word: &str| text(word).font(k.ty.ui).color(c.text_base);
    let time = || {
        TextInput::new(&form.time)
            .width(Some(72.0))
            .label("Time of day")
            .placeholder("09:00")
            .disabled(form.saving)
            .on_edit(|s: &mut AppState| &mut s.new_task.time)
            .on_submit(|s: &mut AppState, _| s.save_scheduled_task())
            .build(&fk)
            .key("sched-new-time")
    };
    // The server reads the time, and it can be somewhere else.
    let zone = || {
        meta_text(
            match s.scheduled_tasks_zone.as_deref() {
                Some(zone) => format!("server time ({zone})"),
                None => "server time".to_owned(),
            },
            k,
        )
    };
    let when = match form.repeats {
        TaskRepeat::Interval => vec![line()
            .key("sched-when-interval")
            .child(word("Every"))
            .child(
                TextInput::new(&form.minutes)
                    .width(Some(72.0))
                    .label("Minutes between runs")
                    .placeholder("60")
                    .disabled(form.saving)
                    .on_edit(|s: &mut AppState| &mut s.new_task.minutes)
                    .on_submit(|s: &mut AppState, _| s.save_scheduled_task())
                    .build(&fk)
                    .key("sched-new-minutes"),
            )
            .child(word("minutes"))],
        TaskRepeat::Daily => {
            vec![
                line().key("sched-when-daily").child(word("Every day at")).child(time()),
                zone().key("sched-when-zone"),
            ]
        }
        TaskRepeat::Weekly => vec![
            row()
                .key("sched-new-days")
                .gap(4.0)
                .children((0..DAYS.len()).map(|day| day_pill(s, day, k))),
            line().key("sched-when-weekly").child(word("at")).child(time()),
            zone().key("sched-when-zone"),
        ],
        TaskRepeat::Once => vec![
            line()
                .key("sched-when-once")
                .child(word("At"))
                .child(
                    TextInput::new(&form.run_at)
                        .width(Some(230.0))
                        .label("Run at (ISO-8601 with offset)")
                        .placeholder("2026-12-31T09:00:00Z")
                        .disabled(form.saving)
                        .on_edit(|s: &mut AppState| &mut s.new_task.run_at)
                        .on_submit(|s: &mut AppState, _| s.save_scheduled_task())
                        .build(&fk)
                        .key("sched-new-run-at"),
                ),
            meta_text("ISO-8601 with Z or ±HH:MM offset", k).key("sched-when-once-hint"),
        ],
        TaskRepeat::Kept => kept
            .map(|task| word(&task.schedule_label()).key("sched-when-kept"))
            .into_iter()
            .collect(),
    };
    let picker = choices(
        "sched-repeat",
        "Schedule",
        &kinds,
        form.repeats,
        form.saving,
        |s, repeats| s.new_task.repeats = repeats,
        k,
    );
    labelled(
        "Schedule",
        col()
            .w_full()
            .gap(6.0)
            .child(
                row().w_full().gap(12.0).center_y().flex_wrap().child(picker).children(when),
            )
            .children(form.schedule().err().map(|problem| {
                text(problem)
                    .key("sched-new-error")
                    .font(k.ty.small)
                    .color(c.danger.fg)
                    .wrap()
            })),
        k,
    )
    .w_full()
}

/// Where each run works.
fn workspace_field(s: &AppState, k: &Kit) -> El {
    let k = &solid(k);
    if let Some(bound_tid) = s.edited_task_bound_thread_id() {
        let bound = s.edited_task_bound_thread();
        let thread_name = bound
            .map(|t| t.title.trim())
            .filter(|t| !t.is_empty())
            .map_or_else(|| format!("thread {bound_tid}"), |t| format!("“{t}”"));
        let where_text = match bound.and_then(|t| t.worktree_path.as_deref()).filter(|p| !p.is_empty()) {
            Some(path) => format!("Bound to {thread_name}. Runs stay in {path}."),
            None if bound.is_some() => {
                format!("Bound to {thread_name}. Runs stay in that thread’s project folder.")
            }
            None => format!("Bound to {thread_name}. Runs stay in that thread’s existing workspace."),
        };
        return labelled("Workspace", note(where_text, k), k)
            .key("sched-new-workspace")
            .shrink();
    }
    let picked = s.new_task_workspace();
    let mut places = vec![
        ("root", "Project root", TaskWorkspace::Root),
        ("worktree", "New worktree", TaskWorkspace::Worktree),
    ];
    let strategy = s.new_task_workspace_strategy();
    let part = |name: &str| strategy.get(name).and_then(Value::as_str).unwrap_or_default();
    if s.can_keep_task_workspace() {
        places.push(("kept", "Same worktree", TaskWorkspace::Kept));
    }
    let what = match picked {
        TaskWorkspace::Root => "Every run works in the project’s own folder.".to_owned(),
        TaskWorkspace::Worktree => match part("baseRef") {
            "" | "HEAD" => {
                "Every run gets its own worktree, from what the project has checked out.".to_owned()
            }
            base => format!("Every run gets its own worktree, from {base}."),
        },
        TaskWorkspace::Kept => match part("worktreePath") {
            "" => "Every run works where it did before.".to_owned(),
            path => format!("Every run works in {path}."),
        },
    };
    labelled(
        "Workspace",
        col()
            .gap(6.0)
            .child(choices(
                "sched-workspace",
                "Workspace",
                &places,
                picked,
                s.new_task.saving,
                |s, place| s.new_task.workspace = place,
                k,
            ))
            .child(note(what, k)),
        k,
    )
    .key("sched-new-workspace")
    // A long path goes over several lines.
    .shrink()
}
/// Warns about what a task may do while nobody is watching.
fn access_warning(detail: impl Into<String>, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key("sched-access-warning")
        .w_full()
        .gap(8.0)
        .px(10.0)
        .py(8.0)
        .items_start()
        .radius(k.radius.sm)
        .fill(c.warning.fg.alpha(0.06))
        .border(1.0, c.warning.fg.alpha(0.35))
        .child(
            row()
                .h(k.ty.small.line_height)
                .shrink_by(0.0)
                .center_y()
                .child(icon(&ICON_ALERT, 13.0).color(c.warning.fg)),
        )
        .child(
            text(detail.into())
                .font(k.ty.small)
                .color(c.text_base)
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .wrap(),
        )
}


/// What the task's agent may do while nobody watches it.
fn access_field(s: &AppState, k: &Kit) -> El {
    let k = &solid(k);
    if let Some(bound_tid) = s.edited_task_bound_thread_id() {
        let bound = s.edited_task_bound_thread();
        let thread_name = bound
            .map(|t| t.title.trim())
            .filter(|t| !t.is_empty())
            .map_or_else(|| format!("thread {bound_tid}"), |t| format!("“{t}”"));
        let effective_mode = bound.map(|t| t.runtime_mode.as_str()).unwrap_or("");
        let mode_label = match effective_mode {
            "full-access" => "Full access",
            "auto" => "Auto",
            "auto-accept-edits" => "Auto edits",
            "approval-required" => "Approval required",
            _ => "Existing thread access",
        };
        let warn = matches!(effective_mode, "full-access" | "");
        let detail = match effective_mode {
            "full-access" => format!(
                "This task is bound to {thread_name} and runs with that thread’s Full access: \
                 its agent can run any command and change any file on the server without asking you. \
                 Change the thread’s access directly (or move the task to another project to start a new thread)."
            ),
            "auto" => format!(
                "Bound to {thread_name} ({mode_label}). Routine actions are approved where supported; \
                 others wait for you. Access, workspace, and model follow that thread."
            ),
            "auto-accept-edits" => format!(
                "Bound to {thread_name} ({mode_label}). Its agent changes files without asking; \
                 other actions wait for you. Access, workspace, and model follow that thread."
            ),
            "approval-required" => format!(
                "Bound to {thread_name} ({mode_label}). Its agent waits for you before running commands \
                 or editing files. Access, workspace, and model follow that thread."
            ),
            _ => format!(
                "This task is bound to {thread_name} and runs with that thread’s own access, workspace, \
                 and model (which may allow unattended full access) instead of a new-thread setting."
            ),
        };
        let body = if warn {
            access_warning(detail, k)
        } else {
            note(detail, k)
        };
        let mut content = col().w_full().gap(6.0).child(body);
        if let Some(bound_thr) = bound {
            let can_operate = s.can("orchestration:operate") && !s.new_task.saving;
            let bound_tid_toggle = bound_tid.to_owned();
            let bound_tid_open = bound_tid.to_owned();
            let mut actions = row().gap(8.0).center_y().flex_wrap();
            if effective_mode == "full-access" {
                let restricted = s.least_privilege_automation_mode(Some(&bound_thr.model_selection));
                let restricted_label = crate::ui::theme::runtime_mode_label(restricted);
                actions = actions.child(
                    small_button(
                        "sched-new-access/bound-restrict",
                        format!("Switch thread to {restricted_label}"),
                        ButtonVariant::Outline,
                    )
                    .disabled(!can_operate)
                    .on_press(move |s: &mut AppState| {
                        s.set_bound_task_thread_runtime_mode(&bound_tid_toggle, restricted);
                    })
                    .build(k),
                );
            } else if s.provider_supports_runtime_mode(Some(&bound_thr.model_selection), "full-access") {
                actions = actions.child(
                    small_button(
                        "sched-new-access/bound-full-access",
                        "Allow full access on thread",
                        ButtonVariant::Outline,
                    )
                    .disabled(!can_operate)
                    .on_press(move |s: &mut AppState| {
                        s.set_bound_task_thread_runtime_mode(&bound_tid_toggle, "full-access");
                    })
                    .build(k),
                );
            }
            actions = actions.child(
                small_button("sched-new-access/bound-open-thread", "Open thread", ButtonVariant::Ghost)
                    .disabled(s.new_task.saving)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.select_thread(bound_tid_open.clone());
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(k),
            );
            content = content.child(actions);
        }
        return labelled("Access", content, k)
            .key("sched-new-access")
            .w_full();
    }
    let picked = s.new_task_access();
    let options: Vec<(&str, &str, &'static str)> = s
        .new_task_access_options()
        .into_iter()
        .map(|mode| {
            let label = match mode {
                "full-access" => "Full access",
                "auto" => "Auto",
                "auto-accept-edits" => "Auto edits",
                _ => "Approval required",
            };
            (mode, label, mode)
        })
        .collect();
    // A mode this version doesn't know is none of the choices, and is sent back as it is.
    let picked = options.iter().map(|(mode, ..)| *mode).find(|mode| *mode == picked).unwrap_or("");
    let what = match picked {
        "full-access" => access_warning(
            "This task runs unattended with full access: its agent can run any command \
             and change any file on the server without asking you.",
            k,
        ),
        "auto" => note(
            "Routine actions are approved where the provider supports that. Others wait for you.",
            k,
        ),
        "auto-accept-edits" => {
            note("Its agent changes files without asking. Other actions wait for you.", k)
        }
        "approval-required" => {
            note("Its agent waits for you before it runs a command or changes a file.", k)
        }
        _ => note("This task keeps the access it has.", k),
    };
    labelled(
        "Access",
        col()
            .w_full()
            .gap(6.0)
            .child(choices(
                "sched-access",
                "Access",
                &options,
                picked,
                s.new_task.saving,
                |s, mode| s.pick_task_access(mode),
                k,
            ))
            .child(what),
        k,
    )
    .key("sched-new-access")
    .w_full()
}

fn thread_and_send_mode_field(s: &AppState, k: &Kit) -> Option<El> {
    let form = &s.new_task;
    let can_pick_thread_mode = !s.connection.is_live()
        || s.environment.capabilities.scheduled_task_thread_modes == Some(true)
        || form
            .editing
            .as_deref()
            .is_some_and(|t| t.thread_mode.is_some());
    let has_legacy_bound_thread = !can_pick_thread_mode
        && form.editing.as_deref().is_some_and(|t| t.thread_id.is_some());
    let show_thread_mode = can_pick_thread_mode || has_legacy_bound_thread;
    let show_send_mode = s.new_task_thread_mode() == "continue"
        && (s.environment.capabilities.scheduled_task_send_mode == Some(true)
            || form.send_mode.is_some()
            || form.editing.as_deref().is_some_and(|t| t.send_mode.is_some())
            || !s.connection.is_live());
    if !show_thread_mode && !show_send_mode {
        return None;
    }

    let mut group = row().w_full().gap(16.0).items_start().flex_wrap();
    if can_pick_thread_mode {
        let picked = match s.new_task_thread_mode() {
            "continue" => "continue",
            "fresh_session" => "fresh_session",
            _ => "new_thread",
        };
        let thread_opts = [
            ("new_thread", "New thread", "new_thread"),
            ("continue", "Continue", "continue"),
            ("fresh_session", "Fresh session", "fresh_session"),
        ];
        let mut picker_row = row().gap(8.0).center_y().flex_wrap().child(choices(
            "sched-thread-mode",
            "Thread mode",
            &thread_opts,
            picked,
            form.saving,
            |s, mode| s.pick_task_thread_mode(mode),
            k,
        ));
        if s.edited_task_bound_thread_id().is_some() {
            picker_row = picker_row.child(
                small_button("sched-unbind-thread", "Unbind thread", ButtonVariant::Outline)
                    .disabled(form.saving)
                    .on_press(|s: &mut AppState| s.new_task.unbind_thread = true)
                    .build(k),
            );
        }
        let desc = match picked {
            "continue" => "Keeps running in one thread and continues its conversation.",
            "fresh_session" => {
                "Keeps one thread, starting a fresh provider session on each later run."
            }
            _ => "Starts a brand-new thread on every run.",
        };
        group = group.child(
            labelled("Thread mode", col().gap(5.0).child(picker_row).child(note(desc, k)), k)
                .shrink(),
        );
    } else if has_legacy_bound_thread {
        let mut legacy_row = row()
            .gap(8.0)
            .center_y()
            .flex_wrap()
            .child(meta_text("Continues bound thread", k));
        if s.edited_task_bound_thread_id().is_some() {
            legacy_row = legacy_row.child(
                small_button("sched-unbind-thread", "Unbind thread", ButtonVariant::Outline)
                    .disabled(form.saving)
                    .on_press(|s: &mut AppState| s.new_task.unbind_thread = true)
                    .build(k),
            );
        }
        group = group.child(
            labelled(
                "Thread mode",
                col()
                    .gap(5.0)
                    .child(legacy_row)
                    .child(note("This server continues the bound thread on each run.", k)),
                k,
            )
            .shrink(),
        );
    }

    if show_send_mode {
        let picked = if s.new_task_send_mode() == "auto" { "auto" } else { "queue" };
        let send_opts = [("queue", "Queue", "queue"), ("auto", "Auto", "auto")];
        let desc = if picked == "auto" {
            "Joins an active turn if one is running, otherwise starts immediately."
        } else {
            "Queues the scheduled prompt behind any active turn."
        };
        group = group.child(
            labelled(
                "Send mode",
                col()
                    .gap(5.0)
                    .child(choices(
                        "sched-send-mode",
                        "Send mode",
                        &send_opts,
                        picked,
                        form.saving,
                        |s, mode| s.pick_task_send_mode(mode),
                        k,
                    ))
                    .child(note(desc, k)),
                k,
            )
            .shrink(),
        );
    }

    Some(group)
}

fn gate_script_field(s: &AppState, k: &Kit) -> Option<El> {
    let k = &solid(k);
    let fk = field_kit(k);
    let form = &s.new_task;
    let show = s.environment.capabilities.scheduled_task_gate_scripts == Some(true)
        || !form.gate_script.text.is_empty()
        || form.editing.as_deref().is_some_and(|t| t.gate_script.is_some())
        || !s.connection.is_live();
    if !show {
        return None;
    }
    Some(
        labelled(
            "Gate script",
            col()
                .w_full()
                .gap(5.0)
                .child(
                    TextInput::new(&form.gate_script)
                        .width(None)
                        .label("Gate script")
                        .placeholder("Optional shell command (task runs only if exit code is 0)")
                        .disabled(form.saving)
                        .on_edit(|s: &mut AppState| &mut s.new_task.gate_script)
                        .build(&fk)
                        .key("sched-new-gate-script")
                        .w_full(),
                )
                .child(note(
                    "Runs on the server before each scheduled run; non-zero exit skips the run.",
                    k,
                )),
            k,
        )
        .w_full(),
    )
}

fn advanced_options_section(s: &AppState, k: &Kit) -> Option<El> {
    let thread_send = thread_and_send_mode_field(s, k);
    let gate = gate_script_field(s, k);
    if thread_send.is_none() && gate.is_none() {
        return None;
    }
    let open = s.new_task.advanced_open;
    let label = if open { "Hide advanced options" } else { "Advanced options (thread mode, gate script)" };
    let mut section = col().w_full().gap(10.0).child(
        row().w_full().child(
            small_button("sched-advanced-toggle", label, ButtonVariant::Ghost)
                .on_press(|s: &mut AppState| s.new_task.advanced_open = !s.new_task.advanced_open)
                .build(k),
        ),
    );
    if open {
        section = section.children(thread_send).children(gate);
    }
    Some(section)
}

/// The form for a new task, or for one that is being changed. It keeps what was written when it
/// closes, and nothing in it can change while the server takes it.
fn task_form(s: &AppState, in_card: bool, k: &Kit) -> El {
    let c = &k.c;
    let fk = field_kit(k);
    let form = &s.new_task;
    let locked = form.saving;
    let is_edit = form.editing.is_some();

    let mut form_el = col()
        .key("sched-new-form")
        .w_full()
        .px(16.0)
        .pt(14.0)
        .pb(16.0)
        .gap(12.0);
    if in_card {
        form_el = form_el.fill(c.layer_02.alpha(0.35));
    } else {
        form_el = elevate_raised(
            form_el
                .radius(k.radius.lg)
                .fill(c.layer_01)
                .border(1.0, c.border_base),
            k,
        );
    }

    let el = form_el
        .child(
            row()
                .key("sched-new-header")
                .w_full()
                .gap(8.0)
                .min_h(24.0)
                .center_y()
                .child(
                    text(if is_edit { "Edit scheduled task" } else { "New scheduled task" })
                        .font(k.ty.ui_medium)
                        .color(c.text_strong),
                )
                .children(
                    (form.is_changed() && !locked).then(|| meta_text("Changes not saved", k)),
                )
                .child(el().grow(1.0))
                .children(is_edit.then(|| {
                    Switch::new(s.new_task_enabled())
                        .label("Run on schedule")
                        .disabled(locked)
                        .on_toggle(|s: &mut AppState| {
                            let enabled = !s.new_task_enabled();
                            s.set_new_task_enabled(enabled);
                        })
                        .build(&switch_kit(k))
                        .key("sched-new-enabled")
                })),
        )
        .child(
            labelled(
                "Name",
                TextInput::new(&form.title)
                    .width(None)
                    .label("Name")
                    .placeholder("Nightly lint check")
                    .disabled(locked)
                    .on_edit(|s: &mut AppState| &mut s.new_task.title)
                    .build(&fk)
                    .key("sched-new-title")
                    .w_full(),
                k,
            )
            .w_full(),
        )
        .child(
            labelled(
                "Prompt",
                TextArea::new(&form.prompt)
                    .width(None)
                    .label("Prompt")
                    .placeholder("What the agent should do each time")
                    .auto_grow(4, 12)
                    .return_inserts_newline(true)
                    .disabled(locked)
                    .on_edit(|s: &mut AppState| &mut s.new_task.prompt)
                    .on_submit(|s: &mut AppState, _: &mut Tx| s.save_scheduled_task())
                    .build(&fk)
                    .key("sched-new-prompt")
                    .w_full(),
                k,
            )
            .w_full(),
        )
        .child(schedule_field(s, k))
        .child(
            row()
                .w_full()
                .gap(16.0)
                .items_start()
                .flex_wrap()
                .child(labelled("Project", new_task_project_trigger(s, &fk), k))
                .child(labelled("Model", new_task_model_trigger(s, &fk), k))
                .child(workspace_field(s, k)),
        )
        .child(access_field(s, k))
        .children(advanced_options_section(s, k))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(form.error.clone().unwrap_or_default())
                        .key("sched-new-failed")
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .font(k.ty.small)
                        .color(c.danger.fg)
                        .wrap(),
                )
                .child(
                    // What is on its way can't be taken back, only put out of sight.
                    Button::new(if locked { "Hide" } else { "Cancel" })
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Neutral)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            s.cancel_task_form();
                            s.apply_pending_layout_effects(tx);
                        })
                        .build(k)
                        .key("sched-new-cancel"),
                )
                .child(
                    Button::new(match (is_edit, locked) {
                        (false, false) => "Create task",
                        (false, true) => "Creating…",
                        (true, false) => "Save changes",
                        (true, true) => "Saving…",
                    })
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Contrast)
                    .disabled(!s.can("orchestration:operate") || !s.new_task_ready())
                    .on_press(|s: &mut AppState| s.save_scheduled_task())
                    .build(&solid(k))
                    .key("sched-create-btn"),
                ),
        );
    // A menu of the form closes first, and so does what lies over the page.
    if form.menu_open() || s.has_blocking_modal() {
        return el;
    }
    el.on_escape(|s: &mut AppState, tx: &mut Tx| {
        s.close_task_form();
        s.apply_pending_layout_effects(tx);
    })
}

/// Starts in the first field, with the buttons on screen where the window is tall enough.
fn show_task_form(s: &mut AppState, tx: &mut Tx) {
    s.apply_pending_layout_effects(tx);
    tx.scroll_into_view("sched-new-form");
    tx.scroll_into_view("sched-new-header");
}

/// Inset divider separating rows inside a shared grouped card.
fn inset_divider(k: &Kit) -> El {
    row().w_full().px(16.0).child(h_hairline(k))
}

/// Shared grouped list card separating rows with inset hairline dividers.
fn grouped_list_card(items: Vec<El>, k: &Kit) -> El {
    let c = &k.c;
    let mut card = col()
        .w_full()
        .radius(k.radius.lg)
        .clip_rounded(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak);
    let total = items.len();
    for (i, item) in items.into_iter().enumerate() {
        card = card.child(item);
        if i + 1 < total {
            card = card.child(inset_divider(k));
        }
    }
    card
}

/// A task row inside the shared scheduled-tasks card.
fn task_row(s: &AppState, task: &ScheduledTaskSummary, k: &Kit) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let tid_toggle = task.id.clone();
    let next_enabled = !task.enabled;
    let tid_run = task.id.clone();
    let tid_edit = task.id.clone();
    let tid_del = task.id.clone();
    let starting = s.starting_tasks.contains(&task.id);
    // Only one form can be on its way, and that one can be looked at.
    let is_in_form = s.new_task.editing.as_deref().is_some_and(|t| t.id == task.id);
    let saving = s.new_task.saving && is_in_form;

    let mut item = col()
        .key(format!("sched/{}", task.id))
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(5.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(task.title.clone())
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.ui_medium)
                        .color(if task.enabled { c.text_strong } else { c.text_muted })
                        .truncate(),
                )
                .children((!task.enabled).then(|| status_label("Paused", c.text_muted, k)))
                .child(
                    Button::new(if starting { "Starting…" } else { "Run now" })
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .disabled(!can_operate || starting)
                        .on_press(move |s: &mut AppState| s.run_scheduled_task_now(tid_run.clone()))
                        .build(k)
                        .key(format!("sched-run/{}", task.id)),
                )
                .child(
                    Button::new(if saving { "Saving…" } else { "Edit" })
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .disabled(!can_operate || (s.new_task.saving && !is_in_form))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.edit_scheduled_task(&tid_edit);
                            show_task_form(s, tx);
                        })
                        .build(k)
                        .key(format!("sched-edit/{}", task.id)),
                )
                .child(icon_tooltip(
                    IconButton::new(&ICON_TRASH)
                        .label(format!("Delete {}", task.title))
                        .control_size(ControlSize::Small)
                        .variant(IconButtonVariant::GhostMuted)
                        .disabled(!can_operate)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.ask_delete(DeleteTarget::ScheduledTask(tid_del.clone()), tx)
                        })
                        .build(k),
                    format!("sched-delete/{}", task.id),
                    "Delete task",
                    None,
                    Placement::Bottom,
                ))
                .child(
                    Switch::new(task.enabled)
                        .label(format!("Run {} on schedule", task.title))
                        .hide_label()
                        .disabled(!can_operate || saving)
                        .on_toggle(move |s: &mut AppState| {
                            s.toggle_scheduled_task(tid_toggle.clone(), next_enabled)
                        })
                        .build(&switch_kit(k))
                        .key(format!("sched-enabled/{}", task.id)),
                ),
        )
        .child(
            text(task.prompt.clone())
                .font(k.ty.ui)
                .color(if task.enabled { c.text_base } else { c.text_muted })
                .max_lines(3)
                .help_when_truncated(task.prompt.clone()),
        )
        .child({
            let mut about = Vec::new();
            about.extend(s.project_for(&task.project_id).map(|p| p.title.clone()));
            about.extend([
                task.schedule_label(),
                match task.run_count {
                    0 => "hasn’t run yet".to_owned(),
                    n => count(n, "run", "runs"),
                },
            ]);
            match task.effective_thread_mode() {
                "continue" => about.push("Continue thread".to_owned()),
                "fresh_session" => about.push("Fresh session".to_owned()),
                _ => {}
            }
            if task.gate_script.as_deref().is_some_and(|g| !g.trim().is_empty()) {
                about.push("Gate script".to_owned());
            }
            about.extend(
                task.next_run_at
                    .as_deref()
                    .filter(|_| task.enabled)
                    .and_then(format_next_run_in),
            );
            row()
                .w_full()
                .pt(1.0)
                .gap(8.0)
                .center_y()
                .child(num(about.join(" · "), meta_font(k), c.text_faint).shrink().truncate())
                .children(
                    (task.last_run_status.as_deref() == Some("failed"))
                        .then(|| status_text("Last run failed", c.danger.fg, k)),
                )
        });

    if let Some(blocked) = task.blocked_by_policy.as_deref() {
        item = item.child(
            status_text(format!("Blocked by policy: {blocked}"), c.danger.fg, k).shrink().wrap(),
        );
    }
    if task.is_webhook() {
        item = item.child(webhook_section(s, task, k));
    }
    item
}

/// Webhook endpoint controls (copy URL, rotate token) and expandable deliveries viewer.
fn webhook_section(s: &AppState, task: &ScheduledTaskSummary, k: &Kit) -> El {
    let k = &solid(k);
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");
    let rotating = s.rotating_webhook_tasks.contains(&task.id);
    let expanded = s.webhook_deliveries_task.as_deref() == Some(task.id.as_str());

    let mut bar = row()
        .key(format!("sched-webhook-bar/{}", task.id))
        .w_full()
        .pt(4.0)
        .gap(6.0)
        .center_y()
        .flex_wrap();

    if let Some(wh) = &task.webhook {
        let display_endpoint = wh.url.as_deref().unwrap_or(wh.path.as_str()).to_owned();
        let copy_url = display_endpoint.clone();
        bar = bar
            .child(
                text(if wh.url.is_some() { "Webhook URL ready" } else { "Webhook path ready" })
                    .font(meta_font(k))
                    .color(c.text_muted),
            )
            .children(wh.has_secret.then(|| status_label("Signed", c.success.fg, k)))
            .child(
                small_button(
                    format!("sched-webhook-copy/{}", task.id),
                    "Copy URL",
                    ButtonVariant::Outline,
                )
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    let _ = tx.copy_secret(
                        copy_url.clone(),
                        std::time::Duration::from_secs(60),
                    );
                    s.set_notice_banner("Webhook URL copied (clears in 60s)");
                })
                .build(k),
            );
    }

    let tid_rot = task.id.clone();
    let tid_dlv = task.id.clone();
    bar = bar
        .child(
            small_button(
                format!("sched-webhook-rotate/{}", task.id),
                if rotating { "Rotating…" } else { "Rotate token" },
                ButtonVariant::Outline,
            )
            .disabled(!can_operate || rotating)
            .on_press(move |s: &mut AppState| {
                s.rotate_scheduled_task_webhook_token(tid_rot.clone())
            })
            .build(k),
        )
        .child(
            small_button(
                format!("sched-webhook-deliveries/{}", task.id),
                if expanded { "Hide deliveries" } else { "Deliveries" },
                ButtonVariant::Ghost,
            )
            .on_press(move |s: &mut AppState| s.toggle_webhook_deliveries(tid_dlv.clone()))
            .build(k),
        );

    let mut container = col().w_full().gap(8.0).child(bar);
    if !expanded {
        return container;
    }

    let solid_k = solid(k);
    let sc = &solid_k.c;
    let tid_ref = task.id.clone();
    let mut panel = col()
        .key(format!("sched-deliveries/{}", task.id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(solid_k.radius.md)
        .fill(sc.layer_02.alpha(0.5))
        .border(1.0, sc.border_weak)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Recent webhook deliveries")
                        .font(solid_k.ty.small_medium)
                        .color(sc.text_strong),
                )
                .child(el().grow(1.0))
                .child(
                    small_button(
                        format!("sched-deliveries-refresh/{}", task.id),
                        if s.webhook_deliveries_loading { "Refreshing…" } else { "Refresh" },
                        ButtonVariant::Ghost,
                    )
                    .disabled(s.webhook_deliveries_loading)
                    .on_press(move |s: &mut AppState| s.refresh_webhook_deliveries(tid_ref.clone()))
                    .build(&solid_k),
                ),
        );

    if let Some(err) = &s.webhook_deliveries_error {
        panel = panel.child(text(err.clone()).font(k.ty.small).color(c.danger.fg).wrap());
    } else if s.webhook_deliveries_loading && s.webhook_deliveries.is_empty() {
        panel = panel.child(meta_text("Loading deliveries…", k));
    } else if s.webhook_deliveries.is_empty() {
        panel = panel.child(meta_text("No webhook requests received yet.", k));
    } else {
        for dlv in &s.webhook_deliveries {
            let outcome_color = match dlv.outcome.as_str() {
                "accepted" => c.success.fg,
                "coalesced" | "duplicate" | "filtered" | "disabled" => c.warning.fg,
                _ => c.danger.fg,
            };
            let is_selected = s.selected_webhook_delivery_id.as_deref() == Some(dlv.id.as_str());
            let tid_sel = task.id.clone();
            let did_sel = dlv.id.clone();
            let mut row_el = row()
                .key(format!("sched-delivery/{}", dlv.id))
                .role("button")
                .w_full()
                .px(8.0)
                .py(6.0)
                .gap(8.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if is_selected { c.layer_02 } else { c.bg_base.alpha(0.0) })
                .hover_fill(c.layer_02)
                .cursor(Cursor::Pointer)
                .tab_stop(k)
                .on_press(move |s: &mut AppState| {
                    s.select_webhook_delivery(tid_sel.clone(), did_sel.clone())
                })
                .child(text(dlv.method.clone()).font(k.ty.mono).color(c.text_strong))
                .child(status_label(sentence_case(&dlv.outcome.replace('_', " ")), outcome_color, k))
                .child(
                    num(format!("{} B", dlv.body_bytes), meta_font(k), c.text_faint),
                );
            if dlv.signature_verified {
                row_el = row_el.child(status_label("Verified", c.success.fg, k));
            }
            row_el = row_el.child(el().grow(1.0)).child(
                text(dlv.received_at.clone()).font(meta_font(k)).color(c.text_faint),
            );
            panel = panel.child(row_el);

            if is_selected {
                let mut detail = col()
                    .key(format!("sched-delivery-detail/{}", dlv.id))
                    .w_full()
                    .px(10.0)
                    .py(8.0)
                    .gap(6.0)
                    .radius(k.radius.sm)
                    .fill(c.bg_base)
                    .border(1.0, c.border_weak);
                if s.selected_webhook_delivery_loading {
                    detail = detail.child(meta_text("Loading delivery payload…", k));
                } else if let Some(full) =
                    s.selected_webhook_delivery.as_ref().filter(|d| d.summary.id == dlv.id)
                {
                    if let Some(err) = full.summary.error.as_deref().filter(|e| !e.is_empty()) {
                        detail = detail.child(
                            text(format!("Error: {err}"))
                                .font(k.ty.small)
                                .color(c.danger.fg)
                                .wrap(),
                        );
                    }
                    if !full.query.is_empty() {
                        detail = detail.child(
                            text(format!("Query: {}", full.query))
                                .font(k.ty.mono)
                                .color(c.text_muted)
                                .wrap(),
                        );
                    }
                    if !full.headers.is_empty() {
                        let hdr_text = full
                            .headers
                            .iter()
                            .map(|(k, v)| format!("{k}: {v}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        detail = detail.child(
                            labelled(
                                "Headers",
                                text(hdr_text).font(k.ty.mono).color(c.text_muted).wrap(),
                                k,
                            )
                            .w_full(),
                        );
                    }
                    if !full.body.is_empty() {
                        let label = if full.body_truncated { "Body (truncated)" } else { "Body" };
                        detail = detail.child(
                            labelled(
                                label,
                                text(full.body.clone())
                                    .font(k.ty.mono)
                                    .color(c.text_base)
                                    .wrap(),
                                k,
                            )
                            .w_full(),
                        );
                    }
                    if let Some(prompt) =
                        full.rendered_prompt.as_deref().filter(|p| !p.is_empty())
                    {
                        detail = detail.child(
                            labelled(
                                "Rendered prompt",
                                text(prompt.to_owned())
                                    .font(k.ty.small)
                                    .color(c.text_base)
                                    .wrap(),
                                k,
                            )
                            .w_full(),
                        );
                    }
                }
                panel = panel.child(detail);
            }
        }
    }

    container = container.child(panel);
    container
}

/// A workflow's question: what it asks, what it links to, and its choices. A choice that needs a
/// reason opens a field for one.
fn question_card(s: &AppState, q: &WorkflowQuestion, k: &Kit) -> El {
    let k = &solid(k);
    let c = &k.c;
    let ask = q.ask();
    let id = (q.run_id.clone(), q.name.clone());
    let reply = s.workflow_replies.get(&id);
    let sending = reply.and_then(|r| r.sending.as_deref());
    let picked = reply
        .and_then(|r| r.choice.as_deref())
        .and_then(|choice| ask.choices.iter().find(|c| c.value == choice && c.require_reason));
    let locked = !s.can("orchestration:operate") || sending.is_some();

    let mut body_col = col().grow(1.0).shrink().min_w(0.0).gap(10.0).child(
        row()
            .w_full()
            .gap(8.0)
            .items_start()
            .child(
                text(ask.title)
                    .grow(1.0)
                    .shrink()
                    .font(k.ty.body_medium)
                    .color(c.text_strong)
                    .wrap(),
            )
            .children(
                s.workflows
                    .runs
                    .iter()
                    .find(|r| r.run_id == q.run_id)
                    .map(|r| {
                        row()
                            .h(k.ty.body_medium.line_height)
                            .shrink_by(0.0)
                            .center_y()
                            .child(
                                text(r.workflow.clone())
                                    .font(meta_font(k))
                                    .color(c.text_faint),
                            )
                    }),
            ),
    );
    if let Some(body) = &ask.body {
        use std::hash::{Hash, Hasher};
        let trimmed = body.trim();
        let mut bh = crate::ui::theme::FastHasher::new();
        trimmed.hash(&mut bh);
        let ver = (crate::ui::theme::is_dark(k), bh.finish(), trimmed.len());
        body_col = body_col.child(crate::ui::custom::memo(
            format!("wf-ask-md/{}/{}", q.run_id, q.name),
            ver,
            || {
                crate::ui::timeline::build_scroll_wide_markdown(
                    Markdown::new(trimmed)
                        .selectable(true)
                        .on_link_tx(AppState::handle_markdown_link_tx)
                        .on_link_hover(AppState::handle_markdown_link_hover),
                    trimmed,
                    840.0,
                    k,
                )
            },
        ));
    }
    if !ask.links.is_empty() {
        body_col = body_col.child(row().w_full().gap(12.0).flex_wrap().children(
            ask.links.into_iter().enumerate().map(|(i, (label, url))| {
                text(format!("{label} ↗"))
                    .key(format!("wf-link/{}/{}/{i}", q.run_id, q.name))
                    .role("link")
                    .label(label)
                    .cursor(Cursor::Pointer)
                    .tab_stop(k)
                    .on_press(move |_: &mut AppState| open_external_url(&url))
                    .font(k.ty.small_medium)
                    .color(c.text_accent)
            }),
        ));
    }

    if let Some(choice) = picked {
        let value = choice.value.clone();
        let empty = reply.is_none_or(|r| r.reason.text.trim().is_empty());
        let send = {
            let (id, value) = (id.clone(), value.clone());
            move |s: &mut AppState| {
                s.answer_workflow_question(id.0.clone(), id.1.clone(), value.clone());
            }
        };
        let submit = send.clone();
        let (edited, cancelled) = (id.clone(), id.clone());
        body_col = body_col
            .child(
                text(format!("Reason for “{value}”"))
                    .font(k.ty.small_medium)
                    .color(c.text_muted),
            )
            .children(choice.description.clone().map(|d| {
                text(d).font(k.ty.small).color(c.text_muted).wrap()
            }))
            .children(reply.map(|r| {
                TextInput::new(&r.reason)
                    .width(None)
                    .placeholder("The workflow needs a reason for this choice")
                    .on_edit(move |s: &mut AppState| {
                        &mut s.workflow_replies.entry(edited.clone()).or_default().reason
                    })
                    .on_submit(move |s: &mut AppState, _| submit(s))
                    .build(&field_kit(k))
                    .key(workflow_reason_key(&q.run_id, &q.name))
                    .w_full()
            }))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        small_button(
                            format!("wf-reason-send/{}/{}", q.run_id, q.name),
                            if sending.is_some() { "Sending…".to_owned() } else { value },
                            ButtonVariant::Contrast,
                        )
                        .disabled(locked || empty)
                        .on_press(send)
                        .build(k),
                    )
                    .child(
                        small_button(
                            format!("wf-reason-back/{}/{}", q.run_id, q.name),
                            "Back",
                            ButtonVariant::Outline,
                        )
                        .disabled(sending.is_some())
                        .on_press(move |s: &mut AppState| {
                            s.cancel_workflow_reason(&cancelled.0, &cancelled.1)
                        })
                        .build(k),
                    ),
            );
    } else {
        let explained: Vec<El> = ask
            .choices
            .iter()
            .filter_map(|choice| Some((choice, choice.description.as_deref()?)))
            .map(|(choice, what)| {
                text(format!("{}: {what}", choice.value))
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap()
            })
            .collect();
        if !explained.is_empty() {
            body_col = body_col.child(col().w_full().gap(2.0).children(explained));
        }
        if ask.choices.is_empty() {
            body_col = body_col.child(
                text("This question has no choices r3 can show. Answer it in T3 Code.")
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .wrap(),
            );
        } else {
            body_col = body_col.child(row().w_full().gap(6.0).flex_wrap().children(
                ask.choices.into_iter().enumerate().map(|(i, choice)| {
                    let (run_id, name) = id.clone();
                    let label = if sending == Some(choice.value.as_str()) {
                        "Sending…".to_owned()
                    } else if choice.require_reason {
                        format!("{}…", choice.value)
                    } else {
                        choice.value.clone()
                    };
                    small_button(
                        format!("wf-choice/{}/{}/{i}", q.run_id, q.name),
                        label,
                        if i == 0 { ButtonVariant::Contrast } else { ButtonVariant::Neutral },
                    )
                    .disabled(locked)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.choose_workflow_answer(run_id.clone(), name.clone(), &choice);
                        s.apply_pending_layout_effects(tx);
                    })
                    .build(k)
                }),
            ));
        }
    }
    let body_col = body_col.children(reply.and_then(|r| r.error.clone()).map(|error| {
        text(error).font(k.ty.small).color(c.danger.fg).wrap()
    }));
    // Keep the alert card clearly elevated and separate from the grouped lists below.
    let inner = row()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .items_start()
        .radius(k.radius.lg)
        .fill(c.warning.fg.alpha(0.06))
        .child(
            row()
                .h(k.ty.body_medium.line_height)
                .shrink_by(0.0)
                .center_y()
                .child(icon(&ICON_ALERT, 16.0).color(c.warning.fg)),
        )
        .child(body_col);
    elevate_raised(
        col()
            .key(format!("wf-q-{}-{}", q.run_id, q.name))
            .w_full()
            .radius(k.radius.lg)
            .fill(c.layer_01)
            .border(1.0, c.warning.fg.alpha(0.35))
            .child(inner),
        k,
    )
}

/// What an empty list of what the server sends says, by whether it has arrived.
fn feed_note(s: &AppState, feed: &FeedState, loading: &str, offline: &str, empty: &str, k: &Kit) -> El {
    let (line, color) = match feed {
        FeedState::Ready => (empty.to_owned(), k.c.text_muted),
        _ if !s.connection.is_live() => (offline.to_owned(), k.c.text_muted),
        FeedState::Loading => (loading.to_owned(), k.c.text_muted),
        FeedState::Failed(error) => (error.clone(), k.c.danger.fg),
    };
    text(line).font(k.ty.small).color(color).wrap()
}

/// Inline editor panel for workflow definition files (`workflows.getDefinition` / save / delete).
fn workflow_definitions_panel(s: &AppState, k: &Kit) -> El {
    let solid_k = solid(k);
    let c = &solid_k.c;
    let fk = field_kit(&solid_k);
    let defs_state = &s.workflow_defs;
    let can_read = !s.connection.is_live() || s.can("filesystem:read");
    let can_edit = s.can("terminal:operate");
    let busy = defs_state.saving || defs_state.deleting;

    let mut panel = col()
        .key("wf-defs-panel")
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(solid_k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_base);

    let mut hdr = row()
        .key("wf-def-header")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text("Workflow definitions")
                .font(solid_k.ty.ui_medium)
                .color(c.text_strong),
        );
    if let Some(defs) = &defs_state.data
        && !defs.directory.is_empty()
    {
        hdr = hdr.child(
            text(defs.directory.clone())
                .font(solid_k.ty.mono)
                .color(c.text_faint)
                .shrink()
                .truncate(),
        );
    }
    hdr = hdr.child(el().grow(1.0)).child(
        small_button(
            "wf-def-reload",
            if defs_state.loading { "Loading…" } else { "Reload" },
            ButtonVariant::Ghost,
        )
        .disabled(!can_read || defs_state.loading || busy)
        .on_press(|s: &mut AppState| s.load_workflow_definitions())
        .build(&solid_k),
    );
    panel = panel.child(hdr);

    if let Some(err) = &defs_state.error {
        panel = panel.child(
            text(err.clone())
                .key("wf-def-error")
                .font(solid_k.ty.small)
                .color(c.danger.fg)
                .wrap(),
        );
    }

    if defs_state.loading && defs_state.data.is_none() {
        return panel.child(meta_text("Loading workflow definitions…", &solid_k).key("wf-def-loading"));
    }

    let Some(defs) = &defs_state.data else {
        return panel.child(
            meta_text("No workflow definition folder is configured on this server.", &solid_k)
                .key("wf-def-unconfigured"),
        );
    };

    if let Some(prob) = defs.problem.as_deref().filter(|p| !p.is_empty()) {
        panel = panel.child(
            text(prob.to_owned())
                .key("wf-def-global-problem")
                .font(solid_k.ty.small)
                .color(c.warning.fg)
                .wrap(),
        );
    }

    let mut file_bar = row().key("wf-def-files").w_full().gap(6.0).center_y().flex_wrap();
    for file in &defs.files {
        let is_selected = defs_state.selected_file.as_deref() == Some(file.name.as_str());
        let fname = file.name.clone();
        let label = if file.problems.is_empty() {
            file.name.clone()
        } else {
            format!("{} ({})", file.name, file.problems.len())
        };
        file_bar = file_bar.child(
            small_button(
                format!("wf-def-file/{}", file.name),
                label,
                if is_selected { ButtonVariant::Contrast } else { ButtonVariant::Outline },
            )
            .disabled(busy)
            .on_press(move |s: &mut AppState| s.select_workflow_definition_file(fname.clone()))
            .build(&solid_k),
        );
    }
    if let Some(sel) = defs_state.selected_file.as_deref()
        && !defs.files.iter().any(|f| f.name == sel)
    {
        file_bar = file_bar.child(
            small_button(format!("wf-def-file/{sel}"), format!("{sel} (new)"), ButtonVariant::Contrast)
                .build(&solid_k),
        );
    }
    if !defs.single {
        file_bar = file_bar
            .child(
                TextInput::new(&defs_state.new_file_name)
                    .width(Some(150.0))
                    .label("New definition file name")
                    .placeholder("triage.ts")
                    .disabled(!can_edit || busy)
                    .on_edit(|s: &mut AppState| &mut s.workflow_defs.new_file_name)
                    .on_submit(|s: &mut AppState, _| s.create_workflow_definition_file())
                    .build(&fk)
                    .key("wf-def-new-name"),
            )
            .child(
                small_button("wf-def-create", "New file", ButtonVariant::Outline)
                    .disabled(!can_edit || busy)
                    .on_press(|s: &mut AppState| s.create_workflow_definition_file())
                    .build(&solid_k),
            );
    }
    panel = panel.child(file_bar);

    if let Some(sel_name) = defs_state.selected_file.clone() {
        let entry = defs_state.selected_file_entry();
        if let Some(entry) = entry
            && !entry.workflows.is_empty()
        {
            panel = panel.child(
                meta_text(format!("Defines: {}", entry.workflows.join(", ")), &solid_k)
                    .key("wf-def-defines"),
            );
        }

        panel = panel.child(
            TextArea::new(&defs_state.editor)
                .width(None)
                .label(format!("Workflow definition {sel_name}"))
                .placeholder("Write workflow definition code…")
                .auto_grow(8, 22)
                .return_inserts_newline(true)
                .disabled(!can_edit || busy)
                .on_edit(|s: &mut AppState| &mut s.workflow_defs.editor)
                .build(&fk)
                .key("wf-def-editor")
                .w_full(),
        );

        let all_problems: Vec<_> = if !defs_state.save_problems.is_empty() {
            defs_state.save_problems.iter().collect()
        } else {
            entry
                .map(|e| e.problems.iter().collect::<Vec<_>>())
                .unwrap_or_default()
        };
        if !all_problems.is_empty() {
            let mut probs = col()
                .key("wf-def-problems")
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(4.0)
                .radius(solid_k.radius.sm)
                .fill(c.danger.fg.alpha(0.08))
                .border(1.0, c.danger.fg.alpha(0.3));
            for p in all_problems {
                let prefix = match (&p.file, p.line) {
                    (Some(f), Some(l)) => format!("{f}:{l}: "),
                    (None, Some(l)) => format!("Line {l}: "),
                    (Some(f), None) => format!("{f}: "),
                    (None, None) => String::new(),
                };
                probs = probs.child(
                    text(format!("{prefix}{}", p.message))
                        .font(solid_k.ty.small)
                        .color(c.danger.fg)
                        .wrap(),
                );
            }
            panel = panel.child(probs);
        }

        let exists_on_server = entry.is_some();
        let del_name = sel_name.clone();
        let mut actions = row().key("wf-def-actions").w_full().gap(8.0).center_y();
        if defs_state.is_dirty() && !busy {
            actions = actions.child(meta_text("Unsaved changes", &solid_k));
        }
        actions = actions.child(el().grow(1.0));
        if !defs.single && exists_on_server {
            actions = actions.child(
                small_button(
                    "wf-def-delete",
                    if defs_state.deleting { "Deleting…" } else { "Delete file" },
                    ButtonVariant::Outline,
                )
                .disabled(!can_edit || busy)
                .on_press(move |s: &mut AppState| s.delete_workflow_definition(del_name.clone()))
                .build(&solid_k),
            );
        }
        actions = actions.child(
            small_button(
                "wf-def-save",
                if defs_state.saving { "Saving…" } else { "Save definition" },
                ButtonVariant::Contrast,
            )
            .disabled(!can_edit || busy)
            .on_press(|s: &mut AppState| s.save_workflow_definition())
            .build(&solid_k),
        );
        panel = panel.child(actions);
    } else {
        panel = panel.child(
            meta_text("No workflow definition files yet. Create one above to begin.", &solid_k)
                .key("wf-def-empty"),
        );
    }

    panel
}

/// A source of events and where all of its events land, if the user made a rule for it.
fn hub_source_row(s: &AppState, source: &str, active: usize, k: &Kit) -> El {
    let c = &k.c;
    let is_github = source == "github";
    let route = s.hub_source_route(source);
    let in_hub = match active {
        0 => "Nothing in Hub now".to_owned(),
        n => count(n, "event in Hub", "events in Hub"),
    };
    let about = if is_github && active == 0 && !s.has_github_hub_automation() {
        "Reviews, checks and comments on your pull requests".to_owned()
    } else {
        in_hub
    };
    let name = source.to_owned();
    let mut item = row()
        .key(format!("hub-source/{source}"))
        .w_full()
        .px(16.0)
        .py(11.0)
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(row_glyph(
            format!("hub-source-glyph/{source}"),
            false,
            false,
            None,
            source_mark(source, false, c.text_muted, k),
            k,
        ))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .flex_basis(150.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(source_label(source)).font(k.ty.ui_medium).color(c.text_strong).truncate(),
                )
                .child(text(about).font(k.ty.small).color(c.text_muted).truncate()),
        );
    item = item.child(hub_route_choice(
        &format!("hub-source-route/{source}"),
        route,
        &std::array::from_fn::<_, 5, _>(|i| i.checked_sub(1).map(|i| HubRoute::ALL[i])),
        move |s: &mut AppState, route| s.set_hub_source_route(&name, route),
        k,
    ));
    if is_github {
        item = item.child(
            small_button("hub-github-open", "Set up with agent", ButtonVariant::Outline)
                .icon(&ICON_SPARK)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if s.start_github_hub_setup() {
                        s.apply_pending_layout_effects(tx);
                    }
                })
                .build(k),
        );
    }
    item
}

fn hub_code(key: &str, words: String, k: &Kit) -> El {
    let c = &k.c;
    col()
        .key(key.to_owned())
        .w_full()
        .px(12.0)
        .py(10.0)
        .radius(k.radius.sm)
        .fill(c.bg_base)
        .border(1.0, c.border_weak)
        .child(
            text(words)
                .w_full()
                .font(k.ty.small.mono())
                .color(c.text_base)
                .selectable(true)
                .wrap_anywhere(),
        )
}

/// Pushes an event by hand, and shows the command that would do the same.
fn hub_tester_card(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let k = &solid(k);
    let fk = field_kit(k);
    let tester = &s.hub_tester;
    let presets = row().key("hub-test-presets").w_full().gap(6.0).flex_wrap().children(
        HubTestPreset::ALL.map(|preset| {
            small_button(
                format!("hub-test-preset/{}", preset.name()),
                preset.label(),
                if tester.preset == preset { ButtonVariant::Neutral } else { ButtonVariant::Ghost },
            )
            .on_press(move |s: &mut AppState| s.pick_hub_test(preset))
            .build(k)
            .a11y_selected(tester.preset == preset)
        }),
    );
    let commands = s.hub_test_commands();
    let can_run = commands.is_ok();
    let same = match commands {
        Ok(commands) => hub_code("hub-test-command", commands.join("\n"), k),
        Err(error) => text(error)
            .key("hub-test-problem")
            .w_full()
            .font(k.ty.small)
            .color(c.danger.fg)
            .wrap(),
    };
    let result = tester.result.as_ref().map(|result| {
        let (words, color) = match result {
            Ok(words) => (words, c.success.fg),
            Err(words) => (words, c.danger.fg),
        };
        text(words.clone())
            .key("hub-test-result")
            .role("status")
            .shrink()
            .min_w(0.0)
            .font(k.ty.small)
            .color(color)
            .wrap()
    });
    let went = matches!(tester.result, Some(Ok(_)));
    col()
        .key("hub-tester")
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .radius(k.radius.lg)
        .fill(c.layer_01)
        .border(1.0, c.border_weak)
        .child(presets)
        .child(
            TextArea::new(&tester.json)
                .width(None)
                .label("Event as JSON")
                .placeholder("{ \"title\": \"…\" }")
                .auto_grow(4, 14)
                .return_inserts_newline(true)
                .on_edit(|s: &mut AppState| &mut s.hub_tester.json)
                .on_submit(|s: &mut AppState, _: &mut Tx| s.run_hub_test())
                .build(&fk)
                .key("hub-test-json")
                .w_full(),
        )
        .child(
            col()
                .w_full()
                .gap(5.0)
                .child(text("The same from a script").font(k.ty.small_medium).color(c.text_muted))
                .child(same),
        )
        .child(
            row()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    small_button("hub-test-run", "Run", ButtonVariant::Contrast)
                        .disabled(!can_run)
                        .on_press(AppState::run_hub_test)
                        .build(k),
                )
                .children(result)
                .children(went.then(|| {
                    small_button("hub-test-show", "Show in Hub", ButtonVariant::Ghost)
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.open_master_home(tx))
                        .build(k)
                })),
        )
}

/// What reaches Hub from outside: where each source lands, a push to try it, and how scripts and
/// agents do it.
fn hub_events_section(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let tester = &s.hub_tester;
    let mut sources = s.hub_sources();
    for rule in &s.persisted.hub_source_routes {
        if !sources.iter().any(|(source, _)| *source == rule.source) {
            sources.push((rule.source.clone(), 0));
        }
    }
    let github = sources.iter().position(|(source, _)| source == "github");
    let github = github.map_or(("github".to_owned(), 0), |at| sources.remove(at));
    let rows = std::iter::once(github)
        .chain(sources)
        .map(|(source, active)| hub_source_row(s, &source, active, k))
        .collect();
    col()
        .key("hub-events-section")
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text("Hub events").font(k.ty.ui_medium).color(c.text_strong).nowrap())
                .child(text("r3 hub").font(k.ty.small.mono()).color(c.text_faint).nowrap())
                .child(el().grow(1.0))
                .child(
                    small_button(
                        "hub-guide-toggle",
                        if tester.shows_guide { "Hide guide" } else { "CLI & r3-hub guide" },
                        ButtonVariant::Ghost,
                    )
                    .on_press(|s: &mut AppState| s.hub_tester.shows_guide ^= true)
                    .build(k)
                    .expanded(tester.shows_guide),
                )
                .child(
                    small_button(
                        "hub-test-toggle",
                        if tester.is_open { "Hide test" } else { "Test r3 hub push" },
                        ButtonVariant::Outline,
                    )
                    .on_press(|s: &mut AppState| s.hub_tester.is_open ^= true)
                    .build(k)
                    .expanded(tester.is_open),
                ),
        )
        .child(grouped_list_card(rows, k))
        .children(tester.is_open.then(|| hub_tester_card(s, k)))
        .children(tester.shows_guide.then(|| {
            col()
                .key("hub-guide")
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text("For scripts, and for an agent to read. r3 hub guide prints it too.")
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .truncate(),
                        )
                        .child(
                            small_button("hub-guide-copy", "Copy guide", ButtonVariant::Outline)
                                .on_press(|s: &mut AppState, tx: &mut Tx| {
                                    tx.copy(GUIDE.to_owned());
                                    s.set_notice_banner("Guide copied");
                                })
                                .build(k),
                        ),
                )
                .child(
                    hub_code("hub-guide-text", GUIDE.trim_end().to_owned(), k)
                        .max_h(300.0)
                        .scroll(ScrollSpec { stick_bottom: false }),
                )
        }))
}

pub fn automations_workspace(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let can_operate = s.can("orchestration:operate");

    let refresh = refresh_icon_button(
        "automations-refresh",
        "Refresh automations",
        "Refreshing automations…",
        s.is_refresh_spinning(RefreshTarget::Automations),
        |s: &mut AppState| s.refresh_automations(),
        k,
    );

    let mut content = col().w_full().max_w(960.0).gap(28.0);
    if let Some(bar) = crate::ui::environments_map::hub_env_bar(s, k) {
        content = content.child(bar);
    }

    // 1. Open Workflow Questions
    if !s.workflows.questions.is_empty() {
        let mut q_col = col().w_full().gap(10.0);
        q_col = q_col.child(
            text("Waiting for your answer").font(k.ty.ui_medium).color(c.text_strong),
        );
        for q in &s.workflows.questions {
            q_col = q_col.child(question_card(s, q, k));
        }
        content = content.child(q_col);
    }

    // 2. Workflow Runs
    let mut wf_col = col().w_full().gap(10.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                text("Workflow runs").font(k.ty.ui_medium).color(c.text_strong),
            )
            .child(el().grow(1.0))
            .children((s.workflows_feed == FeedState::Ready).then(|| {
                num(
                    count_label(s.workflows.workflows.len(), "workflow", "workflows"),
                    meta_font(k),
                    c.text_faint,
                )
            }))
            .child(
                small_button(
                    "wf-defs-toggle",
                    if s.workflow_defs.open { "Hide definitions" } else { "Definitions" },
                    ButtonVariant::Outline,
                )
                .on_press(|s: &mut AppState| s.toggle_workflow_definitions())
                .build(k),
            )
            .child(refresh),
    );
    if s.workflow_defs.open {
        wf_col = wf_col.child(workflow_definitions_panel(s, k));
    }

    if s.workflows.runs.is_empty() || matches!(s.workflows_feed, FeedState::Failed(_)) {
        wf_col = wf_col.child(feed_note(
            s,
            &s.workflows_feed,
            "Loading workflow runs…",
            "Connect to a server to see its workflows.",
            "No workflow has run on this server yet.",
            k,
        ));
    }
    if !s.workflows.runs.is_empty() {
        let wf_rows: Vec<El> = s
            .workflows
            .runs
            .iter()
            .map(|run| {
                let status_color = match run.status.as_str() {
                    "completed" => c.success.fg,
                    "running" => c.text_accent,
                    "waiting" | "paused" => c.warning.fg,
                    "failed" => c.danger.fg,
                    _ => c.text_muted,
                };
                let run_id_res = run.run_id.clone();
                let run_id_can = run.run_id.clone();
                let can_resume = matches!(run.status.as_str(), "paused" | "waiting");
                let can_cancel = matches!(run.status.as_str(), "running" | "waiting" | "paused");

                let mut top = row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(if run.title.is_empty() {
                            run.workflow.clone()
                        } else {
                            run.title.clone()
                        })
                        .grow(1.0)
                        .shrink()
                        .font(k.ty.ui_medium)
                        .color(c.text_strong)
                        .truncate(),
                    )
                    .children((!run.title.is_empty()).then(|| {
                        text(run.workflow.clone()).font(meta_font(k)).color(c.text_faint)
                    }))
                    .child(status_label(sentence_case(&run.status), status_color, k));

                if can_resume {
                    top = top.child(
                        small_button("", "Resume", ButtonVariant::Ghost)
                            .disabled(!can_operate)
                            .on_press(move |s: &mut AppState| s.resume_workflow(run_id_res.clone()))
                            .build(k),
                    );
                }
                if can_cancel {
                    top = top.child(
                        small_button("", "Cancel", ButtonVariant::Ghost)
                            .disabled(!can_operate)
                            .on_press(move |s: &mut AppState| s.cancel_workflow(run_id_can.clone()))
                            .build(k),
                    );
                }

                let mut item = col()
                    .key(format!("wf-run-{}", run.run_id))
                    .w_full()
                    .px(16.0)
                    .py(11.0)
                    .gap(4.0)
                    .child(top);

                if let Some(detail) = run.detail.as_deref().filter(|d| !d.is_empty()) {
                    item = item.child(
                        text(detail.to_owned())
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                    );
                }
                item
            })
            .collect();
        wf_col = wf_col.child(grouped_list_card(wf_rows, k));
    }
    content = content.child(wf_col);

    // 3. Scheduled tasks, with the form for one
    let form_open = s.new_task_form_open;
    let edited = s.new_task.editing.as_deref().map(|task| task.id.as_str());
    let creating = s.new_task.saving && edited.is_none();
    let mut sched_col = col().w_full().gap(10.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(text("Scheduled tasks").font(k.ty.ui_medium).color(c.text_strong))
            .child(el().grow(1.0))
            .children((!form_open || edited.is_some()).then(|| {
                small_button(
                    "sched-new-btn",
                    if creating { "Creating task…" } else { "New task" },
                    ButtonVariant::Outline,
                )
                .icon(&ICON_PLUS)
                .disabled(!can_operate || (s.new_task.saving && !creating))
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.open_new_task();
                    show_task_form(s, tx);
                })
                .build(k)
            })),
    );
    // A task is changed where it is. One that is no longer listed keeps its form at the top.
    let in_place =
        edited.is_some_and(|id| form_open && s.scheduled_tasks.iter().any(|t| t.id == id));
    let failed = matches!(s.scheduled_tasks_feed, FeedState::Failed(_));
    if form_open && !in_place {
        sched_col = sched_col.child(task_form(s, false, k));
    } else if s.scheduled_tasks.is_empty() || failed {
        sched_col = sched_col.child(feed_note(
            s,
            &s.scheduled_tasks_feed,
            "Loading scheduled tasks…",
            "Connect to a server to see its scheduled tasks.",
            "Nothing is scheduled. Add a task to have an agent run a prompt on a timer.",
            k,
        ));
    }
    if !s.scheduled_tasks.is_empty() {
        let task_rows: Vec<El> = s
            .scheduled_tasks
            .iter()
            .map(|task| {
                if in_place && edited == Some(task.id.as_str()) {
                    task_form(s, true, k)
                } else {
                    task_row(s, task, k)
                }
            })
            .collect();
        sched_col = sched_col.child(grouped_list_card(task_rows, k));
    }

    content = content.child(sched_col);

    // 4. What reaches Hub from outside
    content = content.child(hub_events_section(s, k));

    let scroll = scroll_pane(
        "automations-area",
        "automations-scroll",
        col()
            .px(20.0)
            .py(16.0)
            .items_center()
            .scroll(ScrollSpec::default())
            .child(content),
        k,
    );

    col()
        .key("automations-workspace")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroll)
}

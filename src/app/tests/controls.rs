#![forbid(unsafe_code)]

use super::harness::{click, mount, press, runtime, settle};
use super::*;

fn ask(rt: &mut Runtime<AppState>, target: DeleteTarget) {
    rt.update(|s, tx| s.ask_delete(target, tx));
    settle(rt);
}

#[test]
fn deleting_a_thread_asks_first() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let id = "thr-ws-backpressure".to_owned();
    let kept = |rt: &Runtime<AppState>| rt.state.thread_by_id("thr-ws-backpressure").is_some();

    ask(&mut rt, DeleteTarget::Thread(id.clone()));
    assert!(rt.find("confirm-delete-btn").is_some());
    assert!(kept(&rt));

    press(&mut rt, Key::Text("x".into()));
    assert!(rt.state.composer.text.is_empty(), "typing stays out of the message behind it");
    press(&mut rt, Key::Escape);
    assert!(rt.find("confirm-delete-btn").is_none());
    assert!(kept(&rt));

    ask(&mut rt, DeleteTarget::Thread(id.clone()));
    click(&mut rt, "confirm-delete-cancel");
    assert!(kept(&rt));

    ask(&mut rt, DeleteTarget::Thread(id.clone()));
    press(&mut rt, Key::Enter);
    assert!(rt.find("confirm-delete-btn").is_none());
    assert!(kept(&rt), "a stray Return deletes nothing");

    ask(&mut rt, DeleteTarget::Thread(id));
    click(&mut rt, "confirm-delete-btn");
    assert!(!kept(&rt));
}

#[test]
fn an_unsent_draft_is_deleted_without_asking() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| {
        let project = s.projects[0].id.clone();
        s.launch_new_thread_for_project(Some(project));
    });
    settle(&mut rt);
    let draft = rt.state.selected_thread.clone().expect("a draft is open");
    assert!(rt.state.draft_threads.contains(&draft));

    ask(&mut rt, DeleteTarget::Thread(draft.clone()));
    assert!(rt.state.pending_delete.is_none());
    assert!(rt.state.thread_by_id(&draft).is_none());
}

#[test]
fn a_project_with_threads_confirms_and_force_removes_project_and_threads() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let project = rt.state.threads[0].project_id.clone();
    let count = rt
        .state
        .threads
        .iter()
        .filter(|t| t.project_id == project && t.deleted_at.is_none())
        .count();
    assert!(count > 0);
    rt.update(|s, _| {
        s.settings_tab = SettingsTab::Projects;
        s.open_modal(ActiveModal::Settings);
    });
    ask(&mut rt, DeleteTarget::Project(project.clone()));
    assert!(rt.find("confirm-delete-cancel").is_some());
    assert!(
        rt.find("confirm-delete-btn").is_some(),
        "project with threads must allow force-removing after confirmation"
    );
    let prompt = rt.state.delete_prompt().expect("delete prompt");
    assert!(
        prompt.title.contains(&count.to_string()),
        "confirmation title must state how many threads will be deleted: {}",
        prompt.title
    );

    // Escape cancels cleanly and keeps Settings open underneath.
    press(&mut rt, Key::Escape);
    assert!(rt.state.pending_delete.is_none());
    assert_eq!(rt.state.active_modal, ActiveModal::Settings, "Settings stays open under it");
    assert!(rt.state.projects.iter().any(|p| p.id == project));

    // Confirming removes the project and its threads.
    ask(&mut rt, DeleteTarget::Project(project.clone()));
    click(&mut rt, "confirm-delete-btn");
    assert!(rt.state.projects.iter().all(|p| p.id != project));
    assert!(rt.state.threads.iter().all(|t| t.project_id != project));
}

#[test]
fn letters_open_what_the_panel_launcher_lists() {
    let mut rt = runtime(AppState::new_with_fixtures());
    click(&mut rt, "inspector-toggle");
    assert!(rt.find("rp-empty-launcher").is_some());

    // While the message has the keyboard, a letter is part of the message.
    rt.update(|s, _| s.composer.focused = true);
    assert!(!rt.state.panel_letters_active());

    rt.update(|s, _| s.composer.focused = false);
    press(&mut rt, Key::Text("d".into()));
    assert!(rt.find("rp-tab/diff").is_some());

    // The + menu takes letters wherever the keyboard is.
    click(&mut rt, "rp-add-toggle");
    press(&mut rt, Key::Text("f".into()));
    assert!(rt.find("rp-tab/files").is_some());
    assert!(!rt.state.right_panel_add_menu_open);
    assert!(rt.state.composer.text.is_empty());
}

#[test]
fn new_thread_defaults_are_remembered() {
    let mut state = AppState::new_with_fixtures();
    state.set_new_thread_supervised(true);
    state.set_new_thread_worktree(true);
    assert_eq!(state.new_thread_runtime_mode, "approval-required");
    assert!(state.persisted.new_thread_supervised && state.persisted.new_thread_worktree);
}

#[test]
fn a_file_search_that_finds_nothing_says_so() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| {
        s.open_right_panel_files();
        s.file_search_query = TextEdit::new("nothing in here says this");
        s.run_file_search();
    });
    settle(&mut rt);
    assert!(rt.state.showing_file_search());
    assert!(rt.state.file_search_matches.is_empty());
    click(&mut rt, "files-search-clear");
    assert!(!rt.state.showing_file_search());
    assert!(rt.find("files-search-clear").is_none());
}

#[test]
fn numbers_and_platforms_read_naturally() {
    use crate::ui::theme::{group_digits, platform_label};
    assert_eq!(group_digits(0), "0");
    assert_eq!(group_digits(999), "999");
    assert_eq!(group_digits(1_000), "1,000");
    assert_eq!(group_digits(1_234_567), "1,234,567");
    assert_eq!(platform_label("darwin", "aarch64"), "macOS, arm64");
    assert_eq!(platform_label("linux", "x64"), "Linux, x64");
    assert_eq!(platform_label("", ""), "Unknown");
}

#[test]
fn terminal_columns_line_up_from_the_first_frame() {
    let mut state = AppState::new_with_fixtures();
    let first = state.terminal_cell_w;
    state.terminal_open = true;
    let rt = runtime(state);
    let measured = rt.state.terminal_cell_w;
    assert!((first - measured).abs() < 0.005, "starts at {first}, the font is {measured}");
}

#[test]
fn a_new_task_runs_where_and_on_what_the_form_says() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Automations);
    let project = state.active_thread().unwrap().project_id.clone();
    let (first, second) = (state.providers[0].clone(), state.providers[1].clone());
    let slug = |p: &crate::protocol::ServerProvider| {
        p.models.iter().find(|m| m.is_legacy != Some(true)).unwrap().slug.clone()
    };
    let model = |s: &AppState| s.new_task_model().map(|m| (m.provider_label().to_owned(), m.model));
    let on = |p: &crate::protocol::ServerProvider| Some((p.instance_id.clone(), slug(p)));

    // The project's default comes first, then the server's, if they can run.
    assert_eq!(state.new_task_project().unwrap().id, project);
    let settings = |instance: &str, slug: &str| {
        crate::protocol::DefaultModels::from_settings(&serde_json::json!({
            "defaultModelSelection": { "instanceId": instance, "model": slug },
            "projectSettingsOverrides": { "elsewhere": { "defaultModelSelection": null } },
        }))
    };
    state.projects.iter_mut().for_each(|p| p.default_model_selection = None);
    state.default_models = settings(&second.instance_id, &slug(&second));
    assert_eq!(model(&state), on(&second));
    state.default_models.by_project.insert(
        project.clone(),
        crate::protocol::ModelSelection::new(&first.instance_id, slug(&first)),
    );
    assert_eq!(model(&state), on(&first));
    let signed_out = crate::protocol::ServerProviderAuth { status: "unauthenticated".to_owned(), ..Default::default() };
    state.providers[0].auth = Some(signed_out.clone());
    assert_eq!(model(&state), on(&second), "a signed-out provider cannot run it");
    state.default_models = settings("gone", "model");
    assert_ne!(model(&state).unwrap().0, first.instance_id);
    state.providers.iter_mut().for_each(|p| p.auth = Some(signed_out.clone()));
    assert_eq!(model(&state), None, "and no made-up model stands in");
    state.providers.iter_mut().for_each(|p| p.auth = None);

    // The form shows both via native menus, and creates the task with what is picked.
    let other = state.new_task_projects().find(|p| p.id != project).unwrap().clone();
    let mut rt = mount(state);
    rt.click("sched-new-btn");
    rt.frame(1.0 / 60.0);
    rt.click("sched-new-project-trigger");
    rt.frame(2.0 / 60.0);
    assert!(rt.state.new_task.menu_open());
    assert!(rt.popup_menu().is_some());
    rt.resolve_popup(Some(&format!("proj:{}", other.id))).unwrap();
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.new_task_project().unwrap().id, other.id);
    assert!(!rt.state.new_task.menu_open());
    let picked = rt
        .state
        .new_task_models()
        .last()
        .map(|(p, m)| (p.instance_id.clone(), m.slug.clone()))
        .unwrap();
    rt.click("sched-new-model-trigger");
    rt.frame(4.0 / 60.0);
    assert!(rt.state.new_task.menu_open());
    assert!(rt.popup_menu().is_some());
    rt.resolve_popup(None).unwrap();
    rt.frame(5.0 / 60.0);
    assert!(!rt.state.new_task.menu_open() && rt.state.new_task_form_open);
    rt.click("sched-new-model-trigger");
    rt.frame(5.5 / 60.0);
    rt.resolve_popup(Some(&format!("model:{}/{}", picked.0, picked.1)))
        .unwrap();
    rt.frame(6.0 / 60.0);
    rt.update(|s, _| {
        s.new_task.title = TextEdit::new("Nightly lint");
        s.new_task.prompt = TextEdit::new("Run clippy");
    });
    rt.frame(6.5 / 60.0);
    assert_eq!(model(&rt.state), Some(picked));
    rt.click("sched-create-btn");
    assert_eq!(rt.state.scheduled_tasks[0].project_id, other.id);
    assert!(rt.state.new_task.project_id.is_none() && rt.state.new_task.model.is_none());
}

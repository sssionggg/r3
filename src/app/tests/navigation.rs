#![forbid(unsafe_code)]

use super::harness::{
    self, TICK, click, command, connected, info, key_ev, press, rect_of, scene, settle,
    settle_frames, shows, sized, test_thread,
};
use super::*;
use crate::custom::spec::RailSide;

fn runtime(state: AppState) -> Runtime<AppState> {
    sized(state, 940.0, 620.0)
}

#[test]
fn sidebar_search_keeps_the_highlighted_thread_when_remote_results_arrive() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, 'f', true);
    assert!(rt.state.search.focused);
    press(&mut rt, Key::Text("t3code".into()));
    assert!(rt.find("search-summary").is_some());
    let target = rt.state.sidebar_search_results()[1].0.id.clone();
    press(&mut rt, Key::Down);
    assert_eq!(
        rt.state.search_cursor,
        Some(SearchCursor::Thread(target.clone()))
    );

    let past = ThreadShell {
        settled_at: Some("2026-12-01T00:00:00Z".into()),
        ..test_thread("past", "proj-t3code", "Past conversation")
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "t3code".into(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: vec![ThreadSearchMatch {
                thread_id: past.id.clone(),
                quality: Some(10.0),
                snippet: "Moved t3code".into(),
                ..Default::default()
            }],
            threads: vec![past],
        });
    });
    rt.frame(TICK);
    assert_eq!(rt.state.sidebar_search_results()[0].0.id, "past");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.selected_thread.as_ref(), Some(&target));
    assert!(rt.state.composer.focused);
    assert_eq!(rt.state.persisted.recent_searches, ["t3code"]);

    rt.click("search-result/past");
    rt.click("search-clear-btn");
    assert!(rt.state.thread_search_extra_threads.is_empty());
    assert_eq!(rt.state.active_thread().unwrap().id, "past");
}

#[test]
fn sidebar_shortcuts_restore_focus_and_history_without_accepting_old_matches() {
    let mut state = AppState::new_with_fixtures();
    state.remember_search_query("backpressure");
    state.remember_search_query("t3code");
    let mut rt = runtime(state);
    assert!(rt.state.is_thread_list_visible());
    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());
    command(&mut rt, 'f', true);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.find("sidebar-search-history").is_some());
    press(&mut rt, Key::Up);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.search.text, "backpressure");
    assert!(rt.state.search.focused);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "backpressure".into(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: vec![ThreadSearchMatch {
                thread_id: "thr-rune-port".into(),
                ..Default::default()
            }],
            threads: vec![],
        });
    });
    press(&mut rt, Key::Text("x".into()));
    assert!(rt.state.sidebar_search_results().is_empty());
    press(&mut rt, Key::Escape);
    assert!(rt.state.search.text.is_empty());
    assert!(!rt.state.search.focused);
    assert!(rt.state.composer.focused);
    assert!(rt.find("sidebar-search-history").is_none());
}

fn assert_visible(rt: &mut Runtime<AppState>, key: &str) {
    settle(rt);
    let (_, y) = rt.find(key).expect("missing keyboard selection");
    assert!(
        (120.0..550.0).contains(&y),
        "{key} is outside picker at {y}"
    );
}

#[test]
fn palette_keyboard_scrolls_filters_and_returns_to_the_original_search() {
    let mut rt = runtime(AppState::new_with_fixtures());
    command(&mut rt, 'k', false);
    assert_eq!(rt.state.active_modal, ActiveModal::CommandPalette);
    assert!(rt.state.palette_query.focused);
    press(&mut rt, Key::Up);
    let items = rt.state.palette_items();
    assert_eq!(rt.state.palette_selected_idx, items.len() - 1);
    assert_visible(&mut rt, &items.last().unwrap().id);
    press(&mut rt, Key::Tab);
    assert_eq!(rt.state.palette_scope, PaletteScope::Commands);
    assert_eq!(rt.state.palette_selected_idx, 0);
    assert_visible(&mut rt, "cmd-new-thread");
    press(&mut rt, Key::Text("new thread in".into()));
    assert_eq!(rt.state.palette_items()[0].id, "cmd-new-thread");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::NewThread);
    assert!(rt.state.new_thread_search.focused);
    press(&mut rt, Key::Backspace);
    assert_eq!(rt.state.active_modal, ActiveModal::CommandPalette);
    assert_eq!(rt.state.palette_query.text, "new thread in");
    assert_eq!(rt.state.palette_scope, PaletteScope::Commands);
    let sidebar_before = rt.state.is_thread_list_visible();
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.is_thread_list_visible(), sidebar_before);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    press(&mut rt, Key::Text("ready".into()));
    assert_eq!(rt.state.composer.text, "ready");
}

#[test]
fn palette_prioritizes_number_matches_and_recovers_from_empty_results() {
    let mut state = AppState::new_with_fixtures();
    let mut other = state
        .pull_requests
        .iter()
        .find(|pr| pr.number == 3795)
        .unwrap()
        .clone();
    for n in 0..35 {
        other.number = 379500 + n;
        state.pull_requests.insert(0, other.clone());
    }
    let mut rt = runtime(state);
    command(&mut rt, 'k', false);
    press(&mut rt, Key::Text("> #3795".into()));
    assert_eq!(rt.state.effective_palette_scope(), PaletteScope::Commands);
    assert!(rt.state.palette_items().is_empty());
    rt.click("palette-reset");
    assert_eq!(rt.state.palette_query.text, "#3795");
    assert!(
        matches!(&rt.state.palette_items()[0].action, PaletteAction::InspectPullRequest(pr) if pr.number == 3795)
    );
    rt.click("palette-scope/Threads");
    assert!(
        rt.state
            .palette_items()
            .iter()
            .all(|it| matches!(it.action, PaletteAction::SelectThread(_)))
    );
    rt.click("picker-clear");
    assert_eq!(rt.state.palette_scope, PaletteScope::Threads);
    assert_eq!(rt.state.palette_query.text, "");
    assert!(rt.state.palette_query.focused);
}

#[test]
fn project_picker_keeps_the_selection_visible_and_filters_by_path() {
    let mut state = AppState::new_with_fixtures();
    for i in 0..30 {
        let mut project = state.projects[0].clone();
        project.id = format!("extra-{i:02}");
        project.title = format!("Project {i:02}");
        project.workspace_root = format!("/work/tree-{i:02}");
        state.projects.push(project);
    }
    let mut rt = runtime(state);
    command(&mut rt, 'o', true);
    assert_eq!(rt.state.active_modal, ActiveModal::NewThread);
    press(&mut rt, Key::Up);
    let last = rt.state.new_thread_picker_entries().len() - 1;
    assert_eq!(rt.state.new_thread_selected_idx, last);
    assert_visible(&mut rt, &format!("new-thread-proj-{last}"));
    press(&mut rt, Key::Text("/work/tree-12".into()));
    assert_eq!(rt.state.new_thread_selected_idx, 0);
    assert_visible(&mut rt, "new-thread-proj-0");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_thread().unwrap().project_id, "extra-12");
    assert!(rt.state.composer.focused);
}

#[test]
fn draft_picker_fits_a_small_window_and_returns_keyboard_input_to_the_draft() {
    let mut state = AppState::new_with_fixtures();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    rt.click("new-thread-btn");
    settle(&mut rt);
    let tid = rt.state.selected_thread.clone().unwrap();
    assert!(rt.state.is_active_thread_draft_hero());
    rt.click("draft-hero-worktree-toggle");
    assert!(rt.state.draft_thread_uses_worktree(&tid));
    rt.click("draft-hero-base-branch-btn");
    assert!(rt.find("draft-hero-base-opt/main").is_some());
    rt.click("draft-hero-base-opt/main");
    rt.click("draft-hero-local-btn");
    assert!(!rt.state.draft_thread_uses_worktree(&tid));
    rt.click("composer-plan-toggle");
    assert_eq!(rt.state.active_thread().unwrap().interaction_mode, "plan");
    command(&mut rt, 'm', true);
    assert!(rt.state.model_picker_open);
    let (_, top) = rt.find("model-picker-search").unwrap();
    let (_, bottom) = rt.find("model-picker-footer").unwrap();
    assert!(top > 48.0 && bottom < 610.0 && top < bottom);
    press(&mut rt, Key::Text("gpt-5.4".into()));
    assert_eq!(rt.state.model_picker_search.text, "gpt-5.4");
    assert!(rt.state.composer.text.is_empty());
    press(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.active_thread().unwrap().model_selection.model,
        "gpt-5.4"
    );
    assert!(!rt.state.model_picker_open);
    press(&mut rt, Key::Text("Build".into()));
    assert_eq!(rt.state.composer.text, "Build");
}

#[test]
fn side_chat_shortcuts_change_only_the_focused_conversation() {
    let state = scene("side-chat");
    let side = state.active_right_panel_side_chat_id().unwrap().to_owned();
    let main = state.active_thread().unwrap().clone();
    let mut rt = harness::runtime(state);
    let main_y = rt.find("composer-card").unwrap().1;
    let side_y = rt
        .find(&format!("side-chat-composer-card/{side}"))
        .unwrap()
        .1;
    assert!((main_y - side_y).abs() <= 2.0);
    rt.click(&format!("side-chat-input/{side}"));
    command(&mut rt, 'a', true);
    assert_eq!(
        rt.state.thread_by_id(&side).unwrap().interaction_mode,
        "plan"
    );
    assert_eq!(
        rt.state.active_thread().unwrap().interaction_mode,
        main.interaction_mode
    );
    command(&mut rt, 'm', true);
    assert!(rt.state.model_picker_search.focused);
    assert!(!rt.state.model_picker_open);
    assert!(rt.find("sc-model-picker-search").is_some());
    press(&mut rt, Key::Text("sonnet".into()));
    press(&mut rt, Key::Enter);
    assert!(rt.state.side_chat_model_picker_thread.is_none());
    assert!(
        rt.state
            .thread_by_id(&side)
            .unwrap()
            .model_selection
            .model
            .contains("sonnet")
    );
    assert_eq!(
        rt.state.active_thread().unwrap().model_selection,
        main.model_selection
    );
    press(&mut rt, Key::Text("Only here".into()));
    assert_eq!(rt.state.side_chat_composers[&side].text, "Only here");
    assert!(rt.state.composer.text.is_empty());
}

#[test]
fn slash_navigation_wraps_and_reveals_the_selection_in_a_centered_draft() {
    let mut state = AppState::new_with_fixtures();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    rt.click("new-thread-btn");
    settle(&mut rt);
    press(&mut rt, Key::Text("/".into()));
    let (_, items) = rt.state.composer_menu_items().unwrap();
    assert!(items.len() > 5);
    press(&mut rt, Key::Up);
    assert_eq!(rt.state.composer_menu_index, items.len() - 1);
    settle(&mut rt);
    let (_, y) = rt
        .find(&format!("composer-cmd/{}", items.last().unwrap().id))
        .unwrap();
    assert!((58.0..605.0).contains(&y), "offscreen command at {y}");
    press(&mut rt, Key::Text("plan".into()));
    assert_eq!(rt.state.composer_menu_index, 0);
    press(&mut rt, Key::Tab);
    assert_eq!(rt.state.active_thread().unwrap().interaction_mode, "plan");
    assert!(rt.state.composer.focused);
}

#[test]
fn queue_takes_linked_threads_once_and_the_shortcut_saves_an_edit_in_place() {
    let mut state = AppState::new_with_fixtures();
    state.active_thread_mut().unwrap().status = "running".into();
    state
        .composer_context_threads
        .push(("env".into(), "child".into(), "Review".into()));
    let mut rt = runtime(state);
    assert!(rt.find("composer-queue-btn").is_some());
    rt.click("composer-queue-btn");
    assert!(rt.state.composer_context_threads.is_empty());
    assert_eq!(rt.state.active_queued_runs().len(), 1);
    assert!(rt.state.active_thread().unwrap().is_busy());
    let run_id = rt.state.active_queued_runs()[0].run_id.clone();
    rt.update(|s, _| s.begin_edit_queued_run(&run_id));
    rt.frame(TICK);
    press(&mut rt, Key::Text("Please check the tests".into()));
    assert!(rt.find("composer-queue-btn").is_none());
    rt.key(key_ev(Key::Enter, true, false, false));
    rt.frame(TICK);
    let queued = rt.state.active_queued_runs();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].run_id, run_id);
    assert_eq!(queued[0].text, "Please check the tests");
    assert!(rt.state.editing_queued_run.is_none());
}

#[test]
fn upload_and_empty_queue_edits_never_repurpose_send_as_stop() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().unwrap();
    state.active_thread_mut().unwrap().status = "running".into();
    state.composer_attachments.push(ComposerAttachment {
        local_id: "working".into(),
        kind: "file".into(),
        name: "design.txt".into(),
        mime_type: "text/plain".into(),
        size_bytes: 32,
        status: ComposerAttachmentStatus::Uploading,
        preview: None,
        raw_bytes: None,
    });
    let mut rt = runtime(state);
    assert!(rt.find("composer-stop").is_some());
    assert!(rt.find("composer-queue-btn").is_none());
    rt.click("composer-send");
    assert!(rt.state.active_thread().unwrap().is_busy());
    rt.update(|s, _| {
        s.composer_attachments.clear();
        s.editing_queued_run = Some((tid, "queued".into()));
    });
    rt.frame(TICK);
    rt.click("composer-send");
    assert!(rt.state.active_thread().unwrap().is_busy());
    assert!(rt.state.editing_queued_run.is_some());
}

#[test]
fn read_only_sessions_explain_unavailable_actions_and_block_draft_shortcuts() {
    let mut state = connected();
    state.auth_session.permissions = Some(vec!["orchestration:read".into()]);
    let active = state.selected_thread.clone();
    let mut rt = runtime(state);
    assert!(rt.find("composer-read-only").is_some());
    assert!(rt.find("composer-send").is_none());
    command(&mut rt, 'n', false);
    assert_eq!(rt.state.selected_thread, active);
    assert!(rt.state.draft_threads.is_empty());
    assert!(rt.find("master-launch-popup").is_none());
    command(&mut rt, 'k', false);
    assert!(rt.find("cmd-new-work").is_none());
    assert!(rt.find("cmd-new-thread").is_none());
    assert!(rt.find("cmd-add-project").is_none());
}

#[test]
fn scratch_uses_the_server_folder_and_waits_for_both_the_reply_and_project() {
    for reply_first in [false, true] {
        let mut state = connected();
        state.scratch_workspace_root = Some("/managed/scratch".into());
        state.projects[0].title = "Scratch".into();
        state.projects[0].workspace_root = "/repo/scratch".into();
        state.new_thread_worktree = true;
        state.sidebar.set_open(true);
        let mut rt = runtime(state);
        rt.click("new-thread-btn");
        settle(&mut rt);
        let tid = rt.state.selected_thread.clone().unwrap();
        assert!(rt.state.draft_thread_uses_worktree(&tid));
        press(&mut rt, Key::Text("Keep this prompt".into()));
        rt.click("draft-hero-no-project-btn");
        assert_eq!(rt.state.active_modal, ActiveModal::PreparingScratch);
        let request = rt
            .state
            .pending_scratch
            .as_ref()
            .unwrap()
            .request_id
            .clone();
        let reply = ClientEvent::ScratchProjectResolved {
            request_id: request,
            result: Ok("server-scratch".into()),
        };
        let project = ClientEvent::ProjectUpdated(Box::new(ProjectShell {
            id: "server-scratch".into(),
            title: "Notes".into(),
            workspace_root: "/managed/scratch/".into(),
            ..Default::default()
        }));
        let (first, last) = if reply_first {
            (reply, project)
        } else {
            (project, reply)
        };
        rt.update(|s, _| s.apply_event(first));
        rt.frame(TICK);
        assert_eq!(rt.state.active_modal, ActiveModal::PreparingScratch);
        assert_eq!(rt.state.active_thread().unwrap().project_id, "proj-t3code");
        rt.update(|s, _| s.apply_event(last));
        rt.frame(TICK);
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        assert_eq!(rt.state.selected_thread.as_ref(), Some(&tid));
        assert_eq!(rt.state.composer.text, "Keep this prompt");
        assert!(rt.state.composer.focused);
        assert_eq!(
            rt.state.active_thread().unwrap().project_id,
            "server-scratch"
        );
        assert!(!rt.state.draft_thread_uses_worktree(&tid));
        assert!(!rt.state.draft_thread_base_ref.contains_key(&tid));
    }
}

#[test]
fn missing_cancelled_and_mismatched_scratch_folders_never_use_the_active_repo() {
    let mut state = AppState::new_with_fixtures();
    state.scratch_workspace_root = None;
    let mut rt = runtime(state);
    command(&mut rt, 'o', true);
    assert!(rt.find("new-thread-no-project").is_none());
    press(&mut rt, Key::Escape);
    let original = rt.state.selected_thread.clone();
    rt.update(|s, _| {
        s.start_new_draft_thread_for_project(None, true);
        assert!(s.notice_banner.is_some());
        s.scratch_workspace_root = Some("/managed/scratch".into());
        s.start_new_draft_thread_for_project(None, true);
    });
    rt.frame(TICK);
    let old = rt
        .state
        .pending_scratch
        .as_ref()
        .unwrap()
        .request_id
        .clone();
    rt.click("cancel-scratch");
    assert!(rt.state.pending_scratch.is_none());
    command(&mut rt, 'o', true);
    rt.click("new-thread-no-project");
    let request_id = rt
        .state
        .pending_scratch
        .as_ref()
        .unwrap()
        .request_id
        .clone();
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ScratchProjectResolved {
            request_id: old,
            result: Err("stale error".into()),
        })
    });
    rt.frame(TICK);
    assert_eq!(rt.state.active_modal, ActiveModal::PreparingScratch);
    assert!(rt.state.error_banner.is_none());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ScratchProjectResolved {
            request_id,
            result: Ok("proj-t3code".into()),
        })
    });
    rt.frame(TICK);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.error_banner.is_some());
    assert_eq!(rt.state.selected_thread, original);
    assert!(rt.state.draft_threads.is_empty());
}

#[test]
fn an_empty_server_offers_an_action_only_when_it_can_be_taken() {
    let mut state = connected();
    state.threads.clear();
    state.selected_thread = None;
    for project in &mut state.projects {
        project.archived_at = Some("2026-01-01".into());
    }
    let mut rt = runtime(state);
    assert!(rt.find("composer-input").is_none());
    rt.click("empty-add-project");
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    assert!(rt.state.add_project.input.focused);
    rt.click("add-proj-src/0");
    rt.click("add-project-submit");
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    command(&mut rt, 'o', true);
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    press(&mut rt, Key::Escape);
    command(&mut rt, 'n', false);
    assert_eq!(rt.state.active_modal, ActiveModal::AddProject);
    assert!(rt.state.draft_threads.is_empty());
    press(&mut rt, Key::Escape);
    rt.update(|s, _| {
        s.auth_session.permissions = Some(vec!["orchestration:read".into()]);
    });
    rt.frame(TICK);
    assert!(rt.find("empty-workspace").is_some());
    assert!(rt.find("empty-add-project").is_none());
    rt.update(|s, _| {
        s.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
        s.projects[1].archived_at = None;
    });
    rt.frame(TICK);
    rt.click("empty-new-thread");
    assert_eq!(
        rt.state.active_thread().unwrap().project_id,
        rt.state.projects[1].id
    );
    assert!(rt.find("new-thread-hero").is_some());
}

#[test]
fn choosing_the_first_project_keeps_an_unsent_prompt_intact() {
    let mut state = connected();
    state.threads.clear();
    state.selected_thread = None;
    let mut rt = runtime(state);
    rt.click("composer-input");
    press(&mut rt, Key::Text("Review the dashboard".into()));
    rt.click("composer-choose-project");
    assert!(rt.state.new_thread_prompt.text.is_empty());
    rt.click("new-thread-proj-0");
    assert!(rt.state.is_active_thread_draft_hero());
    assert_eq!(rt.state.composer.text, "Review the dashboard");
    assert!(rt.state.composer.focused);
}

#[test]
fn welcome_focuses_the_chosen_sign_in_or_server_address() {
    let mut rt = runtime(AppState::new(false));
    assert!(rt.find("thread-search").is_none());
    assert!(rt.find("welcome-local").is_some());
    rt.click("welcome-t3-connect");
    press(&mut rt, Key::Text("dev@example.com".into()));
    assert_eq!(rt.state.cloud_email.text, "dev@example.com");
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    rt.click("welcome-pair");
    press(&mut rt, Key::Text("https://server.example.test".into()));
    assert_eq!(rt.state.server_url.text, "https://server.example.test");
    rt.click("auth-mode-pairing");
    assert!(rt.state.credential.focused);
    press(&mut rt, Key::Escape);
    rt.click("welcome-local");
    assert!(rt.find("connection-progress").is_some());
}

#[test]
fn sidebar_selection_wraps_to_offscreen_results_and_bold_keeps_the_list_open() {
    let mut state = AppState::new_with_fixtures();
    state.sidebar.set_open(true);
    for i in 0..55 {
        state.threads.push(test_thread(
            &format!("match-{i}"),
            "proj-t3code",
            &format!("Result {i}"),
        ));
    }
    let mut rt = runtime(state);
    press(&mut rt, Key::Text("selected".into()));
    command(&mut rt, 'a', false);
    command(&mut rt, 'b', false);
    assert!(rt.state.is_thread_list_visible());
    assert_eq!(
        crate::composer_md::to_markdown(&rt.state.composer),
        "**selected**"
    );
    command(&mut rt, 'f', true);
    press(&mut rt, Key::Text("Result ".into()));
    let last = rt
        .state
        .sidebar_search_results()
        .last()
        .unwrap()
        .0
        .id
        .clone();
    press(&mut rt, Key::Up);
    settle_frames(&mut rt, 30);
    let (_, y) = rt
        .find(&format!("search-result/{last}"))
        .expect("last row should be mounted");
    assert!((100.0..610.0).contains(&y), "result is offscreen at {y}");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(last.as_str()));
}

#[test]
fn grouped_filter_navigates_inside_collapsed_projects_and_add_targets_its_project() {
    let mut state = AppState::new_with_fixtures();
    state.toggle_boring_sidebar();
    state.collapsed_projects.insert("proj-connect".into());
    let mut rt = runtime(state);
    command(&mut rt, 'f', true);
    press(&mut rt, Key::Text("Graceful QUIC".into()));
    assert!(rt.find("thread/thr-relay-reconnect").is_some());
    assert!(rt.state.thread_search_last_dispatched.is_empty());
    press(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.selected_thread.as_deref(),
        Some("thr-relay-reconnect")
    );
    rt.click("search-clear-btn");
    rt.click("new-in-proj-t3code");
    assert!(rt.state.is_active_thread_draft_hero());
    assert_eq!(rt.state.active_thread().unwrap().project_id, "proj-t3code");
}

#[test]
fn palette_reveals_the_exact_issue_without_changing_a_compatible_pr_search() {
    let mut state = AppState::new_with_fixtures();
    let mut extra = state.issues[0].clone();
    for n in 100..138 {
        extra.key = n.to_string();
        extra.display_key = format!("#{n}");
        state.issues.insert(0, extra.clone());
    }
    state.pr_search_query = TextEdit::new("native");
    let mut rt = runtime(state);
    command(&mut rt, 'k', false);
    press(&mut rt, Key::Text("#392".into()));
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.pr_issues_subtab, 1);
    assert_eq!(rt.state.pr_search_query.text, "native");
    assert!(rt.state.pr_filter_project_ids.is_empty());
    settle_frames(&mut rt, 30);
    let (_, y) = rt.find("issue-row/pingdotgg/t3code-392").unwrap();
    assert!(
        (100.0..600.0).contains(&y),
        "target issue is off screen at {y}"
    );
}

#[test]
fn sidebar_search_separates_active_and_settled_with_status_filter_pills() {
    let mut state = AppState::new_with_fixtures();
    let mut active_hit = test_thread("sr-active", "proj-t3code", "Slack alert hook");
    active_hit.settled_at = None;
    let mut settled_hit = test_thread("sr-settled", "proj-t3code", "Old Slack webhook");
    settled_hit.settled_at = Some("2026-12-20T00:00:00Z".into());
    state.threads.push(active_hit);
    state.threads.push(settled_hit);

    let mut rt = runtime(state);
    command(&mut rt, 'f', true);
    press(&mut rt, Key::Text("slack".into()));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "slack".into(),
            origin: crate::client::ThreadSearchOrigin::Sidebar,
            matches: vec![
                ThreadSearchMatch {
                    thread_id: "sr-settled".into(),
                    source: "agent".into(),
                    snippet: "Old slack snippet".into(),
                    quality: Some(9.0),
                    ..Default::default()
                },
                ThreadSearchMatch {
                    thread_id: "sr-active".into(),
                    source: "user".into(),
                    snippet: "Active slack snippet".into(),
                    quality: Some(5.0),
                    ..Default::default()
                },
            ],
            threads: vec![],
        });
    });
    settle(&mut rt);

    // Active results list first, Settled second, each with its own section header & settled tag.
    assert_eq!(rt.state.sidebar_search_ids(), ["sr-active", "sr-settled"]);
    assert!(rt.find("search-section-active").is_some());
    assert!(rt.find("search-section-settled").is_some());
    assert!(rt.find("search-settled-tag/sr-settled").is_some());
    assert!(rt.find("search-settled-tag/sr-active").is_none());
    let (_, y_active) = rt.find("search-result/sr-active").expect("active row");
    let (_, y_settled) = rt.find("search-result/sr-settled").expect("settled row");
    assert!(
        y_active < y_settled,
        "Active results must appear above Settled ({y_active} vs {y_settled})"
    );

    // Keyboard Down steps cleanly from Active row to Settled row across section header.
    press(&mut rt, Key::Down);
    assert_eq!(
        rt.state.search_cursor,
        Some(SearchCursor::Thread("sr-settled".into()))
    );

    // Clicking Active filter shows only active results.
    rt.click("search-filter-active");
    settle(&mut rt);
    assert_eq!(rt.state.search_status_filter, SearchStatusFilter::Active);
    assert_eq!(rt.state.sidebar_search_ids(), ["sr-active"]);
    assert!(rt.find("search-result/sr-active").is_some());
    assert!(rt.find("search-result/sr-settled").is_none());

    // Clicking Settled filter shows only settled results.
    rt.click("search-filter-settled");
    settle(&mut rt);
    assert_eq!(rt.state.search_status_filter, SearchStatusFilter::Settled);
    assert_eq!(rt.state.sidebar_search_ids(), ["sr-settled"]);
    assert!(rt.find("search-result/sr-active").is_none());
    assert!(rt.find("search-result/sr-settled").is_some());

    // Clearing search resets the filter back to All.
    rt.click("search-clear-btn");
    settle(&mut rt);
    assert_eq!(rt.state.search_status_filter, SearchStatusFilter::All);
}

fn with_rail(mut state: AppState, side: Option<RailSide>) -> AppState {
    let mut spec = state.custom.doc.spec.clone();
    spec.layout.rail = side;
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(spec));
    state
}

#[test]
fn the_pages_are_in_the_top_bar_and_a_rail_is_there_only_when_asked_for() {
    for side in [None, Some(RailSide::Hidden)] {
        let mut rt = sized(with_rail(connected(), side), 1360.0, 860.0);
        assert!(!shows(&rt, "nav-rail"), "{side:?}");
        assert!(!shows(&rt, "nav-threads"), "Threads is consolidated into Hub: {side:?}");
        assert_eq!(rect_of(&rt, "toolbar").unwrap().0, 0.0);
        for (key, page) in [
            ("nav-prs", WorkspaceTab::PullRequests),
            ("nav-automations", WorkspaceTab::Automations),
            ("nav-usage", WorkspaceTab::Usage),
            ("nav-hub", WorkspaceTab::Master),
        ] {
            click(&mut rt, key);
            assert_eq!(rt.state.active_tab, page, "{key}");
            assert!(shows(&rt, "nav-bar") && shows(&rt, "nav-server"), "{key}");
            // What belongs to a thread is there with the thread only.
            assert!(!shows(&rt, "toolbar-diff"), "{key}");
            assert!(rt.duplicate_keys().is_empty(), "{key}: {:?}", rt.duplicate_keys());
        }
        // Selecting a thread from the consolidated Hub sidebar opens Chat while Hub stays active;
        // clicking Hub returns straight to Hub Feed.
        click(&mut rt, "sidebar-toggle");
        assert!(rt.state.is_thread_list_visible());
        let tid = rt.state.threads[0].id.clone();
        click(&mut rt, &format!("thread/{tid}"));
        assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
        assert!(shows(&rt, "toolbar-diff"));
        click(&mut rt, "nav-hub");
        assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
        assert!(!shows(&rt, "toolbar-diff"));
    }
    for side in [RailSide::Left, RailSide::Right] {
        let rt = sized(with_rail(connected(), Some(side)), 1360.0, 860.0);
        assert!(shows(&rt, "nav-rail") && shows(&rt, "rail-master"), "{side:?}");
        assert!(!shows(&rt, "rail-threads") && !shows(&rt, "nav-hub") && shows(&rt, "nav-server"), "{side:?}");
        let (x, _, w, _) = rect_of(&rt, "nav-rail").unwrap();
        assert_eq!(x > 600.0, side == RailSide::Right, "{side:?}: {x}");
        assert!(w > 40.0);
        assert!(rt.duplicate_keys().is_empty());
    }
}

#[test]
fn the_top_bar_fits_in_windows_of_every_width() {
    for page in [
        WorkspaceTab::Chat,
        WorkspaceTab::Master,
        WorkspaceTab::Automations,
        WorkspaceTab::Usage,
    ] {
        for w in [640.0, 760.0, 900.0, 1100.0, 1240.0, 1440.0, 1720.0] {
            for show_status_bar in [true, false] {
                let mut state = connected();
                state.persisted.show_usage_status_bar = show_status_bar;
                state.switch_tab(page);
                let rt = sized(state, w, 700.0);
                let mut last = 0.0;
                for key in ["nav-hub", "nav-prs", "nav-automations", "nav-usage", "nav-server"] {
                    let (x, _, kw, _) = rect_of(&rt, key).unwrap_or_else(|| panic!("{key} at {w}"));
                    assert!(
                        x >= last && x + kw <= w,
                        "{page:?} at {w} (bar={show_status_bar}): {key} is at {x}..{}",
                        x + kw
                    );
                    if key == "nav-usage" {
                        if show_status_bar {
                            assert!(
                                !shows(&rt, "nav-usage-pill"),
                                "{page:?} at {w}: pill stays hidden when bottom bar is shown"
                            );
                        } else if let Some((px, _, pw, _)) = rect_of(&rt, "nav-usage-pill") {
                            assert!(
                                px >= x + kw - 0.5 && px + pw <= w,
                                "{page:?} at {w}: nav-usage-pill is at {px}..{}",
                                px + pw
                            );
                            last = px + pw;
                            continue;
                        }
                    }
                    last = x + kw;
                }
            }
        }
    }
}

#[test]
fn hub_counts_what_needs_the_user_in_the_top_bar() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Automations);
    let before = state.hub_needs_count();
    state.push_hub_custom_events(
        vec![crate::hub_events::CustomEventInput {
            key: Some("deploy:1".to_owned()),
            title: Some("Approve the deploy".to_owned()),
            level: crate::hub_events::CustomEventLevel::Decide,
            ..Default::default()
        }],
        None,
    );
    assert_eq!(state.hub_needs_count(), before + 1);
    let rt = sized(state, 1360.0, 860.0);
    let badge = info(&rt, "nav-hub-badge");
    let words: Vec<String> = rt
        .elements()
        .iter()
        .filter(|e| {
            e.rect[0] >= badge.rect[0] && e.rect[0] + e.rect[2] <= badge.rect[0] + badge.rect[2] + 0.5
                && e.rect[1] >= badge.rect[1] - 0.5
                && e.rect[1] + e.rect[3] <= badge.rect[1] + badge.rect[3] + 0.5
        })
        .filter_map(|e| e.text.as_deref().map(str::to_owned))
        .collect();
    assert_eq!(words, [(before + 1).to_string()]);
}

#[test]
fn the_server_menu_leads_to_what_the_rail_had() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = sized(state, 1360.0, 860.0);
    let open = |rt: &mut Runtime<AppState>| {
        click(rt, "nav-server");
        assert!(shows(rt, "nav-server-menu"));
    };

    // Escape and the button itself close it, and nothing under it hears of that.
    let row = rt.state.project_hq_stream().bands.iter().flat_map(|b| &b.rows).next().cloned();
    if let Some(row) = row {
        rt.update(|s, _| s.master_peek_thread(row.env_id.clone(), row.thread_id.clone()));
        settle(&mut rt);
    }
    let sheets = rt.state.master_feed.sheet_stack.len();
    open(&mut rt);
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "nav-server-menu"));
    assert_eq!(rt.state.master_feed.sheet_stack.len(), sheets);
    open(&mut rt);
    click(&mut rt, "nav-server");
    assert!(!shows(&rt, "nav-server-menu"));
    rt.update(|s, _| s.close_all_master_sheets());

    open(&mut rt);
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
    click(&mut rt, "nav-settings");
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    press(&mut rt, Key::Escape);

    open(&mut rt);
    click(&mut rt, "nav-github");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.active_thread().map(|t| t.title.as_str()),
        Some("Set up GitHub → Hub")
    );

    open(&mut rt);
    click(&mut rt, "nav-customize");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert_eq!(rt.state.master.input.text, "/ui ");
    assert!(rt.state.master.input.focused);
    assert_eq!(rt.state.hub_recipient(), crate::app::HubRecipient::R3);
}

#[test]
fn consolidated_hub_unifies_full_width_status_ribbon_sidebar_and_feed() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = sized(state, 1360.0, 860.0);

    // 1. On fresh Hub Feed: sidebar starts collapsed; ⌘B opens it in place beneath the full-width
    //    status ribbon without leaving Hub Feed.
    assert!(!rt.state.is_thread_list_visible());
    assert!(shows(&rt, "sidebar-toggle") && shows(&rt, "master-home-header"));
    assert!(!shows(&rt, "nav-threads"));
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_thread_list_visible());
    assert!(shows(&rt, "sidebar-shell") && shows(&rt, "sidebar-hub-home"));
    let (hdr_x, hdr_y, hdr_w, hdr_h) = rect_of(&rt, "master-home-header").unwrap();
    let (sb_x, sb_y, _, _) = rect_of(&rt, "sidebar-pane").unwrap();
    let (_, feed_y, _, _) = rect_of(&rt, "master-home-workspace").unwrap();
    assert!((hdr_x - 0.0).abs() <= 0.5 && (hdr_w - 1360.0).abs() <= 1.0, "ribbon is full width: {hdr_x} {hdr_w}");
    assert!(sb_y >= hdr_y + hdr_h - 0.5 && feed_y >= hdr_y + hdr_h - 0.5, "ribbon sits above sidebar ({sb_y}) and feed ({feed_y})");
    assert!(sb_x <= 1.0);

    // 2. ⌘B toggles the sidebar right in place on Hub Feed without leaving Hub Feed.
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(!rt.state.is_thread_list_visible());
    assert!(shows(&rt, "master-home-header"));
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_thread_list_visible());

    // 3. Preserve To Hub draft text while opening a thread from the sidebar.
    rt.update(|s, _| {
        s.master.input = crate::composer_md::new_edit("keep this hub draft");
    });
    let tid = rt.state.threads[0].id.clone();
    click(&mut rt, &format!("thread/{tid}"));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(shows(&rt, "sidebar-shell") && shows(&rt, "sidebar-hub-home"));
    assert!(shows(&rt, "master-home-header"), "full-width status ribbon stays visible on Threads");
    let (th_hdr_x, th_hdr_y, th_hdr_w, th_hdr_h) = rect_of(&rt, "master-home-header").unwrap();
    let (_, th_sb_y, _, _) = rect_of(&rt, "sidebar-pane").unwrap();
    assert!((th_hdr_x - 0.0).abs() <= 0.5 && (th_hdr_w - 1360.0).abs() <= 1.0);
    assert!(th_sb_y >= th_hdr_y + th_hdr_h - 0.5);

    // 4. Working popover and + New work popup work directly from the ribbon while inside a Thread.
    click(&mut rt, "master-ambient-working");
    assert!(shows(&rt, "master-working-popover"));
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "master-working-popover"));

    click(&mut rt, "master-header-new-work");
    assert!(shows(&rt, "master-launch-popup"));
    click(&mut rt, "master-launch-cancel");
    assert!(!shows(&rt, "master-launch-popup"));

    // 5. Clicking Hub in the top bar returns directly to Hub Feed with draft preserved.
    click(&mut rt, "nav-hub");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert_eq!(&*rt.state.master.input.text, "keep this hub draft");

    // 6. Clicking sidebar-hub-home from a Thread also returns directly to Hub Feed.
    click(&mut rt, &format!("thread/{tid}"));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    click(&mut rt, "sidebar-hub-home");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.duplicate_keys().is_empty());
}

#[test]
fn nav_history_tracks_drafts_launches_forks_panels_right_panels_pruning_and_resets() {
    let mut state = connected();
    let t0 = state.threads[0].id.clone();
    let t1 = state.threads[1].id.clone();
    let t2 = state.threads[2].id.clone();

    // 1. ⌘N / start_new_draft_thread from Hub records Master([]) -> draft (never the stale
    //    background selected_thread), and reusing an untouched empty draft from PRs records PRs -> draft.
    state.selected_thread = Some(t0.clone());
    state.active_tab = WorkspaceTab::Master;
    state.nav_history.clear();
    state.nav_index = 0;
    state.start_new_draft_thread();
    let draft1 = state.selected_thread.clone().expect("draft1 created");
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert!(state.draft_threads.contains(&draft1));
    assert_eq!(
        state.nav_history,
        vec![NavEntry::Master(Vec::new()), NavEntry::Thread(draft1.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::Master);

    // Leave untouched draft behind by switching to PullRequests, then press ⌘N to reuse it.
    state.start_new_draft_thread();
    let draft2 = state.selected_thread.clone().expect("draft2 created");
    state.switch_tab(WorkspaceTab::PullRequests);
    assert_eq!(state.active_tab, WorkspaceTab::PullRequests);
    state.start_new_draft_thread();
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert_eq!(state.selected_thread.as_deref(), Some(draft2.as_str()));
    assert!(state.navigate_thread_back());
    assert_eq!(
        state.active_tab,
        WorkspaceTab::PullRequests,
        "Back after reusing an empty draft from PRs must return straight to PRs"
    );

    // 2. Empty draft pruning when nav_index sits at the discarded draft with forward entries
    //    after it must truncate the discarded forward branch (no off-by-one leak).
    state.select_thread(t0.clone());
    state.nav_history.clear();
    state.nav_index = 0;
    state.start_new_draft_thread();
    let draft3 = state.selected_thread.clone().expect("draft3 created");
    state.switch_tab(WorkspaceTab::PullRequests);
    assert_eq!(
        state.nav_history,
        vec![
            NavEntry::Thread(t0.clone()),
            NavEntry::Thread(draft3.clone()),
            NavEntry::PullRequests,
        ]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.selected_thread.as_deref(), Some(draft3.as_str()));
    assert_eq!(state.nav_index, 1);
    // Branch away from empty draft3 to t1: draft3 is discarded AND forward PullRequests is dropped.
    state.select_thread(t1.clone());
    assert!(!state.draft_threads.contains(&draft3));
    assert_eq!(
        state.nav_history,
        vec![NavEntry::Thread(t0.clone()), NavEntry::Thread(t1.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(
        state.selected_thread.as_deref(),
        Some(t0.as_str()),
        "Back after discarding middle draft must return to t0, not the discarded forward branch"
    );

    // Also test discarding a draft at index 0 with a forward entry after it ([draft, PRs] at idx 0).
    state.start_new_draft_thread();
    let draft4 = state.selected_thread.clone().expect("draft4 created");
    state.nav_history = vec![NavEntry::Thread(draft4.clone()), NavEntry::PullRequests];
    state.nav_index = 0;
    state.select_thread(t2.clone());
    assert_eq!(state.nav_history, vec![NavEntry::Thread(t2.clone())]);
    assert!(!state.can_navigate_back());
    assert!(!state.can_navigate_forward());

    // 3. ThreadLaunched, ThreadForked, and right-panel tab jumps all record cleanly.
    state.switch_tab(WorkspaceTab::PullRequests);
    state.nav_history.clear();
    state.nav_index = 0;
    let launched_id = "thr-launched-nav".to_owned();
    state.threads.push(crate::app::tests::harness::test_thread(
        &launched_id,
        &state.projects[0].id,
        "Launched",
    ));
    state.apply_event(crate::client::ClientEvent::ThreadLaunched(launched_id.clone()));
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert_eq!(state.selected_thread.as_deref(), Some(launched_id.as_str()));
    assert_eq!(
        state.nav_history,
        vec![NavEntry::PullRequests, NavEntry::Thread(launched_id.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::PullRequests);

    state.nav_history.clear();
    state.nav_index = 0;
    let forked_id = "thr-forked-nav".to_owned();
    state.apply_event(crate::client::ClientEvent::ThreadForked {
        source_thread_id: t0.clone(),
        target_thread_id: forked_id.clone(),
        select_after: true,
        for_pr: None,
        worktree_on_first_send: false,
        prefill: None,
    });
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert_eq!(state.selected_thread.as_deref(), Some(forked_id.as_str()));
    assert_eq!(
        state.nav_history,
        vec![NavEntry::PullRequests, NavEntry::Thread(forked_id.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::PullRequests);

    // Opening right-panel Diff / Side Chat / Browser from Usage records Usage -> Chat thread.
    state.select_thread(t0.clone());
    state.switch_tab(WorkspaceTab::Usage);
    state.nav_history.clear();
    state.nav_index = 0;
    state.open_right_panel_diff();
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        state.nav_history,
        vec![NavEntry::Usage, NavEntry::Thread(t0.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::Usage);

    state.nav_history.clear();
    state.nav_index = 0;
    state.open_right_panel_side_chat(&t0, "thr-side-nav".to_owned(), "Side".to_owned(), false);
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        state.nav_history,
        vec![NavEntry::Usage, NavEntry::Thread(t0.clone())]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::Usage);

    // 4. Switching between custom panels preserves the origin panel in history.
    let page_panel = || crate::custom::spec::Panel {
        place: crate::custom::spec::Place::Slot(crate::custom::spec::Slot::Page),
        title: None,
        icon: None,
        width: None,
        height: None,
    };
    let mut panel_spec = state.custom.look.spec.clone();
    panel_spec.panels.insert("alpha".to_owned(), page_panel());
    panel_spec.panels.insert("beta".to_owned(), page_panel());
    state.custom.look = std::rc::Rc::new(crate::ui::custom::Look::new(panel_spec));
    state.open_panel_page("alpha");
    state.nav_history.clear();
    state.nav_index = 0;
    state.open_panel_page("beta");
    assert_eq!(
        state.nav_history,
        vec![
            NavEntry::Panel("alpha".to_owned()),
            NavEntry::Panel("beta".to_owned()),
        ]
    );
    assert!(state.navigate_thread_back());
    assert_eq!(state.active_tab, WorkspaceTab::Panel);
    assert_eq!(state.custom.page.as_deref(), Some("alpha"));

    // 5. open_issue_linked_thread from PullRequests does not insert stale background thread t0.
    let mut rt = sized(state, 1360.0, 860.0);
    rt.update(|s, tx| {
        s.select_thread(t0.clone());
        s.switch_tab(WorkspaceTab::PullRequests);
        s.nav_history.clear();
        s.nav_index = 0;
        s.open_issue_linked_thread(t1.clone(), tx);
    });
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(t1.as_str()));
    assert_eq!(
        rt.state.nav_history,
        vec![NavEntry::PullRequests, NavEntry::Thread(t1.clone())]
    );
    assert!(rt.state.navigate_thread_back());
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);

    // 6. Hub sheet exit via open_thread_from_master must NOT insert a phantom Master([]) between
    //    Master([sheet]) and the opened full thread.
    rt.update(|s, tx| {
        let env = s.environment.environment_id.clone();
        s.switch_tab(WorkspaceTab::Master);
        s.nav_history.clear();
        s.nav_index = 0;
        s.master_peek_thread(env.clone(), t0.clone());
        s.open_thread_from_master(&env, &t0, tx);
    });
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(t0.as_str()));
    assert!(rt.state.master_feed.sheet_stack.is_empty());
    assert_eq!(rt.state.nav_history.len(), 3);
    assert!(rt.state.navigate_thread_back());
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert_eq!(rt.state.master_feed.sheet_stack.len(), 1);
    assert!(rt.state.navigate_thread_back());
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.master_feed.sheet_stack.is_empty());

    // 7. Drifted screen after ThreadRemoved + leave_removed_thread reconciles prev on next nav,
    //    and Back from a drifted screen against a valid cursor does not skip the cursor entry.
    rt.update(|s, _| {
        s.select_thread(t0.clone());
        s.nav_history.clear();
        s.nav_index = 0;
        s.select_thread(t1.clone());
        s.select_thread(t2.clone());
        s.apply_event(crate::client::ClientEvent::ThreadRemoved(t2.clone()));
        let replacement = s.selected_thread.clone().expect("replacement thread selected");
        assert_ne!(replacement, t2);
        // Navigating from the replacement thread records the replacement before the next entry.
        let target = if replacement == t1 { t0.clone() } else { t1.clone() };
        s.select_thread(target.clone());
        assert!(s.navigate_thread_back());
        assert_eq!(s.selected_thread.as_deref(), Some(replacement.as_str()));

        // Safety net: if active state ever drifted from a valid nav_history[nav_index], Back lands
        // on nav_history[nav_index] instead of skipping over it.
        s.nav_history = vec![
            NavEntry::Thread(t0.clone()),
            NavEntry::Thread(t1.clone()),
        ];
        s.nav_index = 1;
        s.active_tab = WorkspaceTab::Usage;
        assert!(s.navigate_thread_back());
        assert_eq!(s.active_tab, WorkspaceTab::Chat);
        assert_eq!(s.selected_thread.as_deref(), Some(t1.as_str()));
    });

    // 8. Disconnecting clears nav_history cleanly.
    rt.update(|s, _| {
        s.select_thread(t0.clone());
        s.switch_tab(WorkspaceTab::PullRequests);
        assert!(s.can_navigate_back());
        s.disconnect_from_server();
        assert!(s.nav_history.is_empty());
        assert_eq!(s.nav_index, 0);
        assert!(!s.can_navigate_back());
        assert!(!s.can_navigate_forward());
    });
}

#[test]
fn usage_status_bar_shows_daily_target_popover_and_toggles_cleanly() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = sized(state, 1360.0, 860.0);

    // 1. Bottom usage bar sits flush at the bottom of the window with streak, today summary,
    // daily target progress, and quota trigger pill; top-bar fallback pill stays hidden.
    assert!(shows(&rt, "quota-bar"));
    assert!(!shows(&rt, "nav-usage-pill"));
    assert!(shows(&rt, "quota-streak"));
    assert!(shows(&rt, "quota-today"));
    assert!(shows(&rt, "quota-goal"));
    assert!(shows(&rt, "quota-trigger"));
    let (_, bar_y, bar_w, bar_h) = rect_of(&rt, "quota-bar").unwrap();
    assert!((bar_w - 1360.0).abs() <= 1.0 && bar_h >= 24.0 && (bar_y + bar_h - 860.0).abs() <= 1.0);
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // Fits cleanly at narrow and medium widths too.
    for w in [640.0, 860.0, 1100.0] {
        let narrow = sized(connected(), w, 700.0);
        let (x, y, bw, bh) = rect_of(&narrow, "quota-bar").unwrap();
        assert!(x >= 0.0 && bw <= w + 0.5 && (y + bh - 700.0).abs() <= 1.0, "at {w}");
        let (tx, _, tw, _) = rect_of(&narrow, "quota-trigger").unwrap();
        assert!(tx >= 0.0 && tx + tw <= w + 0.5, "trigger fits at {w}: {tx}..{}", tx + tw);
    }

    // 2. Clicking the quota pill opens the breakdown popover; Escape closes it cleanly.
    click(&mut rt, "quota-trigger");
    assert!(shows(&rt, "quota-popover"));
    assert!(shows(&rt, "quota-card-cost"));
    assert!(shows(&rt, "quota-card-tokens"));
    assert!(shows(&rt, "quota-win/codex/codex-5h"));
    assert!(shows(&rt, "quota-win/claude-code/claude-weekly"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "quota-popover"));

    // 3. Popover's Usage button jumps to the Usage tab and closes the popover.
    click(&mut rt, "quota-trigger");
    assert!(shows(&rt, "quota-popover"));
    click(&mut rt, "quota-open-usage");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    assert!(!shows(&rt, "quota-popover"));

    // 4. Clicking Today summary on another tab opens Usage directly.
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Automations));
    settle(&mut rt);
    click(&mut rt, "quota-today");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);

    // 5. Hiding the bottom status bar reveals the compact top-bar Usage pill beside `Usage`,
    // which opens the same breakdown popover below the top bar and closes on Escape.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Master);
        s.run_palette_action(PaletteAction::ToggleUsageStatusBar);
    });
    settle(&mut rt);
    assert!(!shows(&rt, "quota-bar"));
    assert!(shows(&rt, "nav-usage-pill"));
    let (ux, uy, uw, uh) = rect_of(&rt, "nav-usage").unwrap();
    let (px, py, pw, ph) = rect_of(&rt, "nav-usage-pill").unwrap();
    assert!(px >= ux + uw - 0.5 && px - (ux + uw) <= 12.0, "pill sits next to Usage");
    assert!((py + ph * 0.5 - (uy + uh * 0.5)).abs() <= 2.0, "pill aligns vertically with Usage");
    assert!(pw > 20.0 && pw < 110.0, "pill stays compact: {pw}");
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // Compact icon-only narrow toolbars hide the fallback pill cleanly so nothing crowds the bar.
    let mut narrow_hidden = connected();
    narrow_hidden.persisted.show_usage_status_bar = false;
    let narrow_rt = sized(narrow_hidden, 640.0, 700.0);
    assert!(!shows(&narrow_rt, "nav-usage-pill"));
    assert!(!shows(&narrow_rt, "quota-bar"));

    click(&mut rt, "nav-usage-pill");
    assert!(shows(&rt, "quota-popover"));
    assert!(shows(&rt, "quota-card-cost"));
    assert!(shows(&rt, "quota-win/codex/codex-5h"));
    let (_, pop_y, _, _) = rect_of(&rt, "quota-popover").unwrap();
    assert!(pop_y >= py + ph, "popover opens below top-bar pill: pop_y={pop_y} pill_bot={}", py + ph);
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "quota-popover"));

    // Restoring the status bar closes any open popover, brings back `quota-bar`, and hides the pill.
    click(&mut rt, "nav-usage-pill");
    assert!(shows(&rt, "quota-popover"));
    rt.update(|s, _| s.run_palette_action(PaletteAction::ToggleUsageStatusBar));
    settle(&mut rt);
    assert!(!shows(&rt, "quota-popover"));
    assert!(shows(&rt, "quota-bar"));
    assert!(!shows(&rt, "nav-usage-pill"));

    // 6. Background StatusBarUsageLoaded updates status bar without clobbering Usage page cache.
    let before_until = rt.state.usage_summary.until_day.clone();
    let bg = crate::protocol::UsageSummary {
        since_day: "2026-12-17".to_owned(),
        until_day: "2026-12-18".to_owned(),
        ..Default::default()
    };
    rt.update(|s, _| s.apply_event(crate::client::ClientEvent::StatusBarUsageLoaded(Some(Box::new(bg)))));
    settle(&mut rt);
    assert!(rt.state.usage_bar.summary.is_some());
    assert_eq!(rt.state.usage_summary.until_day, before_until);
}

#[test]
fn usage_limits_burndown_toggles_windows_and_gauge_mode() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Usage);
    state.set_usage_metric(crate::app::UsageMetric::Limits);
    let mut rt = sized(state, 1360.0, 860.0);

    // Defaults to burndown mode showing weekly canvas + mode toggle.
    assert!(shows(&rt, "limits-mode-toggle"));
    assert!(shows(&rt, "limit-burndown-canvas/claude-weekly"));
    assert!(shows(&rt, "limit-burndown-canvas/codex-weekly"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // Switching Claude's window pill focuses its 5-hour session burndown.
    click(&mut rt, "limit-win-pick/claude-code/claude-5h");
    assert!(shows(&rt, "limit-burndown-canvas/claude-5h"));
    assert!(!shows(&rt, "limit-burndown-canvas/claude-weekly"));

    // Toggling to gauge bars and back works cleanly.
    click(&mut rt, "limits-mode-bars");
    assert!(!shows(&rt, "limit-burndown-canvas/claude-5h"));
    assert!(shows(&rt, "limit-win/claude-5h"));
    assert!(shows(&rt, "limit-win/claude-weekly"));

    click(&mut rt, "limits-mode-burndown");
    assert!(shows(&rt, "limit-burndown-canvas/claude-5h"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
}

#[test]
fn fresh_start_hides_hub_sidebar_shows_thread_sidebar_and_does_not_persist_open_state() {
    // 1. Fresh state starts with Hub sidebar collapsed (matching inspector) and Thread sidebar
    //    open, without persisting open/closed state across restarts.
    let fresh = AppState::new(false);
    assert!(fresh.sidebar.is_open());
    assert!(!fresh.hub_sidebar.is_open());
    assert!(!fresh.inspector.is_open());
    assert_eq!(fresh.sidebar.width(), crate::custom::spec::SIDEBAR_W[1]);
    assert_eq!(fresh.hub_sidebar.width(), crate::custom::spec::SIDEBAR_W[1]);

    let mut state = connected();
    assert!(state.sidebar.is_open());
    assert!(state.is_thread_list_visible());
    let persisted_before = serde_json::to_string(&state.persisted).unwrap();
    state.toggle_thread_list();
    assert!(!state.sidebar.is_open());
    assert_eq!(
        serde_json::to_string(&state.persisted).unwrap(),
        persisted_before,
        "sidebar open/closed state must not persist across restarts"
    );
    assert!(
        AppState::new(false).sidebar.is_open(),
        "next fresh launch starts with thread sidebar open"
    );
    assert!(
        !AppState::new(false).hub_sidebar.is_open(),
        "next fresh launch starts with hub sidebar collapsed"
    );

    // 2. Fresh Hub Feed startup UX: sidebar collapsed, toggle says "Show thread list",
    //    no floating master-dock-pill, and opening a sheet docks cleanly side by side.
    let mut hub = connected();
    hub.switch_tab(WorkspaceTab::Master);
    let mut hub_rt = sized(hub, 1360.0, 860.0);
    assert!(!hub_rt.state.is_thread_list_visible());
    assert_eq!(rect_of(&hub_rt, "sidebar-pane").unwrap().2, 0.0);
    assert_eq!(
        info(&hub_rt, "sidebar-toggle").label.as_deref(),
        Some("Show thread list")
    );
    assert!(hub_rt.find("master-dock-pill").is_none());
    let env_id = hub_rt.state.environment.environment_id.clone();
    let tid = hub_rt.state.threads[0].id.clone();
    hub_rt.update(|s, _| s.master_peek_thread(env_id, tid.clone()));
    settle(&mut hub_rt);
    assert!(shows(&hub_rt, "hub-dock-div"), "collapsed sidebar gives Hub enough room to dock");
    assert!(!shows(&hub_rt, "master-sheet-dim"));

    // Navigating from Hub (collapsed) to a Thread page shows the sidebar automatically,
    // and returning to Hub keeps Hub's sidebar collapsed.
    hub_rt.update(|s, _| s.select_thread(tid));
    hub_rt.settle_all();
    hub_rt.frame(TICK);
    assert_eq!(hub_rt.state.active_tab, WorkspaceTab::Chat);
    assert!(hub_rt.state.is_thread_list_visible());
    assert_eq!(
        rect_of(&hub_rt, "sidebar-pane").unwrap().2,
        crate::custom::spec::SIDEBAR_W[1]
    );
    assert_eq!(
        info(&hub_rt, "sidebar-toggle").label.as_deref(),
        Some("Hide thread list")
    );
    assert!(hub_rt.find("master-dock-pill").is_none());

    click(&mut hub_rt, "nav-hub");
    hub_rt.settle_all();
    hub_rt.frame(TICK);
    assert_eq!(hub_rt.state.active_tab, WorkspaceTab::Master);
    assert!(!hub_rt.state.is_thread_list_visible());
    assert_eq!(rect_of(&hub_rt, "sidebar-pane").unwrap().2, 0.0);

    // 3. Fresh Chat startup UX: sidebar open by default, compact Hub orb hidden until collapsed.
    let mut chat_rt = sized(connected(), 1360.0, 860.0);
    assert!(chat_rt.state.is_thread_list_visible());
    assert_eq!(
        rect_of(&chat_rt, "sidebar-pane").unwrap().2,
        crate::custom::spec::SIDEBAR_W[1]
    );
    assert_eq!(
        info(&chat_rt, "sidebar-toggle").label.as_deref(),
        Some("Hide thread list")
    );
    assert!(chat_rt.find("master-dock-pill").is_none());
    click(&mut chat_rt, "sidebar-toggle");
    chat_rt.settle_all();
    chat_rt.frame(TICK);
    assert!(!chat_rt.state.is_thread_list_visible());
    assert_eq!(rect_of(&chat_rt, "sidebar-pane").unwrap().2, 0.0);
    assert_eq!(
        info(&chat_rt, "sidebar-toggle").label.as_deref(),
        Some("Show thread list")
    );
    assert!(chat_rt.find("master-dock-pill").is_some());

    // Re-opening via toggle restores the thread sidebar and hides the compact Hub orb.
    click(&mut chat_rt, "sidebar-toggle");
    chat_rt.settle_all();
    chat_rt.frame(TICK);
    assert!(chat_rt.state.is_thread_list_visible());
    assert_eq!(
        rect_of(&chat_rt, "sidebar-pane").unwrap().2,
        crate::custom::spec::SIDEBAR_W[1]
    );
    assert!(chat_rt.find("master-dock-pill").is_none());

    // 4. Resizing the sidebar on Thread page syncs the saved width to Hub's sidebar pane too.
    let (gx, gy, gw, gh) = rect_of(&chat_rt, "sidebar-grip").unwrap();
    let (sx, sy) = (gx + gw * 0.5, gy + gh * 0.5);
    chat_rt.pointer_down(sx, sy);
    chat_rt.pointer_move(sx + 48.0, sy);
    chat_rt.frame(TICK);
    chat_rt.pointer_up(sx + 48.0, sy);
    chat_rt.settle_all();
    chat_rt.frame(TICK);
    let resized_w = chat_rt.state.sidebar.width();
    assert!((resized_w - (crate::custom::spec::SIDEBAR_W[1] + 48.0)).abs() <= 1.0);
    assert_eq!(chat_rt.state.hub_sidebar.width(), resized_w);
}

#[test]
fn collapsed_sidebar_reveals_cleanly_via_toggle_shortcut_palette_search_and_rename() {
    let mut state = connected();
    state.switch_tab(WorkspaceTab::Master);
    state.master.input.focused = true;
    let mut rt = sized(state, 1360.0, 860.0);
    assert!(!rt.state.is_thread_list_visible());

    // 1. Toolbar toggle opens and closes in place on Hub Feed.
    click(&mut rt, "sidebar-toggle");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_thread_list_visible());
    assert_eq!(
        info(&rt, "sidebar-toggle").label.as_deref(),
        Some("Hide thread list")
    );
    click(&mut rt, "sidebar-toggle");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(!rt.state.is_thread_list_visible());
    assert_eq!(
        info(&rt, "sidebar-toggle").label.as_deref(),
        Some("Show thread list")
    );

    // 2. Command Palette `ToggleSidebar` opens and closes the sidebar cleanly.
    command(&mut rt, 'k', false);
    press(&mut rt, Key::Text("> toggle thread list".into()));
    assert_eq!(rt.state.palette_items()[0].id, "cmd-sidebar");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.is_thread_list_visible());
    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());

    // 3. ⇧⌘F (`focus_thread_search`) from Hub Feed with Hub composer focused reveals sidebar and
    //    routes typing into thread search rather than the Hub composer.
    rt.update(|s, tx| {
        s.master.input.focused = true;
        tx.focus(crate::app::MASTER_INPUT_KEY, false);
    });
    settle(&mut rt);
    command(&mut rt, 'f', true);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.state.search.focused);
    assert!(!rt.state.master.input.focused);
    press(&mut rt, Key::Text("rune".into()));
    assert_eq!(rt.state.search.text, "rune");
    assert!(rt.state.master.input.text.is_empty());
    press(&mut rt, Key::Escape);
    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());

    // 4. In-place rename reveal from Hub Feed opens the collapsed sidebar and focuses the rename field.
    let target_id = rt.state.threads[0].id.clone();
    let original_title = rt.state.threads[0].title.clone();
    rt.update(|s, tx| {
        s.master.input.focused = true;
        tx.focus(crate::app::MASTER_INPUT_KEY, false);
    });
    settle(&mut rt);
    rt.update(|s, _| s.start_rename_thread(target_id.clone(), original_title));
    settle(&mut rt);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.state.is_renaming_thread(&target_id));
    assert!(!rt.state.master.input.focused);
    press(&mut rt, Key::Text("Renamed from Hub".into()));
    press(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.thread_by_id(&target_id).unwrap().title,
        "Renamed from Hub"
    );
    assert!(rt.state.master.input.text.is_empty());

    // 5. From Pull Requests with sidebar collapsed, ⌘B and ⇧⌘F switch to Chat and reveal the sidebar.
    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    assert!(!rt.state.is_thread_list_visible());
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(rt.state.is_thread_list_visible());

    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());
    rt.update(|s, _| s.switch_tab(WorkspaceTab::PullRequests));
    settle(&mut rt);
    command(&mut rt, 'f', true);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.state.search.focused);
}

#[test]
fn usage_limits_burndown_defaults_antigravity_to_primary_weekly_7d() {
    use crate::protocol::{
        ServerProvider, ServerProviderUsageLimits, ServerProviderUsageWindow, epoch_secs_now,
        iso8601_utc_from_epoch_secs,
    };

    let now = epoch_secs_now();
    let mut state = connected();
    state.providers = vec![ServerProvider {
        instance_id: "antigravity-default".to_owned(),
        driver: "antigravity".to_owned(),
        display_name: Some("Antigravity".to_owned()),
        status: Some("ready".to_owned()),
        enabled: Some(true),
        installed: Some(true),
        usage_limits: Some(ServerProviderUsageLimits {
            checked_at: iso8601_utc_from_epoch_secs(now),
            windows: vec![
                ServerProviderUsageWindow {
                    id: "gemini-5h".to_owned(),
                    kind: "session".to_owned(),
                    label: "Session".to_owned(),
                    used_percent: 4.0,
                    resets_at: Some(iso8601_utc_from_epoch_secs(now + 15_540)),
                    overage_allowed: None,
                    window_duration_mins: Some(300),
                },
                ServerProviderUsageWindow {
                    id: "gemini-weekly".to_owned(),
                    kind: "weekly".to_owned(),
                    label: "Weekly".to_owned(),
                    used_percent: 74.0,
                    resets_at: Some(iso8601_utc_from_epoch_secs(now + 97_200)),
                    overage_allowed: None,
                    window_duration_mins: Some(10_080),
                },
                ServerProviderUsageWindow {
                    id: "3p-5h".to_owned(),
                    kind: "session".to_owned(),
                    label: "Claude and GPT session".to_owned(),
                    used_percent: 0.0,
                    resets_at: None,
                    overage_allowed: None,
                    window_duration_mins: Some(300),
                },
                ServerProviderUsageWindow {
                    id: "3p-weekly".to_owned(),
                    kind: "weekly".to_owned(),
                    label: "Claude and GPT weekly".to_owned(),
                    used_percent: 0.0,
                    resets_at: None,
                    overage_allowed: None,
                    window_duration_mins: Some(10_080),
                },
            ],
            zero_spend_cap: None,
            unavailable: None,
        }),
        ..Default::default()
    }]
    .into();
    state.switch_tab(WorkspaceTab::Usage);
    state.set_usage_metric(crate::app::UsageMetric::Limits);
    let mut rt = sized(state, 1360.0, 860.0);

    // Defaults to the primary Antigravity 7d weekly window, not the third-party 7d weekly window.
    assert!(shows(&rt, "limit-burndown-canvas/gemini-weekly"));
    assert!(shows(&rt, "limit-sibling/antigravity-default/gemini-5h"));
    assert!(shows(&rt, "limit-sibling/antigravity-default/3p-5h"));
    assert!(shows(&rt, "limit-sibling/antigravity-default/3p-weekly"));
    assert!(!shows(&rt, "limit-sibling/antigravity-default/gemini-weekly"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // User can still switch to another window (e.g. 5h session or third-party weekly).
    click(&mut rt, "limit-win-pick/antigravity-default/gemini-5h");
    assert!(shows(&rt, "limit-burndown-canvas/gemini-5h"));
    assert!(!shows(&rt, "limit-burndown-canvas/gemini-weekly"));
}

#[test]
fn usage_limits_burndown_defaults_all_providers_to_weekly() {
    use crate::protocol::{
        ServerProvider, ServerProviderUsageLimits, ServerProviderUsageWindow, epoch_secs_now,
        iso8601_utc_from_epoch_secs,
    };

    let now = epoch_secs_now();
    let mk_win = |id: &str, kind: &str, label: &str, used: f64, reset_in: Option<i64>, mins: Option<u64>| {
        ServerProviderUsageWindow {
            id: id.to_owned(),
            kind: kind.to_owned(),
            label: label.to_owned(),
            used_percent: used,
            resets_at: reset_in.map(|dt| iso8601_utc_from_epoch_secs(now + dt)),
            overage_allowed: None,
            window_duration_mins: mins,
        }
    };
    let mk_prov = |instance_id: &str, driver: &str, display_name: &str, windows: Vec<ServerProviderUsageWindow>| {
        ServerProvider {
            instance_id: instance_id.to_owned(),
            driver: driver.to_owned(),
            display_name: Some(display_name.to_owned()),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            installed: Some(true),
            usage_limits: Some(ServerProviderUsageLimits {
                checked_at: iso8601_utc_from_epoch_secs(now),
                windows,
                zero_spend_cap: None,
                unavailable: None,
            }),
            ..Default::default()
        }
    };

    let mut state = connected();
    state.providers = vec![
        mk_prov(
            "claude-code",
            "claudeAgent",
            "Claude Code",
            vec![
                mk_win("five_hour", "session", "Session", 38.0, Some(9_400), Some(300)),
                mk_win("seven_day", "weekly", "Weekly", 54.0, Some(260_000), Some(10_080)),
                mk_win("seven_day_sonnet", "weekly", "Sonnet", 12.0, Some(260_000), Some(10_080)),
                mk_win("monthly_spend", "monthly", "Monthly spend", 10.0, Some(1_200_000), Some(43_200)),
            ],
        ),
        mk_prov(
            "codex",
            "codex",
            "Codex",
            vec![
                mk_win("primary", "session", "Session", 22.0, Some(12_800), Some(300)),
                mk_win("secondary", "weekly", "Weekly", 31.0, Some(410_000), Some(10_080)),
                mk_win("individual", "monthly", "Monthly credit limit", 5.0, Some(1_500_000), Some(43_200)),
            ],
        ),
        mk_prov(
            "opencode",
            "opencode",
            "OpenCode",
            vec![
                mk_win("go_rolling", "session", "Go session", 15.0, Some(10_000), Some(300)),
                mk_win("go_weekly", "weekly", "Go weekly", 40.0, Some(300_000), Some(10_080)),
                mk_win("go_monthly", "monthly", "Go monthly", 20.0, Some(1_500_000), Some(43_200)),
            ],
        ),
        mk_prov(
            "antigravity-default",
            "antigravity",
            "Antigravity",
            vec![
                mk_win("gemini-5h", "session", "Session", 4.0, Some(15_540), Some(300)),
                mk_win("gemini-weekly", "weekly", "Weekly", 74.0, Some(97_200), Some(10_080)),
                mk_win("3p-5h", "session", "Claude and GPT session", 0.0, None, Some(300)),
                mk_win("3p-weekly", "weekly", "Claude and GPT weekly", 0.0, None, Some(10_080)),
            ],
        ),
    ]
    .into();
    state.switch_tab(WorkspaceTab::Usage);
    state.set_usage_metric(crate::app::UsageMetric::Limits);
    let rt = sized(state, 1360.0, 1600.0);

    assert!(shows(&rt, "limit-burndown-canvas/seven_day"));
    assert!(shows(&rt, "limit-burndown-canvas/secondary"));
    assert!(shows(&rt, "limit-burndown-canvas/go_weekly"));
    assert!(shows(&rt, "limit-burndown-canvas/gemini-weekly"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
}

#[test]
fn palette_searches_older_settled_threads_pr_titles_and_messages_with_isolation() {
    use crate::client::ThreadSearchOrigin;
    use crate::protocol::{
        OlderSettledCount, OlderSettledSummary, ThreadPullRequestLink, ThreadPullRequestSnapshot,
    };

    let (mut state, sent) = harness::live();
    state.older_settled = Some(OlderSettledSummary {
        before: "2026-12-15T00:00:00Z".to_owned(),
        as_of_sequence: 42,
        counts: vec![OlderSettledCount {
            project_id: "proj-t3code".to_owned(),
            count: 9,
        }],
    });
    let mut rt = runtime(state);
    harness::commands(&sent);

    // 1. Open Cmd+K and type a query -> dispatches Palette search with `older_settled_before`.
    command(&mut rt, 'k', false);
    press(&mut rt, Key::Text("lookahead".into()));
    settle(&mut rt);
    let cmds = harness::commands(&sent);
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            ClientCommand::SearchThreads {
                query,
                project_ids: None,
                older_settled_before,
                titles_only: false,
                origin: ThreadSearchOrigin::Palette,
                ..
            } if query == "lookahead"
                && older_settled_before.as_deref() == Some("2026-12-15T00:00:00Z")
        )),
        "Cmd+K must dispatch SearchThreads with older_settled_before and Palette origin: {cmds:?}"
    );
    assert!(rt.state.is_palette_thread_search_pending());
    assert!(
        shows(&rt, "palette-search-pending"),
        "Cmd+K must show searching indicator while waiting for older settled threads"
    );
    assert!(
        rt.state.thread_search_last_dispatched.is_empty(),
        "Palette search must not overwrite sidebar search state"
    );

    // 2. Deliver older settled threads: one matching by title, one by PR title, one only in messages.
    let mut old_title = test_thread(
        "old-settled-title",
        "proj-t3code",
        "Rebase & fix feat(planner): add slot lookahead",
    );
    old_title.settled_at = Some("2026-12-10T00:00:00Z".into());
    old_title.settled_override = Some("settled".into());

    let mut old_pr = test_thread("old-settled-pr", "proj-t3code", "Rank Open PRs by Impact");
    old_pr.settled_at = Some("2026-12-08T00:00:00Z".into());
    old_pr.settled_override = Some("settled".into());
    old_pr.pull_requests.push(ThreadPullRequestLink {
        host: "github.com".to_owned(),
        repository: "acme/router-rs".to_owned(),
        number: 3605,
        url: "https://github.com/acme/router-rs/pull/3605".to_owned(),
        source: "linked".to_owned(),
        linked_at: "2026-12-08T00:00:00Z".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("merged".to_owned()),
            title: Some("feat(planner): add slot lookahead, cliff guard".to_owned()),
            ..Default::default()
        })),
    });

    let mut old_msg = test_thread(
        "old-settled-msg",
        "proj-t3code",
        "Parallel PR conflict auto rebase",
    );
    old_msg.settled_at = Some("2026-12-05T00:00:00Z".into());
    old_msg.settled_override = Some("settled".into());

    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "lookahead".to_owned(),
            origin: ThreadSearchOrigin::Palette,
            matches: vec![ThreadSearchMatch {
                thread_id: "old-settled-msg".to_owned(),
                project_id: "proj-t3code".to_owned(),
                source: "user".to_owned(),
                snippet: "we need slot lookahead before landing".to_owned(),
                quality: Some(1.25),
                message_id: Some("msg-look-1".to_owned()),
                ..Default::default()
            }],
            threads: vec![old_title, old_pr, old_msg],
        });
    });
    settle(&mut rt);

    assert!(!rt.state.is_palette_thread_search_pending());
    let items = rt.state.palette_items();
    let title_item = items
        .iter()
        .find(|it| it.id == "jump-old-settled-title")
        .expect("older settled title match must appear in Cmd+K");
    assert!(title_item.settled);
    assert_eq!(title_item.group, "Threads");

    let pr_item = items
        .iter()
        .find(|it| it.id == "jump-old-settled-pr")
        .expect("older settled PR-title match must appear in Cmd+K");
    assert!(pr_item.settled);
    assert_eq!(pr_item.group, "Threads");
    assert!(
        pr_item
            .subtitle
            .contains("PR: #3605 feat(planner): add slot lookahead"),
        "PR-matched thread subtitle should explain the PR match: {}",
        pr_item.subtitle
    );

    let msg_item = items
        .iter()
        .find(|it| it.id == "jump-msg-old-settled-msg")
        .expect("message-only match must appear under In messages");
    assert_eq!(msg_item.group, "In messages");
    assert!(msg_item.settled);
    assert!(msg_item.subtitle.starts_with("You: "));
    assert!(
        !items.iter().any(|it| it.id == "jump-old-settled-msg"),
        "message-only match must not be duplicated under Threads"
    );
    assert!(shows(&rt, "heading/In messages"));
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // 3. Selecting the In messages row retains the older settled thread and sets pending_message_jump.
    click(&mut rt, "jump-msg-old-settled-msg");
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("old-settled-msg"));
    assert!(
        rt.state.thread_by_id("old-settled-msg").is_some(),
        "opened older settled thread must be retained in state.threads after closing palette"
    );
    assert_eq!(
        rt.state
            .pending_message_jump
            .as_ref()
            .map(|j| (j.thread_id.as_str(), j.message_id.as_str())),
        Some(("old-settled-msg", "msg-look-1"))
    );
    assert!(rt.state.palette_thread_search_extra_threads.is_empty());

    // 4. `>settle` (commands-only) must NOT dispatch SearchThreads; 2-char query uses titles_only.
    command(&mut rt, 'k', false);
    harness::commands(&sent);
    press(&mut rt, Key::Text(">settle".into()));
    settle(&mut rt);
    assert!(
        !harness::commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::SearchThreads { .. })),
        "> commands-only query must not hit orchestration.searchThreads"
    );

    click(&mut rt, "picker-clear");
    press(&mut rt, Key::Text("ci".into()));
    settle(&mut rt);
    let short_cmds = harness::commands(&sent);
    assert!(
        short_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::SearchThreads {
                query,
                titles_only: true,
                origin: ThreadSearchOrigin::Palette,
                ..
            } if query == "ci"
        )),
        "2-char palette query must pass titles_only=true: {short_cmds:?}"
    );

    // 5. Failed palette search surfaces error with Retry button.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchFailed {
            query: "ci".to_owned(),
            origin: ThreadSearchOrigin::Palette,
        });
    });
    settle(&mut rt);
    assert!(shows(&rt, "palette-search-error"));
    click(&mut rt, "palette-search-retry");
    assert!(
        harness::commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::SearchThreads {
                query,
                origin: ThreadSearchOrigin::Palette,
                ..
            } if query == "ci"
        )),
        "clicking palette-search-retry must re-dispatch SearchThreads"
    );
}

#[test]
fn sidebar_search_matches_linked_pr_titles_and_multi_word_queries() {
    use crate::protocol::{ThreadPullRequestLink, ThreadPullRequestSnapshot};

    let mut state = AppState::new_with_fixtures();
    let mut pr_settled = test_thread("sr-pr-settled", "proj-t3code", "Quote Quality Improvement");
    pr_settled.settled_at = Some("2026-12-20T00:00:00Z".into());
    pr_settled.settled_override = Some("settled".into());
    pr_settled.pull_requests.push(ThreadPullRequestLink {
        host: "github.com".to_owned(),
        repository: "acme/router-rs".to_owned(),
        number: 3605,
        url: "https://github.com/acme/router-rs/pull/3605".to_owned(),
        source: "linked".to_owned(),
        linked_at: "2026-12-20T00:00:00Z".to_owned(),
        snapshot: Some(Box::new(ThreadPullRequestSnapshot {
            state: Some("merged".to_owned()),
            title: Some("feat(planner): add slot lookahead, cliff guard".to_owned()),
            ..Default::default()
        })),
    });
    state.threads.push(pr_settled);

    let mut rt = runtime(state);
    command(&mut rt, 'f', true);
    press(&mut rt, Key::Text("planner lookahead".into()));
    settle(&mut rt);
    assert_eq!(rt.state.sidebar_search_ids(), ["sr-pr-settled"]);
    assert!(shows(&rt, "search-result/sr-pr-settled"));
    assert!(shows(&rt, "search-section-settled"));
}

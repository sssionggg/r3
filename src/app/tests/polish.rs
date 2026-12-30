#![forbid(unsafe_code)]

//! Layout and visibility rules that are easy to lose: what a row says about the threads under it,
//! what stays on screen in a small window, and what a form needs before it can be sent.

use super::harness::{self, connected, rect_of, says, scene, settle_frames, test_lineage};
use super::*;

fn runtime(state: AppState) -> Runtime<AppState> {
    let mut rt = harness::runtime(state);
    settle_frames(&mut rt, 10);
    rt
}

fn sized(state: AppState, w: f32, h: f32) -> Runtime<AppState> {
    let mut rt = harness::sized(state, w, h);
    settle_frames(&mut rt, 10);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    settle_frames(rt, 30);
}

fn texts(rt: &Runtime<AppState>, inside: &str) -> Vec<String> {
    let (x, y, w, h) = rect_of(rt, inside).unwrap_or_else(|| panic!("{inside} is on screen"));
    rt.elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.rect[0] >= x
                && e.rect[1] >= y
                && e.rect[0] + e.rect[2] <= x + w + 0.5
                && e.rect[1] + e.rect[3] <= y + h + 0.5
        })
        .filter_map(|e| e.text)
        .collect()
}

fn child_of(state: &AppState, parent: &str, id: &str, relationship: &str) -> ThreadShell {
    let mut child = state.thread_by_id(parent).expect("the parent exists").clone();
    child.id = id.to_owned();
    child.title = format!("Child {id}");
    child.group = None;
    child.pinned_at = None;
    child.pending_runtime_request = None;
    child.lineage = Some(Box::new(test_lineage(parent, relationship)));
    child
}

fn asks_to_run(thread: &mut ThreadShell) {
    thread.status = "waiting".to_owned();
    thread.pending_runtime_request = Some(Box::new(crate::protocol::PendingRuntimeRequestSummary {
        request_id: format!("req-{}", thread.id),
        request_kind: Some("command".to_owned()),
        created_at: None,
    }));
}

#[test]
fn a_child_waiting_on_you_shows_on_the_thread_it_runs_under() {
    let mut state = AppState::new_with_fixtures();
    // A quiet thread in the list, with a side chat, and a subagent two levels down.
    let parent = state
        .partition_lab_threads()
        .active
        .iter()
        .find(|t| !t.needs_attention())
        .expect("a quiet thread")
        .id
        .clone();
    state.thread_completed_unseen.clear();
    let side = child_of(&state, &parent, "side-1", "side_chat");
    state.threads.push(side);
    let sub = child_of(&state, "side-1", "sub-1", "subagent");
    state.threads.push(sub);
    let (rail, dock) = (state.threads_waiting_on_user(), state.dock_badge_count());
    assert!(state.child_ask_for(&parent).is_none());

    asks_to_run(state.threads.iter_mut().find(|t| t.id == "sub-1").unwrap());
    assert_eq!(state.child_ask_for(&parent).map(|t| t.id.as_str()), Some("sub-1"));
    assert_eq!(state.threads_waiting_on_user(), rail + 1, "the rail badge counts the thread");
    assert_eq!(state.dock_badge_count(), dock + 1, "and so does the Dock's");

    // Two children waiting are still one thread to go to.
    asks_to_run(state.threads.iter_mut().find(|t| t.id == "side-1").unwrap());
    assert_eq!(state.threads_waiting_on_user(), rail + 1);
    assert_eq!(state.dock_badge_count(), dock + 1);

    let row = format!("thread/{parent}");
    let mut rt = runtime(state);
    assert!(texts(&rt, &row).iter().any(|t| t == "Approval"), "{:?}", texts(&rt, &row));

    rt.update(|s, _| {
        for id in ["side-1", "sub-1"] {
            let child = s.threads.iter_mut().find(|t| t.id == id).unwrap();
            child.pending_runtime_request = None;
            child.status = "idle".to_owned();
        }
    });
    settle(&mut rt);
    assert!(!texts(&rt, &row).iter().any(|t| t == "Approval"), "answered, so the row is quiet");
}

#[test]
fn open_shelves_leave_room_for_the_thread_list() {
    let rt = sized(scene("sidebar-shelves"), 940.0, 620.0);
    let on_screen = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("thread/")))
        .filter(|e| e.rect[1] >= 0.0 && e.rect[1] + e.rect[3] <= 620.0)
        .count();
    let (_, _, _, list_h) = rect_of(&rt, "sidebar-unified-list").expect("the thread list");
    assert!(list_h >= 150.0, "the list keeps its height beside four open shelves (h={list_h})");
    assert!(on_screen >= 3, "{on_screen} threads can be read");
}

#[test]
fn the_files_tree_makes_way_for_code_in_a_narrow_panel() {
    let mut state = AppState::new_with_fixtures();
    state.open_right_panel_files();
    state.selected_file = Some("README.md".to_owned());

    state.right_panel_w.set(560.0);
    assert!(!state.files_tree_shown());
    state.right_panel_w.set(900.0);
    assert!(state.files_tree_shown());

    // What was picked holds at any width.
    state.files_tree_open = Some(false);
    assert!(!state.files_tree_shown());
    state.files_tree_open = Some(true);
    state.right_panel_w.set(400.0);
    assert!(state.files_tree_shown());

    state.files_tree_open = None;
    state.file_search_done = Some("needle".to_owned());
    assert!(state.files_tree_shown(), "search results show in its place");
    state.file_search_done = None;
    state.selected_file = None;
    assert!(state.files_tree_shown(), "with no file open there is only the tree");
}

#[test]
fn the_line_count_follows_the_text_being_edited() {
    let mut state = AppState::new_with_fixtures();
    state.open_right_panel_files();
    state.selected_file = Some("notes.md".to_owned());
    state.selected_file_contents = "one\ntwo\n".into();
    assert_eq!(state.file_line_count(), 2);
    // The editor also numbers the empty line after the last newline.
    state.start_editing_file();
    assert_eq!(state.file_line_count(), 3);
    state.file_editor.text.push_str("three\nfour\n");
    assert_eq!(state.file_line_count(), 5);

    let mut rt = runtime(state);
    assert!(says(&rt, "5 lines"));
    rt.update(|s, _| s.file_editor.text.push_str("five\n"));
    settle(&mut rt);
    assert!(says(&rt, "6 lines"));
}

#[test]
fn a_pull_request_has_the_same_tabs_on_its_page_and_in_the_panel() {
    let names = PrViewTab::ALL.map(PrViewTab::label);
    assert_eq!(names, ["Conversation", "Files", "Checks", "Commits"]);

    // Left to right, the label of each tab whose key starts with one of `keys`.
    let tabs = |rt: &Runtime<AppState>, keys: [&str; 4]| {
        let mut found: Vec<(f32, String)> = keys
            .iter()
            .map(|key| {
                let (x, ..) = rect_of(rt, key).unwrap_or_else(|| panic!("{key} is on screen"));
                (x, texts(rt, key).remove(0))
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, label)| label).collect::<Vec<_>>()
    };
    let drawer = runtime(scene("chat-pr-view"));
    let keys = ["pr-tab-overview", "pr-tab-files", "pr-tab-checks", "pr-tab-commits"];
    assert_eq!(tabs(&drawer, keys), names);
    let page = runtime(scene("prs-linked-threads"));
    let keys =
        ["pr-page-tab/conversation", "pr-page-tab/files", "pr-page-tab/checks", "pr-page-tab/commits"];
    assert_eq!(tabs(&page, keys), names);
}

#[test]
fn activity_totals_take_two_columns_on_a_narrow_page() {
    let columns = |w: f32| {
        let rt = sized(scene("usage-activity"), w, 1400.0);
        assert!(rt.find("activity-totals").is_some());
        let at = |label: &str| {
            let elements = rt.elements();
            let cell = elements.iter().find(|e| e.text.as_deref() == Some(label));
            cell.unwrap_or_else(|| panic!("{label} is on the page")).rect
        };
        let labels = ["Prompts sent", "From mobile", "Words sent", "Provider sessions"];
        let first = at(labels[0])[1];
        for label in ["Longest streak", "Avg. human time / day"] {
            let [x, _, label_w, _] = at(label);
            assert!(x + label_w <= w, "{label} is cut off at {w}");
        }
        labels.iter().filter(|label| (at(label)[1] - first).abs() < 1.0).count()
    };
    assert_eq!(columns(1360.0), 4);
    assert_eq!(columns(760.0), 2);
}

#[test]
fn a_new_task_can_be_created_once_the_form_is_complete() {
    let mut state = AppState::new_with_fixtures();
    state.switch_tab(WorkspaceTab::Automations);
    state.scheduled_tasks.clear();
    assert!(!state.new_task_ready());

    let mut rt = runtime(state);
    rt.click("sched-new-btn");
    settle(&mut rt);
    let try_create = |rt: &mut Runtime<AppState>| {
        rt.click("sched-create-btn");
        settle(rt);
        rt.state.scheduled_tasks.len()
    };
    assert_eq!(try_create(&mut rt), 0, "nothing is filled in");
    assert!(rt.state.error_banner.is_none(), "the button is off, so nothing complains");

    rt.update(|s, _| s.new_task.title = TextEdit::new("Nightly lint"));
    assert!(!rt.state.new_task_ready(), "it has nothing to run");
    rt.update(|s, _| s.new_task.prompt = TextEdit::new("   "));
    assert!(!rt.state.new_task_ready(), "and spaces are nothing");
    rt.update(|s, _| {
        s.new_task.prompt = TextEdit::new("Run clippy\nthen the tests");
        s.new_task.minutes = TextEdit::new("soon");
    });
    settle(&mut rt);
    assert!(!rt.state.new_task_ready());
    assert_eq!(try_create(&mut rt), 0, "a schedule that is no number stops it");

    rt.update(|s, _| s.new_task.minutes = TextEdit::new("60"));
    settle(&mut rt);
    assert!(rt.state.new_task_ready());

    // Name, prompt, schedule, project, then both buttons together at the bottom right.
    let top = |key: &str| rect_of(&rt, key).unwrap_or_else(|| panic!("{key} is on screen")).1;
    let order = ["sched-new-prompt", "sched-new-project-trigger", "sched-create-btn"].map(top);
    assert!(order.is_sorted(), "{order:?}");
    assert!(
        rect_of(&rt, "sched-new-prompt").unwrap().3 >= 60.0,
        "the prompt has room for more than one line"
    );
    assert_eq!(try_create(&mut rt), 1);
    assert_eq!(rt.state.scheduled_tasks[0].prompt, "Run clippy\nthen the tests");
}

#[test]
fn return_picks_a_choice_and_then_sends_the_answer() {
    let key = crate::client::RuntimeKey {
        thread_id: "thr-ws-backpressure".into(),
        request_id: "input".into(),
    };
    let mut s = connected();
    s.auth_session.permissions = Some(vec!["orchestration:operate".into()]);
    s.select_thread(key.thread_id.clone());
    let question = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request", "id": "question", "requestId": "input",
            "status": "pending",
            "questions": [{
                "id": "size", "question": "Which size?",
                "options": [{ "label": "Small" }, { "label": "Large" }]
            }]
        }),
        &[],
    )
    .unwrap();
    s.timelines.insert(key.thread_id.clone(), vec![question]);
    let mut rt = runtime(s);
    rt.update(|_, tx| tx.focus("composer-qopt/size/1", false));
    settle(&mut rt);
    let answer = |rt: &Runtime<AppState>| {
        rt.state.runtime_requests.drafts.get(&key).and_then(|d| d.get("size"))
            .is_some_and(|d| d.selected("Large"))
    };
    rt.key(KeyEvent::from(Key::Enter));
    settle(&mut rt);
    assert!(answer(&rt), "the first Return picks it");
    let status = |rt: &Runtime<AppState>| match &rt.state.timelines[&key.thread_id][0] {
        TimelineItem::UserInputRequest { status, .. } => status.clone(),
        other => panic!("the question is still there, not {other:?}"),
    };
    assert_eq!(status(&rt), "pending");
    rt.key(KeyEvent::from(Key::Enter));
    settle(&mut rt);
    assert_eq!(status(&rt), "Answered", "the second sends it");
}

#[test]
fn the_find_bar_stays_on_the_stage() {
    use crate::ui::timeline::find_bar_frame;
    assert_eq!(find_bar_frame(1200.0, false), (18.0, 316.0));
    assert_eq!(find_bar_frame(1200.0, true), (310.0, 316.0), "beside the details card");
    for stage_w in [240.0, 320.0, 480.0, 560.0, 640.0, 760.0] {
        for card in [false, true] {
            let (right, width) = find_bar_frame(stage_w, card);
            assert!(right >= 10.0 && stage_w - right - width >= 9.5, "{stage_w}: {right} {width}");
        }
    }
}

#[test]
fn settings_keep_the_window_behind_them_quiet_when_it_is_small() {
    let rt = sized(scene("settings-general"), 940.0, 620.0);
    let left = |text: &str| {
        let pane = rect_of(&rt, "settings-content-pane").unwrap().0;
        rt.elements()
            .into_iter()
            .find(|e| e.text.as_deref() == Some(text) && e.rect[0] >= pane)
            .unwrap_or_else(|| panic!("{text} is on screen"))
            .rect[0]
    };
    assert!((left("Settings") - left("Launch and quit")).abs() < 0.5, "one left edge");
}

#[test]
fn the_title_shortens_before_a_short_project_name() {
    let name_w = |scene_name: &str, (w, h)| {
        let rt = sized(scene(scene_name), w, h);
        rect_of(&rt, "toolbar-proj-name").expect("the project's name is in the toolbar").2
    };
    let whole = name_w("waiting", (1600.0, 860.0));
    assert!((name_w("waiting", (940.0, 620.0)) - whole).abs() < 0.5, "t3code, not t3…");
}

#[test]
fn the_selection_toolbar_stands_clear_of_scroll_to_end() {
    let mut rt = runtime(scene("activity-expanded"));
    rt.update(|s, _| {
        s.selected_assistant_quote = Some(SelectedAssistantPassage {
            message_id: String::new(),
            thread_id: s.selected_thread.clone().unwrap(),
            text: "zero Electron".to_owned(),
            prefix: String::new(),
            suffix: String::new(),
            start: 0,
            end: "zero Electron".len(),
            marks: Vec::new(),
        });
    });
    settle(&mut rt);
    let (bar_x, bar_y, bar_w, bar_h) = rect_of(&rt, "selection-quote-toolbar").expect("the toolbar");
    let (pill_x, pill_y, pill_w, _) = rect_of(&rt, "scroll-to-bottom-btn").expect("the pill");
    assert!(bar_y + bar_h <= pill_y, "one above the other");
    let (bar_mid, pill_mid) = (bar_x + bar_w / 2.0, pill_x + pill_w / 2.0);
    assert!((bar_mid - pill_mid).abs() < 1.0, "both over the middle of the messages");
}

#[test]
fn the_model_pickers_columns_line_up() {
    let mut state = AppState::new_with_fixtures();
    state.toggle_model_picker();
    let rt = runtime(state);
    let first_row = |list: &str| {
        let (x, y, w, h) = rect_of(&rt, list).unwrap_or_else(|| panic!("{list} is on screen"));
        rt.elements()
            .into_iter()
            .filter(|e| e.rect[0] > x && e.rect[1] > y && e.rect[0] < x + w && e.rect[1] < y + h)
            .filter(|e| e.key.is_some() && e.rect[3] >= 28.0)
            .map(|e| (e.rect[1], e.rect[3]))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .expect("the list has a row")
    };
    let rows = ["model-picker-providers", "model-picker-list", "model-picker-effort-list"].map(first_row);
    assert!(rows.iter().all(|row| *row == rows[0]), "{rows:?}");
}

#[test]
fn clicking_toolbar_project_breadcrumb_starts_new_draft_thread_in_project() {
    let mut rt = runtime(AppState::new_with_fixtures());
    let original_tid = rt.state.selected_thread.clone().expect("active thread");
    let expected_pid = rt
        .state
        .active_thread()
        .expect("active thread shell")
        .project_id
        .clone();

    assert!(rt.find("toolbar-proj-btn").is_some());
    rt.click("toolbar-proj-name");
    settle(&mut rt);

    let new_tid = rt.state.selected_thread.clone().expect("draft thread selected");
    assert_ne!(new_tid, original_tid, "clicking project breadcrumb must open a new thread");
    assert!(rt.state.draft_threads.contains(&new_tid), "new thread is a draft");
    assert_eq!(
        rt.state.active_thread().map(|t| t.project_id.as_str()),
        Some(expected_pid.as_str()),
        "new draft thread must belong to the clicked breadcrumb project"
    );
    assert!(rt.state.composer.focused, "composer should be focused for the new thread");
}

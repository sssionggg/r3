#![forbid(unsafe_code)]

use rune::Runtime;

use super::harness::{
    TICK, click, command, info, live, mount, press, rect_of, settle_frames, shows, sized,
    test_thread,
};
use super::*;
use crate::client::{ClientCommand, ClientEvent, ComposerKind, MessageDraft};
use crate::custom::fences::{MASTER_CONTEXT_CLOSE, MASTER_CONTEXT_OPEN, strip_context};
use crate::protocol::PendingRuntimeRequestSummary;

#[test]
fn option_c_dock_and_single_chatbox_work_across_tabs() {
    let mut rt = sized(AppState::new_with_fixtures(), 1280.0, 760.0);

    // Fresh start keeps the sidebar visible on Threads, hiding the floating Hub orb.
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.find("nav-hub").is_some());
    assert!(rt.find("sidebar-master-home").is_none() && rt.find("nav-rail").is_none());
    assert!(rt.find("master-dock-pill").is_none());
    assert!(rt.find("toolbar-master").is_none());

    // Collapsing the sidebar via ⌘B reveals the compact Hub orb; re-opening hides it again.
    command(&mut rt, 'b', false);
    assert!(!rt.state.is_thread_list_visible());
    assert!(rt.find("master-dock-pill").is_some());
    command(&mut rt, 'b', false);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.find("master-dock-pill").is_none());

    // Switch to Pull Requests (no sidebar): bottom-left companion pill appears.
    rt.update(|s, tx| {
        s.switch_tab(WorkspaceTab::PullRequests);
        s.apply_pending_layout_effects(tx);
    });
    rt.frame(TICK);
    assert!(rt.find("sidebar-shell").is_none());
    assert!(rt.find("master-dock-pill").is_some());

    // ⌘. opens the companion Master chatbox and hides the pill.
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());
    assert!(rt.find("master-chatbox").is_some());
    assert!(rt.find("master-chatbox-input").is_some());
    assert!(rt.find("master-chatbox-resize-corner").is_some());
    assert!(rt.find("master-chatbox-expand").is_some());
    assert!(rt.find("master-chatbox-popout").is_none());
    assert!(rt.find("master-chatbox-minimize").is_some());
    assert!(rt.find("master-chatbox-context").is_none());
    assert!(rt.find("master-triage-pulse").is_none());
    assert!(rt.find("master-dock-pill").is_none());

    // Chatbox persists across tab switches without shifting the sidebar.
    rt.update(|s, tx| {
        s.switch_tab(WorkspaceTab::Chat);
        s.apply_pending_layout_effects(tx);
    });
    rt.frame(TICK);
    assert!(rt.find("master-chatbox").is_some());
    assert!(rt.find("sidebar-shell").is_some());

    // ⌘. minimizes the companion chatbox cleanly.
    command(&mut rt, '.', false);
    assert!(!rt.state.is_master_chatbox_visible());
    assert!(rt.find("master-chatbox").is_none());
    assert!(rt.find("sidebar-shell").is_some());

    // ⌘0 is unbound; ⌘1 opens Hub (leaving the chatbox closed); Hub starts with its sidebar collapsed.
    command(&mut rt, '0', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    command(&mut rt, '1', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_master_page_active());
    assert!(!rt.state.is_master_chatbox_visible());
    assert!(rt.find("master-home-workspace").is_some());
    assert!(rt.find("master-home-popout").is_none());
    assert!(rt.find("master-home-stage-root").is_some());
    assert!(!rt.state.is_thread_list_visible());
    assert!(
        rt.state
            .palette_items()
            .iter()
            .all(|it| it.id != "cmd-master-popout"),
        "Hub popout command must be removed from Command Palette"
    );
    assert!(rt.duplicate_keys().is_empty());

    // ⌘B on Hub toggles the sidebar in place without leaving Hub.
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_thread_list_visible());
    assert!(rt.find("sidebar-shell").is_some());
    assert!(rt.find("sidebar-hub-home").is_some());
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(!rt.state.is_thread_list_visible());
}

#[test]
fn master_chatbox_resizes_expands_and_preserves_expanded_on_retoggle() {
    let mut rt = sized(AppState::new_with_fixtures(), 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert!(rt.find("master-chatbox").is_some());
    assert!(rt.find("master-bind-current").is_none());

    // Resize wider/taller and verify persisted size + layout update
    rt.update(|s, _| s.resize_master_chatbox(540.0, 620.0));
    rt.frame(TICK);
    assert_eq!(rt.state.persisted.master_chatbox_size, Some((540.0, 620.0)));
    assert_eq!(rt.state.master.chatbox_w.get(), 540.0);
    assert_eq!(rt.state.master.chatbox_h.get(), 620.0);

    // Expand full size, minimize with ⌘., and re-open with ⌘. -> stays expanded!
    rt.update(|s, _| s.toggle_master_expanded());
    rt.frame(TICK);
    assert!(rt.state.is_master_expanded());
    let expanded_w = rt.state.master.chatbox_w.get();
    assert!(expanded_w > 540.0);

    command(&mut rt, '.', false);
    assert!(!rt.state.is_master_chatbox_visible());
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());
    assert!(rt.state.is_master_expanded(), "Retoggling an expanded Master must stay expanded");
    assert_eq!(rt.state.master.chatbox_w.get(), expanded_w);

    // Explicitly toggling Restore returns to the custom resized dimensions
    rt.update(|s, _| s.toggle_master_expanded());
    rt.frame(TICK);
    assert!(!rt.state.is_master_expanded());
    assert_eq!(rt.state.master.chatbox_w.get(), 540.0);

    // Reset returns to default dimensions
    rt.update(|s, _| s.reset_master_chatbox_size());
    rt.frame(TICK);
    assert_eq!(rt.state.persisted.master_chatbox_size, None);
    assert_eq!(rt.state.master.chatbox_w.get(), MASTER_CHATBOX_DEFAULT_W);
    assert_eq!(rt.state.master.chatbox_h.get(), MASTER_CHATBOX_DEFAULT_H);
}

#[test]
fn master_thread_is_hidden_from_sidebar_and_counts_but_searchable_in_palette() {
    let mut state = AppState::new_with_fixtures();
    let mut master = test_thread("t-master", "proj-t3code", "Master");
    master.status = "waiting".to_owned();
    master.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
        request_id: "req-m".to_owned(),
        request_kind: Some("approval".to_owned()),
        created_at: None,
    }));
    state.threads.push(master);

    let waiting_before_bind = state.threads_waiting_on_user();
    assert!(state.thread_visible_in_sidebar("t-master"));

    // Bind as Master -> hidden from sidebar, waiting badge, and triage counts
    state.set_master_thread("t-master".to_owned());
    assert!(!state.thread_visible_in_sidebar("t-master"));
    assert_eq!(state.threads_waiting_on_user(), waiting_before_bind.saturating_sub(1));
    assert!(
        state.lab_active_threads().iter().all(|t| t.id != "t-master"),
        "Master thread must not appear in Lab sidebar"
    );
    let folders = state.sidebar_folders();
    assert!(
        folders.folders.iter().flat_map(|(_, v)| v.iter()).all(|t| t.id != "t-master")
            && folders.other.iter().all(|t| t.id != "t-master"),
        "Master thread must not appear in folder sidebar"
    );

    // Hidden from empty-query Command Palette thread list, still findable when explicitly searched
    state.palette_query = rune::TextEdit::new("");
    let empty_items = state.palette_items();
    assert!(
        !empty_items.iter().any(|it| it.id == "jump-t-master"),
        "Master thread stays out of default palette thread listing"
    );
    state.palette_query = rune::TextEdit::new("Master");
    let searched_items = state.palette_items();
    assert!(
        searched_items.iter().any(|it| it.id == "jump-t-master"),
        "Master thread remains reachable when searched in ⌘K"
    );

    // Unbinding restores historical visibility
    state.start_fresh_master_thread();
    assert!(state.thread_visible_in_sidebar("t-master"));
}

#[test]
fn master_launches_background_thread_with_context_and_reuses_it() {
    let (state, rx) = live();
    let original_selected = state.selected_thread.clone().expect("fixture selected thread");
    let other_id = state
        .threads
        .iter()
        .find(|t| t.id != original_selected && t.is_listed())
        .expect("second fixture thread")
        .id
        .clone();

    let mut rt = mount(state);
    rt.update(|s, tx| {
        s.open_master_chatbox();
        s.attach_thread_to_master(&original_selected);
        s.attach_thread_to_master(&other_id);
        s.master.input = crate::composer_md::new_edit(
            "Pass findings from the first thread to the second thread",
        );
        assert!(s.submit_master_message(tx));
        s.apply_pending_layout_effects(tx);
    });
    settle_frames(&mut rt, 4);

    let master_id = rt
        .state
        .master_thread_id()
        .expect("master thread bound and persisted")
        .to_owned();
    assert_ne!(master_id, original_selected);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(original_selected.as_str()));
    assert!(!rt.state.thread_visible_in_sidebar(&master_id));
    assert!(rt.state.master.attached_threads.is_empty());

    let mut launched_req = None;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::LaunchThread(req) = cmd {
            launched_req = Some(req);
        }
    }
    let req = launched_req.expect("LaunchThread command dispatched");
    assert_eq!(req.thread_id.as_deref(), Some(master_id.as_str()));
    assert_eq!(req.title, "Hub");
    assert!(!req.generate_title);
    assert_eq!(req.context_threads.len(), 2);
    let sent_prompt = req.initial_prompt.as_deref().unwrap_or("");
    assert!(sent_prompt.contains(MASTER_CONTEXT_OPEN));
    assert!(sent_prompt.contains(MASTER_CONTEXT_CLOSE));
    assert_eq!(
        strip_context(sent_prompt),
        "Pass findings from the first thread to the second thread"
    );

    // Completing the background launch must NOT steal selected_thread
    rt.update(|s, _| s.apply_event(ClientEvent::ThreadLaunched(master_id.clone())));
    rt.frame(TICK);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(original_selected.as_str()));

    // Follow-up message goes to the same Master Thread via SendMessage
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("Rank all threads by impact");
        assert!(s.submit_master_message(tx));
    });
    let mut sent_msg = None;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::SendMessage { thread_id, draft, .. } = cmd {
            sent_msg = Some((thread_id, draft));
        }
    }
    let (tid, draft) = sent_msg.expect("SendMessage dispatched to existing Master");
    assert_eq!(tid, master_id);
    assert_eq!(draft.composer, ComposerKind::Master);
    assert_eq!(strip_context(&draft.text), "Rank all threads by impact");
}

#[test]
fn failed_master_delivery_restores_text_and_attached_threads() {
    let mut state = AppState::new_with_fixtures();
    let tid = state.selected_thread.clone().unwrap();
    let mut draft = MessageDraft::text_only(
        ComposerKind::Master,
        format!("Compare both\n\n{MASTER_CONTEXT_OPEN}\nctx\n{MASTER_CONTEXT_CLOSE}"),
    );
    draft.context_threads = vec![("env-1".to_owned(), tid.clone(), "Thread A".to_owned())];
    state.give_back_message("master-1", draft, "offline".to_owned());

    assert_eq!(state.master.input.text, "Compare both");
    assert_eq!(state.master.attached_threads.len(), 1);
    assert_eq!(state.master.attached_threads[0].1, tid);
}

#[test]
fn removing_master_thread_clears_binding_and_scratch_view_label_omits_no_project() {
    let mut state = AppState::new_with_fixtures();
    state.scratch_workspace_root = Some("/tmp/scratch".to_owned());
    state.projects.push(crate::protocol::ProjectShell {
        id: "proj-scratch-test".to_owned(),
        title: "No project".to_owned(),
        workspace_root: "/tmp/scratch".to_owned(),
        ..Default::default()
    });
    state.threads.push(test_thread("t-scratch", "proj-scratch-test", "Linux workstation build"));
    state.selected_thread = Some("t-scratch".to_owned());
    assert_eq!(state.master_viewing_label(), "Linux workstation build");

    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());
    assert_eq!(state.master_thread_id(), Some("t-master"));

    let mut rt = mount(state);
    rt.update(|s, _| s.apply_event(ClientEvent::ThreadRemoved("t-master".to_owned())));
    assert_eq!(rt.state.master_thread_id(), None);
}

#[test]
fn master_at_mention_filters_and_attaches_thread() {
    let mut state = AppState::new_with_fixtures();
    state.threads.push(test_thread("t-mention-target", "proj-t3code", "Latency investigation"));
    let mut rt = mount(state);

    rt.update(|s, tx| {
        s.open_master_chatbox();
        s.master.input = crate::composer_md::new_edit("Check @Latency");
        s.master_input_changed(tx);
        assert!(s.master.mention_open);
        let cands = s.master_mention_candidates();
        assert!(cands.iter().any(|t| t.id == "t-mention-target"));
        s.pick_master_mention("t-mention-target", tx);
    });
    assert!(!rt.state.master.mention_open);
    assert_eq!(rt.state.master.input.text, "Check ");
    assert_eq!(rt.state.master.attached_threads.len(), 1);
    assert_eq!(rt.state.master.attached_threads[0].1, "t-mention-target");
}

#[test]
fn master_at_mention_excludes_hq_threads_and_differentiates_settled_rows() {
    let mut state = AppState::new_with_fixtures();
    state.scratch_workspace_root = Some("/tmp/scratch-mention".to_owned());
    state.projects.push(ProjectShell {
        id: "proj-scratch-mention".to_owned(),
        title: "No project".to_owned(),
        workspace_root: "/tmp/scratch-mention".to_owned(),
        ..ProjectShell::default()
    });
    // Bound Hub thread + prior unbound Master/HQ/Hub scratch threads must never appear in `@` mentions.
    state.threads.push(test_thread("t-hq-bound", "proj-scratch-mention", "Hub"));
    state.threads.push(test_thread("t-old-master", "proj-scratch-mention", "Master"));
    state.threads.push(test_thread("t-old-hq", "proj-scratch-mention", "HQ"));
    state.threads.push(test_thread("t-old-hub", "proj-scratch-mention", "Hub"));
    state.set_master_thread("t-hq-bound".to_owned());

    // Legitimate active + settled repo threads with "Master" in their title MUST appear,
    // with active sorted first and settled differentiated cleanly.
    let mut t_active = test_thread("t-real-active", "proj-t3code", "Master thread as control center");
    t_active.updated_at = "2026-12-29T05:00:00Z".to_owned();
    let mut t_settled = test_thread("t-real-settled", "proj-t3code", "Master Thread orchestration");
    t_settled.updated_at = "2026-12-29T06:00:00Z".to_owned();
    t_settled.settled_at = Some("2026-12-29T06:00:00Z".into());
    state.threads.push(t_active);
    state.threads.push(t_settled);

    let mut rt = sized(state, 1280.0, 800.0);
    rt.update(|s, tx| {
        s.open_master_chatbox();
        s.master.input = crate::composer_md::new_edit("@Master");
        s.master_input_changed(tx);
    });
    settle_frames(&mut rt, 2);

    let ids: Vec<String> = rt
        .state
        .master_mention_candidates()
        .into_iter()
        .map(|t| t.id.clone())
        .collect();
    assert_eq!(ids, vec!["t-real-active".to_owned(), "t-real-settled".to_owned()]);
    assert!(rt.find("master-mention/t-hq-bound").is_none());
    assert!(rt.find("master-mention/t-old-master").is_none());
    assert!(rt.find("master-mention/t-old-hq").is_none());
    assert!(rt.find("master-mention/t-old-hub").is_none());
    assert!(rt.find("master-mention-section-div/settled").is_some());
    assert!(rt.find("master-mention-state/t-real-settled").is_some());
    assert!(rt.find("master-mention-state/t-real-active").is_none());
    assert!(rt.duplicate_keys().is_empty());

    // Searching `@HQ` or `@Hub` must also exclude bound and prior unbound scratch threads.
    for query in ["@HQ", "@Hub"] {
        rt.update(|s, tx| {
            s.master.input = crate::composer_md::new_edit(query);
            s.master_input_changed(tx);
        });
        assert!(
            rt.state
                .master_mention_candidates()
                .iter()
                .all(|t| !matches!(
                    t.id.as_str(),
                    "t-hq-bound" | "t-old-hq" | "t-old-hub" | "t-old-master"
                ))
        );
    }
}

fn real_main_runtime(state: AppState, w: f32, h: f32) -> Runtime<AppState> {
    let mut rt = sized(state, w, h);
    rt.set_window_key(Some("main"));
    settle_frames(&mut rt, 3);
    rt
}

#[test]
fn open_as_main_from_real_main_window_never_closes_app() {
    let (mut state, _rx) = live();
    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());

    let (sx, sy) = rt.find("master-chatbox-switch").expect("switch trigger");
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    settle_frames(&mut rt, 2);

    let (ox, oy) = rt.find("master-switch-open-main").expect("open as main item");
    rt.pointer_down(ox, oy);
    rt.pointer_up(ox, oy);
    settle_frames(&mut rt, 2);

    let before_sel = rt.state.selected_thread.clone();
    assert_eq!(
        rt.take_shell_request(),
        None,
        "Open as main thread from the main window must NEVER close the app"
    );
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_master_page_active());
    assert_eq!(
        rt.state.selected_thread, before_sel,
        "Opening Master Control Center preserves selected_thread for exact Back navigation"
    );
    assert!(!rt.state.master.open);
    assert!(!rt.state.is_master_chatbox_visible());
    assert!(rt.duplicate_keys().is_empty());
}

#[test]
fn escape_in_real_main_dismisses_popovers_and_minimizes_without_stopping_main_run() {
    let (mut state, rx) = live();
    let sel = state.selected_thread.clone().expect("selected");
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == sel) {
        t.status = "running".to_owned();
    }
    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    while rx.try_recv().is_ok() {}

    // 1. Esc closes open mention popover first, leaving chatbox open and focused.
    rt.click("master-mention-trigger");
    settle_frames(&mut rt, 2);
    assert!(rt.state.master.mention_open);
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    settle_frames(&mut rt, 2);
    assert!(!rt.state.master.mention_open);
    assert!(rt.state.is_master_chatbox_visible());

    // 2. Expand Master, then Esc minimizes Master (preserving expanded size!) without stopping main run.
    rt.update(|s, _| s.toggle_master_expanded());
    settle_frames(&mut rt, 2);
    assert!(rt.state.is_master_expanded());
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    settle_frames(&mut rt, 2);
    assert!(!rt.state.is_master_chatbox_visible());
    assert!(!rt.state.esc_stop_armed());
    // Retoggling opens back in expanded mode.
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_expanded());
    let mut stopped = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(
            cmd,
            ClientCommand::InterruptRun { .. } | ClientCommand::ForceStopThread { .. }
        ) {
            stopped = true;
        }
    }
    assert!(!stopped, "Esc in Master must never stop the foreground thread");
}

#[test]
fn blank_clicks_in_chatbox_do_not_pass_through_and_outside_clicks_dismiss_popovers() {
    let (mut state, _rx) = live();
    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());

    // Clicking blank area over the sidebar dock underneath must NOT close the chatbox.
    let (bx, by, bw, bh) = super::harness::rect_of(&rt, "master-chatbox").expect("chatbox rect");
    let before_sel = rt.state.selected_thread.clone();
    // Bottom-right blank padding of the chatbox card (over the sidebar/composer area).
    rt.pointer_down(bx + bw - 20.0, by + bh - 6.0);
    rt.pointer_up(bx + bw - 20.0, by + bh - 6.0);
    settle_frames(&mut rt, 2);
    assert!(
        rt.state.is_master_chatbox_visible(),
        "Click on blank padding inside Master chatbox must not pass through and close it"
    );
    assert_eq!(rt.state.selected_thread, before_sel);

    // Outside click dismisses switch menu and mention popover.
    rt.click("master-chatbox-switch");
    settle_frames(&mut rt, 2);
    assert!(rt.state.master.switch_menu_open);
    rt.click("composer-input");
    settle_frames(&mut rt, 2);
    assert!(!rt.state.master.switch_menu_open);

    rt.click("master-mention-trigger");
    settle_frames(&mut rt, 2);
    assert!(rt.state.master.mention_open);
    rt.click("composer-input");
    settle_frames(&mut rt, 2);
    assert!(!rt.state.master.mention_open);

    // Corner resize grip must NOT overlap the minimize button's top-right edge.
    let (mx, my, mw, mh) =
        super::harness::rect_of(&rt, "master-chatbox-minimize").expect("minimize rect");
    let (gx, gy, gw, gh) =
        super::harness::rect_of(&rt, "master-chatbox-resize-corner").expect("corner grip rect");
    let overlaps = mx < gx + gw && mx + mw > gx && my < gy + gh && my + mh > gy;
    assert!(!overlaps, "Corner resize grip must not overlap the minimize button");
    rt.pointer_down(mx + mw - 1.5, my + 1.5);
    rt.pointer_up(mx + mw - 1.5, my + 1.5);
    settle_frames(&mut rt, 2);
    assert!(!rt.state.is_master_chatbox_visible());
}

#[test]
fn single_active_master_surface_clears_stale_focus_and_prevents_duplicates() {
    let (mut state, _rx) = live();
    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert!(rt.state.master.input.focused);

    // Opening full Hub closes the companion chatbox cleanly so two Master surfaces never coexist.
    command(&mut rt, '1', false);
    settle_frames(&mut rt, 2);
    assert!(rt.state.is_master_page_active());
    assert!(!rt.state.is_master_chatbox_visible());

    // Selecting Master directly in main while chatbox is open closes the chatbox cleanly.
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());
    rt.update(|s, _| s.select_thread("t-master".to_owned()));
    settle_frames(&mut rt, 2);
    assert!(!rt.state.is_master_chatbox_visible());
    assert!(rt.duplicate_keys().is_empty());
}

#[test]
fn failed_first_master_launch_unbinds_ghost_and_retry_relaunches() {
    let (state, rx) = live();
    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);

    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("First orchestration prompt");
        assert!(s.submit_master_message(tx));
    });
    settle_frames(&mut rt, 2);

    let mut first_req = None;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::LaunchThread(req) = cmd {
            first_req = Some(req);
        }
    }
    let req = first_req.expect("initial LaunchThread");
    assert!(req.background, "Master launch must be marked background so foreground sub stays intact");
    let ghost_tid = req.thread_id.expect("optimistic thread id");

    // Server rejects initial LaunchThread -> Master must unbind, remove ghost, and restore prompt.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadLaunchFailed {
            thread_id: Some(ghost_tid.clone()),
            error: "network error".to_owned(),
        });
    });
    settle_frames(&mut rt, 2);
    assert_eq!(rt.state.master_thread_id(), None);
    assert!(rt.state.thread_by_id(&ghost_tid).is_none());
    assert!(!rt.state.draft_threads.contains(&ghost_tid));
    assert_eq!(rt.state.master.input.text, "First orchestration prompt");

    // Retrying must emit a fresh LaunchThread (NOT SendMessage to the dead ghost ID).
    rt.update(|s, tx| assert!(s.submit_master_message(tx)));
    settle_frames(&mut rt, 2);
    let mut saw_launch = false;
    let mut saw_send = false;
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            ClientCommand::LaunchThread(r) => {
                assert!(r.background);
                assert_ne!(r.thread_id.as_deref(), Some(ghost_tid.as_str()));
                saw_launch = true;
            }
            ClientCommand::SendMessage { .. } => saw_send = true,
            _ => {}
        }
    }
    assert!(saw_launch && !saw_send, "Retry after failed first launch must re-launch cleanly");
}

#[test]
fn switching_threads_keeps_master_subscribed() {
    let (mut state, rx) = live();
    state.threads.push(test_thread("t-m", "proj-t3code", "Master"));
    state.set_master_thread("t-m".to_owned());
    let other = state
        .threads
        .iter()
        .find(|t| {
            t.is_listed()
                && t.id != "t-m"
                && state.selected_thread.as_deref() != Some(t.id.as_str())
        })
        .expect("other thread")
        .id
        .clone();

    let mut rt = mount(state);
    while rx.try_recv().is_ok() {}

    rt.update(|s, _| s.switch_tab(WorkspaceTab::Master));
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert!(rt.state.is_master_page_active());
    assert!(rt.state.master.pending_scroll_bottom);

    let mut subbed = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, ClientCommand::SubscribeSideThread { ref thread_id, .. } if thread_id == "t-m") {
            subbed = true;
        }
    }
    assert!(subbed, "Opening Hub must subscribe Master");

    // Switching foreground threads while companion chatbox is open keeps Master subscribed.
    rt.update(|s, _| {
        s.switch_tab(WorkspaceTab::Chat);
        s.open_master_chatbox();
        s.select_thread(other);
    });
    let mut resubbed = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, ClientCommand::SubscribeSideThread { ref thread_id, .. } if thread_id == "t-m") {
            resubbed = true;
        }
    }
    assert!(resubbed, "Selecting another thread while Master chatbox is visible keeps it subscribed");
}

#[test]
fn unscoped_hub_events_only_reach_a_local_home_in_snapshots_and_deltas() {
    let (mut state, _sent) = live();
    state.environment.environment_id = "remote".into();
    state.connection = ConnectionState::Connected {
        base_url: "https://server.example.org".into(),
        ws_live: true,
    };
    state.persisted.primary_master_env_id = Some("remote".into());
    state.push_hub_custom_events(
        vec![
            crate::hub_events::CustomEventInput {
                title: Some("Machine-only alert".into()),
                ..Default::default()
            },
            crate::hub_events::CustomEventInput {
                env_id: Some("remote".into()),
                title: Some("For remote".into()),
                ..Default::default()
            },
        ],
        None,
    );
    for previous in [None, Some(0)] {
        state.master_feed.last_full_snapshot_msg_count = previous;
        let context = state.build_master_context_block(&[]);
        assert!(!context.contains("Machine-only alert"));
        assert!(context.contains("For remote"));
    }
    // A loopback transport to a known remote doesn't make it local.
    state.connection = super::harness::connected_state();
    state.persisted.environment_catalog = vec![
        crate::storage::CatalogEnvironment {
            environment_id: "remote".into(),
            ..Default::default()
        },
        crate::storage::CatalogEnvironment {
            environment_id: "on-device".into(),
            is_local: true,
            ..Default::default()
        },
    ];
    assert!(!state.build_master_context_block(&[]).contains("Machine-only alert"));
    state.persisted.primary_master_env_id = Some("on-device".into());
    for previous in [None, Some(0)] {
        state.master_feed.last_full_snapshot_msg_count = previous;
        let context = state.build_master_context_block(&[]);
        assert!(context.contains("Machine-only alert"));
        assert!(!context.contains("For remote"));
    }
}

#[test]
fn master_context_hides_unlinked_view_details_and_thread_counts() {
    use crate::protocol::{PeerLinkSummary, ProjectShell};

    let (mut state, _sent) = live();
    state.environment.environment_id = "focused".into();
    state.persisted.primary_master_env_id = Some("home".into());
    state.projects.push(ProjectShell {
        id: "private-project".into(),
        title: "Private project".into(),
        ..Default::default()
    });
    state.threads.push(test_thread("private-id", "private-project", "Private thread"));
    state.selected_thread = Some("private-id".into());
    state.active_pr_view = Some(OpenPullRequestView::new(
        "private-project".into(),
        None,
        "acme/private-repo".into(),
        937,
        "https://github.com/acme/private-repo/pull/937".into(),
    ));
    let mut home = OtherServer::new("home".into(), "Home".into());
    let mut hidden = OtherServer::new("hidden".into(), "Hidden".into());
    hidden.threads = vec![test_thread("hidden-id", "hidden-project", "Other work")];
    let mut linked = OtherServer::new("linked".into(), "Linked".into());
    linked.threads = vec![test_thread("linked-id", "linked-project", "Linked work")];
    let link = |id: &str| PeerLinkSummary {
        environment_id: id.to_owned(),
        status: "reachable".into(),
        ..Default::default()
    };
    home.live.peer_links.push(link("linked"));
    state.other_servers.list_mut().extend([home, hidden, linked]);
    for (tab, label) in [
        (WorkspaceTab::Chat, "Threads"),
        (WorkspaceTab::Diff, "Threads"),
        (WorkspaceTab::Files, "Threads"),
        (WorkspaceTab::PullRequests, "Pull requests & issues"),
        (WorkspaceTab::Panel, "Custom panel"),
    ] {
        state.active_tab = tab;
        let context = state.build_master_context_block(&[]);
        assert!(context.contains(&format!("Current view: {label}\n")));
        assert!(context.contains("Other connected servers have 1 additional listed threads."));
        for private in ["Private project", "Private thread", "private-id", "private-repo", "#937"] {
            assert!(!context.contains(private), "leaked {private}");
        }
    }
    let home = state.other_servers.get_mut_pub("home").unwrap();
    home.live.peer_links.push(link("focused"));
    home.live.peer_links.push(link("hidden"));
    state.active_tab = WorkspaceTab::Chat;
    let context = state.build_master_context_block(&[]);
    assert!(context.contains("Current view: Private project / Private thread\n"));
    assert!(context.contains("Other connected servers have 2 additional listed threads."));
    state.active_tab = WorkspaceTab::PullRequests;
    assert!(state.build_master_context_block(&[]).contains("Current view: PR #937 (acme/private-repo)"));
}

#[test]
fn master_event_context_redacts_fields_and_minimizes_links_in_both_modes() {
    use crate::hub_events::CustomEventInput;

    let (mut state, _sent) = live();
    state.push_hub_custom_events(
        vec![
            CustomEventInput {
                title: Some("Build token=title-private".into()),
                source: Some("secret=source-private".into()),
                badge: Some("password=badge-private".into()),
                summary: Some("Bearer summary-private".into()),
                repo: Some("acme/api_key=repo-private".into()),
                key: Some("code=key-private".into()),
                url: Some("https://user-private:pw-private@example.org:8443/jobs/4?sig=query-private#fragment-private".into()),
                ..Default::default()
            },
            CustomEventInput {
                title: Some("Artifact".into()),
                url: Some("https://example.org/api/assets/asset-private".into()),
                ..Default::default()
            },
            CustomEventInput {
                title: Some("Webhook".into()),
                url: Some("https://example.org/webhooks/id-private/value-private".into()),
                ..Default::default()
            },
        ],
        None,
    );
    for previous in [None, Some(0)] {
        state.master_feed.last_full_snapshot_msg_count = previous;
        let context = state.build_master_context_block(&[]);
        assert!(!context.contains("-private"), "{context}");
        for safe in [
            "Build token=[REDACTED]",
            "secret=[REDACTED]",
            "Bearer [REDACTED]",
            "acme/api_key=[REDACTED]",
            r#"url="https://example.org:8443/jobs/4""#,
            r#"url="https://example.org/api/assets/[REDACTED]""#,
            r#"url="https://example.org/webhooks/[REDACTED]""#,
        ] {
            assert!(context.contains(safe), "missing {safe}");
        }
        if previous.is_none() {
            assert!(context.contains("password=[REDACTED]"));
            assert!(context.contains("code=[REDACTED]"));
        }
    }
}

#[test]
fn environment_switching_isolates_master_state_and_hides_remote_masters() {
    let (mut state, rx_a) = live();
    state.environment.environment_id = "env-a".to_owned();
    state.scratch_workspace_root = Some("/tmp/scratch-a".to_owned());

    let (bridge_b, rx_b) = crate::client::ServerBridge::recording();
    let mut b = crate::app::OtherServer::new("env-b".to_owned(), "Server B".to_owned());
    b.projects = vec![crate::protocol::ProjectShell {
        id: "proj-b".to_owned(),
        title: "Project B".to_owned(),
        ..Default::default()
    }];
    let mut b_master = test_thread("b-master", "proj-b", "Master");
    b_master.status = "waiting".to_owned();
    b_master.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
        request_id: "req-b".to_owned(),
        request_kind: Some("approval".to_owned()),
        created_at: None,
    }));
    b.threads = vec![test_thread("b-1", "proj-b", "B work"), b_master];
    b.reach = crate::app::Reach::Live;
    b.bridge = Some(bridge_b);
    state.other_servers.list_mut().push(b);
    state.persisted.master_threads.insert("env-b".to_owned(), "b-master".to_owned());

    // Remote Master must not leak into elsewhere lists, badge counts, or environment summaries.
    let elsewhere = state.threads_elsewhere();
    assert!(elsewhere.active.iter().all(|r| r.thread.id != "b-master"));
    assert_eq!(state.threads_to_look_at_elsewhere(), 0);
    let summary_b = state
        .connected_environment_summaries()
        .into_iter()
        .find(|s| s.environment_id == "env-b")
        .expect("env-b summary");
    assert_eq!(summary_b.thread_count, 1);

    let a_thread = state.threads.iter().find(|t| t.is_listed()).unwrap().id.clone();
    let mut rt = super::harness::mount_sized(state, 1360.0, 860.0);
    rt.set_window_key(Some("main"));
    rt.update(|s, tx| {
        s.open_master_chatbox();
        s.attach_thread_to_master(&a_thread);
        s.master.input = crate::composer_md::new_edit("Secret prompt for A");
        assert!(s.submit_master_message(tx));
        s.master.input = crate::composer_md::new_edit("Draft on A");
        s.attach_thread_to_master(&a_thread);
    });
    assert!(rt.state.is_master_launching());
    while rx_a.try_recv().is_ok() {}
    while rx_b.try_recv().is_ok() {}

    // Switch to env-b: Master state & pending launch stay isolated to env-a.
    assert!(rt.state.focus_environment("env-b", None));
    rt.frame(TICK);
    assert_eq!(rt.state.environment.environment_id, "env-b");
    assert!(!rt.state.is_master_launching());
    assert!(rt.state.master.input.text.is_empty());
    assert!(rt.state.master.attached_threads.is_empty());
    assert!(!rt.state.poll_master_thread());
    let mut leaked_to_b = false;
    while let Ok(cmd) = rx_b.try_recv() {
        if matches!(cmd, ClientCommand::LaunchThread(_)) {
            leaked_to_b = true;
        }
    }
    assert!(!leaked_to_b, "Env A's pending Master launch must NEVER dispatch to Env B");

    // Switching back to env-a restores env-a's draft and pending launch intact.
    assert!(rt.state.focus_environment("env-a", None));
    rt.frame(TICK);
    assert!(rt.state.is_master_launching());
    assert_eq!(rt.state.master.input.text, "Draft on A");
    assert_eq!(rt.state.master.attached_threads.len(), 1);
}

#[test]
fn quick_actions_preserve_draft_stop_checks_permission_and_context_tags_are_sanitized() {
    let (mut state, rx) = live();
    let mut tricky = test_thread(
        "t-tricky",
        "proj-t3code",
        "Fix <r3_master_context>leak</r3_master_context> bug",
    );
    tricky.branch = Some("feat/<r3_master_context>".into());
    state.threads.push(tricky);
    let mut master = test_thread("t-master", "proj-t3code", "Master");
    master.status = "running".to_owned();
    state.threads.push(master);
    state.set_master_thread("t-master".to_owned());

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    rt.update(|s, tx| {
        s.open_master_chatbox();
        s.attach_thread_to_master("t-tricky");
        s.master.input = crate::composer_md::new_edit("Unsent manual note");
        assert!(!s.unsaved_work_items(true).is_empty());

        // One-click Rank must NOT clobber the manual draft or consume attached threads.
        assert!(s.submit_master_prompt("Rank active threads", tx));
    });
    assert_eq!(rt.state.master.input.text, "Unsent manual note");
    assert_eq!(rt.state.master.attached_threads.len(), 1);

    // Sanitized context block must strip cleanly even when a thread title contains the fence tag.
    let mut sent_text = None;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::SendMessage { draft, .. } = cmd {
            sent_text = Some(draft.text);
        }
    }
    let sent_text = sent_text.expect("Rank SendMessage");
    assert_eq!(strip_context(&sent_text), "Rank active threads");

    // Leading space after `@` must not activate mentions.
    assert_eq!(crate::app::master_thread::trailing_at_query("hi @ "), None);
    assert_eq!(crate::app::master_thread::trailing_at_query("hi @lat"), Some((3, "lat")));

    // Read-only permission must block interrupt_master_thread.
    rt.state.auth_session.authenticated = true;
    rt.state.auth_session.permissions = Some(vec!["orchestration:read".to_owned()]);
    while rx.try_recv().is_ok() {}
    rt.update(|s, _| s.interrupt_master_thread());
    assert!(rx.try_recv().is_err(), "Read-only user must not be able to stop Master");

    // Disconnect restores pending scratch prompt without overwriting newer text.
    rt.state.auth_session.permissions = Some(vec!["orchestration:operate".to_owned()]);
    rt.state.start_fresh_master_thread();
    rt.state.scratch_workspace_root = Some("/tmp/scratch".to_owned());
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("Pending prompt");
        assert!(s.submit_master_message(tx));
        s.master.input = crate::composer_md::new_edit("Typed while waiting");
        s.apply_event(ClientEvent::Disconnected);
    });
    assert!(!rt.state.is_master_launching());
    assert!(rt.state.master.input.text.contains("Pending prompt"));
    assert!(rt.state.master.input.text.contains("Typed while waiting"));
}

#[test]
fn master_slash_commands_skills_prs_and_clear_reset_everything() {
    let (mut state, rx) = live();
    // Seed a provider that advertises its own `/clear` slash command + `/review` + a skill so we
    // can prove Master's `/clear` is NEVER shadowed while provider commands & skills still show.
    if let Some(prov) = state.providers.iter_mut().find(|p| p.is_usable()) {
        prov.slash_commands.push(crate::protocol::ServerProviderSlashCommand {
            name: "clear".to_owned(),
            description: Some("Provider clear that must NOT shadow Master /clear".to_owned()),
            input: None,
        });
        prov.slash_commands.push(crate::protocol::ServerProviderSlashCommand {
            name: "review".to_owned(),
            description: Some("Review current changes".to_owned()),
            input: None,
        });
        prov.skills.push(crate::protocol::ServerProviderSkill {
            name: "trio-collab".to_owned(),
            display_name: Some("Trio Collab".to_owned()),
            description: Some("Collaborate across models".to_owned()),
            short_description: Some("Multi-model collab".to_owned()),
            path: "/skills/trio-collab/SKILL.md".to_owned(),
            scope: Some("User".to_owned()),
            enabled: true,
            user_invocable: Some(true),
            user_invocation_only: None,
        });
    }
    state.pull_requests.push(crate::protocol::PullRequestEntry {
        number: 4242,
        title: "Master composer parity".to_owned(),
        url: "https://github.com/acme/r3/pull/4242".to_owned(),
        repository: "acme/r3".to_owned(),
        state: "open".to_owned(),
        ..Default::default()
    });
    state.threads.push(test_thread("t-master", "proj-t3code", "Master"));
    state.set_master_thread("t-master".to_owned());
    state.timelines.insert(
        "t-master".to_owned(),
        vec![crate::protocol::TimelineItem::UserMessage {
            id: "u-old".to_owned(),
            message_id: "u-old".to_owned(),
            text: "Old Master conversation".to_owned(),
            attachments: Vec::new(),
            timestamp: "now".to_owned(),
            automation: None,
        }],
    );

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert!(rt.state.is_master_chatbox_visible());
    // With an existing Master conversation, starters are hidden.
    assert!(rt.find("master-chatbox-starters").is_none());

    // 1. `/` lists `/clear` FIRST (builtin, never shadowed by provider `/clear`), plus `/model`,
    //    `/plan`, `/build`, `/stop`, `/usage`, `/prs`, `/diff`, `/files`, `/terminal`, `/ui`,
    //    provider `/review`, and `/skill:trio-collab`.
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("/");
        s.master_input_changed(tx);
    });
    settle_frames(&mut rt, 2);
    assert!(rt.find("master-command-menu").is_some());
    let (trig, items) = rt.state.master_menu_items().expect("slash menu");
    assert_eq!(trig.kind, crate::app::ComposerTriggerKind::SlashCommand);
    assert_eq!(items[0].label, "/clear");
    assert_eq!(items[0].id, "builtin/clear");
    assert_eq!(
        items.iter().filter(|it| it.label == "/clear").count(),
        1,
        "Provider /clear must not duplicate or shadow Master /clear"
    );
    for expected in [
        "/clear",
        "/model",
        "/ui",
        "/review",
        "/skill:trio-collab",
        "/plan",
        "/build",
        "/stop",
        "/usage",
        "/prs",
        "/diff",
        "/files",
        "/terminal",
    ] {
        assert!(
            items.iter().any(|it| it.label == expected),
            "Missing `{expected}` in Master `/` menu"
        );
    }

    // 2. `$` and `:` skill triggers and `#` PR trigger work in Master.
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("run $trio");
        s.master_input_changed(tx);
        let (tr, skill_items) = s.master_menu_items().expect("$ skill menu");
        assert_eq!(tr.kind, crate::app::ComposerTriggerKind::Skill);
        assert!(skill_items.iter().any(|it| it.label == "$trio-collab"));
        assert!(s.master_menu_accept(0, tx));
        assert_eq!(s.master.input.text, "run $trio-collab ");

        s.master.input = crate::composer_md::new_edit("check :trio");
        s.master_input_changed(tx);
        let (tr2, skill_items2) = s.master_menu_items().expect(": skill menu");
        assert_eq!(tr2.kind, crate::app::ComposerTriggerKind::Skill);
        assert!(skill_items2.iter().any(|it| it.label == "$trio-collab"));

        s.master.input = crate::composer_md::new_edit("review #4242");
        s.master_input_changed(tx);
        let (tr_pr, pr_items) = s.master_menu_items().expect("# PR menu");
        assert_eq!(tr_pr.kind, crate::app::ComposerTriggerKind::PullRequest);
        assert!(pr_items.iter().any(|it| it.label == "#4242"));
        assert!(s.master_menu_accept(0, tx));
        assert!(s.master.input.text.contains("https://github.com/acme/r3/pull/4242"));
    });

    // 3. `/plan` and `/build` switch Master interaction mode.
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("/plan");
        assert!(!s.submit_master_message(tx));
        assert_eq!(s.master_interaction_mode(), "plan");
        s.master.input = crate::composer_md::new_edit("/build");
        assert!(!s.submit_master_message(tx));
        assert_eq!(s.master_interaction_mode(), "default");
    });

    // 4. Typing `/clear` + Enter clears EVERYTHING (thread binding, input, file attachments,
    //    attached threads, popovers) without sending literal `/clear` to the agent, and
    //    immediately brings back `starter_prompts_list`!
    let other_tid = rt
        .state
        .threads
        .iter()
        .find(|t| t.is_listed() && t.id != "t-master")
        .unwrap()
        .id
        .clone();
    while rx.try_recv().is_ok() {}
    rt.update(|s, tx| {
        s.attach_thread_to_master(&other_tid);
        s.attach_pasted_png_to_master(&[0x89, b'P', b'N', b'G', 1, 2, 3, 4]);
        s.master.switch_menu_open = true;
        s.master.input = crate::composer_md::new_edit("/clear");
        assert!(!s.submit_master_message(tx));
    });
    settle_frames(&mut rt, 2);

    assert_eq!(rt.state.master_thread_id(), None);
    assert!(rt.state.master.input.text.is_empty());
    assert!(rt.state.master.attachments.is_empty());
    assert!(rt.state.master.attached_threads.is_empty());
    assert!(!rt.state.master.switch_menu_open);
    assert!(!rt.state.master.mention_open);
    assert!(
        rt.find("master-chatbox-starters").is_some(),
        "Starter prompts must reappear immediately after `/clear`"
    );
    while let Ok(cmd) = rx.try_recv() {
        assert!(
            !matches!(cmd, ClientCommand::SendMessage { .. } | ClientCommand::LaunchThread(_)),
            "`/clear` must never send literal `/clear` to the agent"
        );
    }

    // 5. Selecting `/clear` from the `/` menu while a scratch launch is pending also resets cleanly
    //    without restoring the old pending prompt.
    rt.state.scratch_workspace_root = Some("/tmp/scratch-clear".to_owned());
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("Pending message");
        assert!(s.submit_master_message(tx));
        assert!(s.is_master_launching());
        s.master.input = crate::composer_md::new_edit("/cl");
        s.master_input_changed(tx);
        assert!(s.master_menu_accept(0, tx));
    });
    settle_frames(&mut rt, 2);
    assert!(!rt.state.is_master_launching());
    assert!(rt.state.master.input.text.is_empty());
    assert!(rt.find("master-chatbox-starters").is_some());
}

#[test]
fn master_attachments_prelaunch_model_mode_history_queue_steer_and_dictation() {
    let (state, rx) = live();
    let other_model = state
        .providers
        .iter()
        .filter(|p| p.is_usable())
        .flat_map(|p| {
            p.models
                .iter()
                .map(move |m| crate::protocol::ModelSelection::new(&p.instance_id, &m.slug))
        })
        .nth(1)
        .unwrap_or_else(|| crate::protocol::ModelSelection::new("claude-code", "claude-opus-4-6"));

    let mut rt = real_main_runtime(state, 1360.0, 860.0);
    command(&mut rt, '.', false);
    assert_eq!(rt.state.master_thread_id(), None);

    // 1. Model picker, Plan mode, and Permissions work BEFORE the first message is sent.
    assert!(rt.find("side-chat-model-trigger/__master__").is_some());
    assert!(rt.find("side-chat-plan/__master__").is_some());
    assert!(rt.find("master-attach-btn").is_some());
    rt.update(|s, _| {
        s.toggle_master_model_picker();
        assert!(s.is_master_model_picker_open());
        s.set_thread_model(crate::app::MASTER_MODEL_TARGET, other_model.clone());
        s.set_master_interaction_mode("plan");
        s.set_thread_runtime_mode(crate::app::MASTER_MODEL_TARGET, "auto-accept-edits");
    });
    settle_frames(&mut rt, 2);
    assert!(rt.find("master-model-picker-anchor").is_some());

    // 2. Stage a pasted PNG attachment, complete its upload, and launch Master: LaunchThread
    //    must receive the pre-launch model, Plan interaction mode, runtime mode, and attachment!
    let mut upload_local_id = None;
    rt.update(|s, _| {
        s.attach_pasted_png_to_master(&[0x89, b'P', b'N', b'G', 10, 20, 30, 40]);
        assert_eq!(s.master.attachments.len(), 1);
        assert!(s.has_uploading_master_attachments());
        assert!(!s.can_send_master(), "Cannot send while Master attachment is uploading");
        upload_local_id = Some(s.master.attachments[0].local_id.clone());
    });
    let local_id = upload_local_id.expect("local attachment id");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::AttachmentUploadReady {
            local_id: local_id.clone(),
            attachment_id: "srv-att-1".to_owned(),
        });
    });
    assert!(rt.state.has_ready_master_attachments());
    assert!(rt.state.can_send_master());

    while rx.try_recv().is_ok() {}
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("Plan this architecture");
        assert!(s.submit_master_message(tx));
    });
    settle_frames(&mut rt, 2);
    assert!(rt.state.master.attachments.is_empty());

    let mut launch_req = None;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::LaunchThread(req) = cmd {
            launch_req = Some(req);
        }
    }
    let req = launch_req.expect("LaunchThread for Master");
    assert_eq!(req.model_selection.model, other_model.model);
    assert_eq!(req.interaction_mode, "plan");
    assert_eq!(req.runtime_mode, "auto-accept-edits");
    assert_eq!(req.attachments.len(), 1);
    assert_eq!(req.attachments[0].id, "srv-att-1");

    // 3. Prompt history (`↑`/`↓`) recalls sent prompts and restores in-progress drafts.
    rt.update(|s, _| {
        s.master.input = crate::composer_md::new_edit("Draft in progress");
        s.master.input.set_selection(0, 0);
        assert!(s.master_prompt_history_step(-1));
        assert_eq!(s.master.input.text, "Plan this architecture");
        assert!(s.master_prompt_history_step(1));
        assert_eq!(s.master.input.text, "Draft in progress");
    });

    // 4. When Master is busy, `⌘↩` queues (`dispatch_mode: Some("queue")`) and `⇧⌘↩` steers.
    let master_id = rt.state.master_thread_id().expect("master id").to_owned();
    rt.state.active_run_ids.insert(master_id.clone(), "run-master-1".to_owned());
    while rx.try_recv().is_ok() {}
    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("Follow up in queue");
        assert!(s.queue_master_message(tx));
    });
    assert_eq!(rt.state.master_queued_runs().len(), 1);
    let mut saw_queue_send = false;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::SendMessage {
            ref thread_id,
            ref dispatch_mode,
            ..
        } = cmd
            && thread_id == &master_id
            && dispatch_mode.as_deref() == Some("queue")
        {
            saw_queue_send = true;
        }
    }
    assert!(saw_queue_send, "Queueing in Master must dispatch with dispatch_mode=queue");

    assert!(rt.state.steer_first_master_queued_run());
    assert!(rt.state.master_queued_runs().is_empty());
    let mut saw_steer = false;
    while let Ok(cmd) = rx.try_recv() {
        if let ClientCommand::ChangeQueue { ref thread_id, ref change } = cmd
            && thread_id == &master_id
            && matches!(
                change.as_ref(),
                crate::client::QueueChange::Steer { target_run_id, .. } if target_run_id == "run-master-1"
            )
        {
            saw_steer = true;
        }
    }
    assert!(saw_steer, "Steer shortcut must emit QueueChange::Steer for Master's active run");

    // 5. Failed Master send restores attachments alongside text.
    rt.update(|s, _| {
        let failed_draft = crate::client::MessageDraft {
            composer: crate::client::ComposerKind::Master,
            text: "Lost prompt".to_owned(),
            attachments: vec![crate::protocol::ChatAttachmentSummary {
                id: "srv-att-1".to_owned(),
                kind: "image".to_owned(),
                name: "screenshot-1.png".to_owned(),
                mime_type: "image/png".to_owned(),
                size_bytes: 8,
            }],
            context_threads: Vec::new(),
            fresh_context: false,
        };
        s.apply_event(ClientEvent::MessageDispatchFailed {
            thread_id: master_id.clone(),
            message_id: "m-fail".to_owned(),
            draft: Box::new(failed_draft),
            error: "server busy".to_owned(),
        });
    });
    assert!(rt.state.master.input.text.contains("Lost prompt"));
    assert_eq!(rt.state.master.attachments.len(), 1);
    assert_eq!(rt.state.master.attachments[0].local_id, "srv-att-1");

    // 6. Voice dictation routes to `SpeechDestination::MasterComposer` even across thread switches.
    rt.update(|s, _| {
        s.master.input = crate::composer_md::new_edit("");
        s.begin_dictation_for(99, Some(crate::app::SpeechDestination::MasterComposer));
        assert!(s.dictating_master());
    });
    let another_tid = rt
        .state
        .threads
        .iter()
        .find(|t| t.is_listed() && t.id != master_id && rt.state.selected_thread.as_deref() != Some(t.id.as_str()))
        .unwrap()
        .id
        .clone();
    rt.state.select_thread(another_tid);
    assert!(rt.state.dictating_master());
    rt.state.apply_speech_transcript("check latency across threads");
    assert_eq!(rt.state.master.input.text, "check latency across threads");
    rt.state.clear_master_thread();
    assert!(!rt.state.dictating_master());
    assert!(rt.duplicate_keys().is_empty());
}

fn hub_page() -> (Runtime<AppState>, std::sync::mpsc::Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.switch_tab(WorkspaceTab::Master);
    let rt = sized(state, 1000.0, 860.0);
    sent.try_iter().for_each(drop);
    (rt, sent)
}

fn write_to_hub(rt: &mut Runtime<AppState>, words: &str) {
    rt.update(|s, _| {
        s.master.input = crate::composer_md::new_edit(words);
        s.master.input.focused = true;
    });
    settle_frames(rt, 4);
}

fn starts_a_run(sent: &std::sync::mpsc::Receiver<ClientCommand>) -> bool {
    sent.try_iter().any(|c| {
        matches!(c, ClientCommand::SendMessage { .. } | ClientCommand::LaunchThread(_))
    })
}

#[test]
fn the_composer_is_below_the_stream_and_says_who_gets_the_message() {
    let (mut rt, _sent) = hub_page();
    rt.update(|s, _| {
        s.push_hub_custom_events(
            vec![crate::hub_events::CustomEventInput {
                title: Some("Backup is done".to_owned()),
                level: crate::hub_events::CustomEventLevel::Receipt,
                ..Default::default()
            }],
            None,
        );
    });
    settle_frames(&mut rt, 4);
    let y = |rt: &Runtime<AppState>, key: &str| rect_of(rt, key).unwrap_or_else(|| panic!("{key}")).1;
    assert!(y(&rt, "hub-band-anchor") <= y(&rt, "hub-from"));
    assert!(y(&rt, "hub-from") < y(&rt, "hub-scroll"));
    assert!(y(&rt, "hub-scroll") < y(&rt, "master-home-composer-wrap"));
    assert!(rect_of(&rt, "master-receipt-toggle/tail").is_some());

    let label = |rt: &Runtime<AppState>, words: &str| {
        let [x, y, w, h] = info(rt, "hub-to").rect;
        rt.elements().iter().any(|e| {
            e.text.as_deref() == Some(words)
                && e.rect[0] >= x
                && e.rect[0] <= x + w
                && e.rect[1] >= y - 1.0
                && e.rect[1] <= y + h
        })
    };
    assert!(label(&rt, "To Hub"));
    write_to_hub(&mut rt, "/ui make the rows taller");
    assert!(label(&rt, "Changes r3"));
    write_to_hub(&mut rt, "/hub Tell Sam");
    assert!(label(&rt, "r3 hub"));
    // A word that only starts like it is for Hub.
    write_to_hub(&mut rt, "/hubris");
    assert!(label(&rt, "To Hub"));
}

#[test]
fn a_typed_hub_event_lands_in_the_stream_without_an_agent() {
    let (mut rt, sent) = hub_page();
    let sources = rt.state.hub_sources();
    write_to_hub(&mut rt, "/hub Staging is frozen until Monday");
    rt.key(rune::KeyEvent::from(Key::Enter));
    settle_frames(&mut rt, 20);

    let ev = rt.state.master_feed.custom_events.last().expect("the event").clone();
    assert_eq!(ev.title, "Staging is frozen until Monday");
    assert_eq!(ev.level, crate::hub_events::CustomEventLevel::Unread);
    assert!(shows(&rt, &format!("master-custom-row/{}", ev.id)));
    assert!(rt.state.master.input.text.is_empty() && rt.state.master.input.focused);
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Added to Hub"));
    assert!(!starts_a_run(&sent), "no agent hears of it");
    assert_eq!(rt.state.hub_sources().len(), sources.len() + 1);

    // Without a title there is nothing to add, and what was written stays.
    let count = rt.state.master_feed.custom_events.len();
    write_to_hub(&mut rt, "/hub ");
    rt.key(rune::KeyEvent::from(Key::Enter));
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.master_feed.custom_events.len(), count);
    assert_eq!(rt.state.master.input.text.trim(), "/hub");

    // The user's own rule for these is stronger.
    rt.update(|s, _| s.set_hub_source_route(&ev.source, Some(crate::hub_events::HubRoute::Off)));
    write_to_hub(&mut rt, "/hub Not this one");
    rt.key(rune::KeyEvent::from(Key::Enter));
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.master_feed.custom_events.len(), count);
    assert!(rt.state.notice_banner.as_deref().is_some_and(|b| b.starts_with("Not added")));
}

#[test]
fn a_message_can_go_to_a_new_thread_in_a_project() {
    let (mut rt, sent) = hub_page();
    let project = rt
        .state
        .projects
        .iter()
        .find(|p| p.archived_at.is_none() && !rt.state.is_project_scratch(p))
        .unwrap()
        .clone();
    write_to_hub(&mut rt, "Fix the flaky login test");
    click(&mut rt, "hub-to");
    assert!(shows(&rt, "hub-to-menu") && shows(&rt, "hub-to-item/hub"));
    let menu = info(&rt, "hub-to-menu").rect;
    let trigger = info(&rt, "hub-to").rect;
    assert!(
        menu[1] + menu[3] <= trigger[1] + 2.0,
        "recipient menu must open above the bottom composer trigger: menu={menu:?}, trigger={trigger:?}"
    );

    // Escape closes the menu only.
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "hub-to-menu"));
    assert_eq!(rt.state.master.input.text, "Fix the flaky login test");

    click(&mut rt, "hub-to");
    click(&mut rt, &format!("hub-to-item/project/{}", project.id));
    let MasterComposerMode::NewWork(draft) = &rt.state.master_feed.composer_mode else {
        panic!("the new work composer is open");
    };
    assert_eq!(draft.project_id.as_deref(), Some(project.id.as_str()));
    assert_eq!(rt.state.master_feed.new_work.input.text, "Fix the flaky login test");
    assert!(rt.state.master.input.text.is_empty());
    assert!(!starts_a_run(&sent), "nothing is sent yet");
    assert!(rt.duplicate_keys().is_empty());

    // Back to Hub drops the command that named someone else.
    rt.update(|s, _| s.reset_master_composer_mode());
    write_to_hub(&mut rt, "/hub what is everyone doing?");
    click(&mut rt, "hub-to");
    click(&mut rt, "hub-to-item/hub");
    assert_eq!(rt.state.master.input.text, "what is everyone doing?");
    assert_eq!(rt.state.hub_recipient(), crate::app::HubRecipient::Hub);
}

#[test]
fn ask_hub_redacts_minimizes_hooks_url_and_excludes_unlinked_events() {
    let (mut rt, _sent) = hub_page();
    rt.update(|s, _| {
        s.environment.environment_id = "env-home".to_owned();
        s.persisted.primary_master_env_id = Some("env-home".to_owned());
        s.push_hub_custom_events(
            vec![
                crate::hub_events::CustomEventInput {
                    source: Some("ci".to_owned()),
                    title: Some("Deploy token=secret-abc".to_owned()),
                    url: Some(
                        "https://user:pass@hooks.slack.com/services/T000/B000/superSecretHook?sig=9"
                            .to_owned(),
                    ),
                    env_id: Some("env-home".to_owned()),
                    ..Default::default()
                },
                crate::hub_events::CustomEventInput {
                    source: Some("ci".to_owned()),
                    title: Some("UNLINKED-SECRET-TITLE".to_owned()),
                    url: Some("https://ci.example.org/private?sig=leak".to_owned()),
                    env_id: Some("env-unlinked".to_owned()),
                    ..Default::default()
                },
            ],
            None,
        );
    });
    let home_ev_id = rt.state.master_feed.custom_events[0].id.clone();
    let unlinked_ev_id = rt.state.master_feed.custom_events[1].id.clone();

    rt.update(|s, tx| s.ask_master_about_custom_hub_event(&home_ev_id, tx));
    let home_prefill = rt.state.master.input.text.clone();
    assert!(home_prefill.contains("token=[REDACTED]"), "{home_prefill}");
    assert!(home_prefill.contains("https://hooks.slack.com"), "{home_prefill}");
    assert!(!home_prefill.contains("secret-abc"), "{home_prefill}");
    assert!(!home_prefill.contains("superSecretHook"), "{home_prefill}");
    assert!(!home_prefill.contains("user:pass"), "{home_prefill}");
    assert!(!home_prefill.contains("sig=9"), "{home_prefill}");

    rt.update(|s, tx| {
        s.master.input = crate::composer_md::new_edit("");
        s.ask_master_about_custom_hub_event(&unlinked_ev_id, tx);
    });
    let unlinked_prefill = rt.state.master.input.text.clone();
    assert!(!unlinked_prefill.contains("UNLINKED-SECRET-TITLE"), "{unlinked_prefill}");
    assert!(!unlinked_prefill.contains("ci.example.org"), "{unlinked_prefill}");
}

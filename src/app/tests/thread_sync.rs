#![forbid(unsafe_code)]

//! Settling, snoozing, archiving and reading threads reaches the server, also after r3 was offline.

use std::sync::mpsc::Receiver;

use serde_json::json;

use super::harness::{self, commands, forget};
use super::*;
use crate::client::ClientCommand;
use crate::protocol::{ShellSnapshot, ThreadChange, ThreadShell};

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";
const DONE_AT: &str = "2026-12-20T10:00:00.500Z";

/// Two idle threads the server knows, with A open.
fn state() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.environment.capabilities.thread_visited_tracking = Some(true);
    for thread in &mut state.threads {
        thread.last_visited_at = Some("2026-12-24T00:00:00Z".into());
        if thread.id == B || thread.id == A {
            thread.status = "completed".to_owned();
            thread.activity_run_status = None;
            thread.pending_runtime_request = None;
            thread.pending_background_tasks.clear();
            thread.last_error = None;
            thread.latest_run_id = Some("run-1".into());
            thread.latest_run_completed_at = Some(DONE_AT.into());
            thread.settled_at = None;
            thread.settled_override = None;
            thread.snoozed_until = None;
        }
    }
    state.select_thread(A.to_owned());
    // The server heard about that.
    for (id, _) in told(&sent) {
        finish(&mut state, &id, Ok(()));
    }
    (state, sent)
}

/// The changes sent to the server: their command and what they do.
fn told(sent: &Receiver<ClientCommand>) -> Vec<(String, ThreadChange)> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::ChangeThread { command_id, change, .. } => Some((command_id, change)),
            _ => None,
        })
        .collect()
}

fn finish(state: &mut AppState, command_id: &str, result: Result<(), String>) {
    let command_id = command_id.to_owned();
    state.apply_event(ClientEvent::ThreadChangeFinished { command_id, result });
}

fn row<'a>(state: &'a AppState, id: &str) -> &'a ThreadShell {
    state.thread_by_id(id).expect("a thread")
}

fn snapshot(state: &AppState) -> ShellSnapshot {
    ShellSnapshot {
        projects: state.projects.to_vec(),
        threads: state.threads.to_vec(),
        ..Default::default()
    }
}

fn queue(state: &AppState) -> usize {
    state.persisted.queued_thread_changes.len()
}

fn patch(state: &mut AppState, id: &str, patch: serde_json::Value) {
    state.apply_event(ClientEvent::ThreadPatched { thread_id: id.to_owned(), patch });
}

#[test]
fn a_connected_server_hears_at_once() {
    let (mut state, sent) = state();
    state.set_thread_settled(B, true);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::Settle);
    assert_eq!(queue(&state), 1, "until it confirms");
    finish(&mut state, &changes[0].0, Ok(()));
    assert_eq!(queue(&state), 0);
    assert!(row(&state, B).is_settled());

    // A refusal is said, and the list is asked for again, as it shows what didn't happen.
    state.unsnooze_thread(B);
    let changes = told(&sent);
    finish(&mut state, &changes[0].0, Err("It is running.".to_owned()));
    let said = state.error_banner.clone().unwrap_or_default();
    assert!(said.contains("couldn’t be woken: It is running."), "{said}");
    assert!(commands(&sent).iter().any(|c| matches!(c, ClientCommand::RefreshShell)));
}

#[test]
fn what_is_done_offline_reaches_the_server_later() {
    let (mut state, sent) = state();
    let server = snapshot(&state);
    state.apply_event(ClientEvent::WsStatus(false));
    state.set_thread_settled(B, true);
    assert!(row(&state, B).is_settled());
    assert!(told(&sent).is_empty());
    assert_eq!(queue(&state), 1);

    // Connected again, it waits for what it missed.
    state.apply_event(ClientEvent::WsStatus(true));
    assert!(told(&sent).is_empty());
    state.apply_event(ClientEvent::ShellSynchronized);
    let changes = told(&sent);
    assert_eq!(changes.iter().map(|(_, c)| c).collect::<Vec<_>>(), [&ThreadChange::Settle]);

    // The connection drops before the answer: the same command goes out again.
    state.apply_event(ClientEvent::WsStatus(false));
    state.apply_event(ClientEvent::WsStatus(true));
    state.apply_event(ClientEvent::ShellLoaded(server));
    assert!(row(&state, B).is_settled(), "also in a list from before it");
    assert_eq!(told(&sent), changes);
    finish(&mut state, &changes[0].0, Ok(()));
    assert_eq!(queue(&state), 0);
    state.apply_event(ClientEvent::ShellSynchronized);
    assert!(told(&sent).is_empty());
}

#[test]
fn archiving_offline_works_both_ways() {
    let (mut state, sent) = state();
    let server = snapshot(&state);
    state.apply_event(ClientEvent::WsStatus(false));
    state.toggle_archive_thread_by_id(B);
    assert!(state.archived_threads.iter().any(|t| t.id == B));
    assert!(state.threads.iter().all(|t| t.id != B));

    state.apply_event(ClientEvent::WsStatus(true));
    state.apply_event(ClientEvent::ShellLoaded(server.clone()));
    assert_eq!(told(&sent)[0].1, ThreadChange::Archive);
    assert_eq!(state.all_threads_iter().filter(|t| t.id == B).count(), 1, "in one list");
    assert!(row(&state, B).is_archived());
    state.persisted.queued_thread_changes.clear();

    // The list a server sends has no archived threads, which must not lose a restored one.
    state.apply_event(ClientEvent::WsStatus(false));
    state.toggle_archive_thread_by_id(B);
    assert!(!row(&state, B).is_archived());
    let mut without = server;
    without.threads.retain(|t| t.id != B);
    state.apply_event(ClientEvent::WsStatus(true));
    state.apply_event(ClientEvent::ShellLoaded(without));
    assert_eq!(told(&sent)[0].1, ThreadChange::Restore);
}

#[test]
fn a_thread_that_moved_on_is_left_as_it_is() {
    let (mut state, sent) = state();
    state.apply_event(ClientEvent::WsStatus(false));
    state.set_thread_settled(B, true);
    state.apply_event(ClientEvent::WsStatus(true));
    patch(&mut state, B, json!({ "latestRunId": "run-2", "itemCount": 99 }));
    state.apply_event(ClientEvent::ShellSynchronized);
    assert!(told(&sent).is_empty());
    assert_eq!(queue(&state), 0);
    assert!(!row(&state, B).is_settled(), "there is something new in it");
    let said = state.notice_banner.clone().unwrap_or_default();
    assert!(said.contains("changed while you were offline"), "{said}");

    // Settled elsewhere too: nothing to do, and nothing to say.
    state.clear_notice_banner();
    state.apply_event(ClientEvent::WsStatus(false));
    state.set_thread_settled(B, true);
    state.clear_notice_banner();
    state.apply_event(ClientEvent::WsStatus(true));
    patch(&mut state, B, json!({ "settledOverride": "settled", "settledAt": "2026-12-24T09:00:00Z" }));
    state.apply_event(ClientEvent::ShellSynchronized);
    assert!(told(&sent).is_empty() && queue(&state) == 0);
    assert!(row(&state, B).is_settled());
    assert_eq!(state.notice_banner, None);
}

#[test]
fn a_change_of_mind_offline_leaves_nothing_to_send() {
    let (mut state, sent) = state();
    state.apply_event(ClientEvent::WsStatus(false));
    state.snooze_thread_preset(B, "1h");
    assert_eq!(queue(&state), 1);
    state.unsnooze_thread(B);
    assert_eq!(queue(&state), 0);

    // A snooze that would have ended by now is over.
    state.snooze_thread(B, "2020-01-01T00:00:00Z".to_owned(), "long ago");
    state.apply_event(ClientEvent::WsStatus(true));
    state.apply_event(ClientEvent::ShellSynchronized);
    assert!(told(&sent).is_empty() && queue(&state) == 0);
    assert!(!row(&state, B).is_snoozed());
}

#[test]
fn changes_wait_through_a_restart_without_a_network() {
    let (mut state, sent) = state();
    let server = snapshot(&state);
    state.apply_event(ClientEvent::ConnectionOffline {
        label: "Mac".to_owned(),
        detail: "No network".to_owned(),
    });
    assert!(state.can_settle_thread(row(&state, B)), "threads can still be put away");
    state.set_thread_settled(B, true);
    assert_eq!(queue(&state), 1);

    let saved = serde_json::to_string(&state.persisted).unwrap();
    let (mut next, next_sent) = harness::live();
    next.persisted = serde_json::from_str(&saved).unwrap();
    next.apply_event(ClientEvent::WsStatus(true));
    next.apply_event(ClientEvent::ShellLoaded(server));
    assert_eq!(told(&next_sent)[0].1, ThreadChange::Settle);
    assert!(row(&next, B).is_settled());
    drop(sent);

    // One change from a newer r3 doesn't cost everything else that is saved.
    let mut newer: serde_json::Value = serde_json::from_str(&saved).unwrap();
    newer["queued_thread_changes"][0]["change"] = json!({ "kind": "teleport" });
    let read: crate::storage::PersistedState = serde_json::from_value(newer).unwrap();
    assert!(read.queued_thread_changes.is_empty());
    assert_eq!(read.saved_environments.len(), state.persisted.saved_environments.len());
}

#[test]
fn an_older_server_gets_queued_changes_after_a_while() {
    let (mut state, sent) = state();
    state.apply_event(ClientEvent::WsStatus(false));
    state.set_thread_settled(B, true);
    state.apply_event(ClientEvent::WsStatus(true));
    let mut rt = harness::runtime(state);
    rt.update(|s, tx| {
        s.poll_thread_changes(tx);
    });
    assert!(told(&sent).is_empty());
    rt.update(|s, tx| {
        s.thread_changes.pretend_waited();
        assert!(s.poll_thread_changes(tx));
    });
    assert_eq!(told(&sent).len(), 1);
}

#[test]
fn reading_a_thread_is_shared_with_other_devices() {
    let (mut state, sent) = state();
    patch(&mut state, B, json!({ "lastVisitedAt": "2026-12-20T10:00:00Z" }));
    assert!(state.has_unseen_completion(row(&state, B)), "half a second later it was done");
    assert!(state.thread_completed_unseen.contains(B));

    // Read on another device.
    patch(&mut state, B, json!({ "lastVisitedAt": "2026-12-21T00:00:00.000Z" }));
    assert!(!state.has_unseen_completion(row(&state, B)));
    assert!(!state.thread_completed_unseen.contains(B));

    // Marked unread here.
    state.mark_thread_unread(B);
    let changes = told(&sent);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(state.has_unseen_completion(row(&state, B)));
    finish(&mut state, &changes[0].0, Ok(()));
    patch(&mut state, B, json!({ "lastVisitedAt": "2026-12-20T10:00:00.499Z" }));
    assert!(state.has_unseen_completion(row(&state, B)));

    // And opened again.
    state.select_thread(B.to_owned());
    let changes = told(&sent);
    assert!(matches!(changes[0].1, ThreadChange::Visit { opened: true, .. }), "{changes:?}");
    assert!(!state.has_unseen_completion(row(&state, B)));
}

#[test]
fn a_run_counts_as_seen_only_in_front_of_the_user() {
    let run = |state: &mut AppState, n: u32| {
        patch(state, A, json!({
            "status": "running", "activeRunId": format!("run-{n}"), "latestRunId": format!("run-{n}"),
            "latestRunCompletedAt": null,
        }));
        patch(state, A, json!({
            "status": "completed", "activeRunId": null,
            "latestRunCompletedAt": format!("2027-01-0{n}T00:00:00Z"),
        }));
    };
    let (mut state, sent) = state();
    run(&mut state, 2);
    let changes = told(&sent);
    assert!(matches!(&changes[0].1, ThreadChange::Visit { opened: false, .. }), "{changes:?}");
    finish(&mut state, &changes[0].0, Ok(()));

    state.handle_window_focus(false);
    run(&mut state, 3);
    assert!(told(&sent).is_empty(), "another device would show it as read");
    assert_eq!(state.dock_badge_count(), 1 + dock_badge_of_others(&state));
    state.handle_window_focus(true);
    assert_eq!(told(&sent).len(), 1);
    assert!(!state.has_unseen_completion(row(&state, A)));

    // A scheduled check with nothing to say, and a run the user stopped, are not news.
    for quiet in [json!({ "latestRunQuiet": true }), json!({ "status": "interrupted" })] {
        let (mut state, _sent) = self::state();
        patch(&mut state, B, json!({ "status": "running", "activeRunId": "run-9" }));
        let mut done = json!({
            "status": "completed", "activeRunId": null,
            "latestRunCompletedAt": "2027-01-01T00:00:00Z",
        });
        done.as_object_mut().unwrap().extend(quiet.as_object().unwrap().clone());
        patch(&mut state, B, done);
        assert!(!state.has_unseen_completion(row(&state, B)), "{quiet}");
    }
}

fn dock_badge_of_others(state: &AppState) -> u32 {
    let mut others = state.dock_badge_count();
    if state.has_unseen_completion(row(state, A)) {
        others -= 1;
    }
    others
}

#[test]
fn an_older_server_leaves_reading_to_r3() {
    let (mut state, sent) = state();
    state.environment.capabilities.thread_visited_tracking = None;
    state.persisted.thread_last_visited_at.insert(B.to_owned(), "2026-12-20T10:00:00Z".to_owned());
    assert!(state.has_unseen_completion(row(&state, B)));
    state.select_thread(B.to_owned());
    assert!(told(&sent).is_empty());
    assert!(state.persisted.thread_last_visited_at.contains_key(B));

    // Once the server can, it is told what r3 knew.
    let mut server = snapshot(&state);
    for thread in &mut server.threads {
        thread.last_visited_at = None;
    }
    state.environment.capabilities.thread_visited_tracking = Some(true);
    state.apply_event(ClientEvent::ShellLoaded(server));
    let changes = told(&sent);
    assert!(changes.iter().all(|(_, c)| matches!(c, ThreadChange::Visit { opened: false, .. })));
    assert!(!changes.is_empty());
    assert!(state.persisted.thread_last_visited_at.is_empty());
    forget(&sent);
}

#[test]
fn mark_unread_shortcut_toggles_read_state_and_respects_guards() {
    let (state, sent) = state();
    let mut rt = harness::runtime(state);
    rt.update(|_, tx| tx.focus("composer-input", false));
    harness::settle(&mut rt);
    forget(&sent);

    // ⇧⌘U works while the composer is focused, marks the active thread unread, and ignores repeat.
    let shortcut = harness::key_ev(rune::Key::Command('u'), true, true, false);
    rt.repeat_key(shortcut.clone());
    harness::settle(&mut rt);
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)), "repeat must not toggle");
    assert!(told(&sent).is_empty());

    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(rt.state.has_unseen_completion(row(&rt.state, A)));
    assert!(rt.state.is_thread_unread(row(&rt.state, A)));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Marked thread unread"));
    finish(&mut rt.state, &changes[0].0, Ok(()));

    // Command Palette reflects the flipped state with the ⇧⌘U shortcut badge.
    let item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| it.id == "cmd-mark-unread")
        .expect("palette command while unread");
    assert_eq!(item.title, "Mark thread read");
    assert_eq!(item.shortcut, Some("⇧⌘U"));

    // Sidebar context menu offers "Mark read" with the active shortcut hint.
    rt.update(|s, _| s.sidebar.set_open(true));
    harness::settle(&mut rt);
    harness::right_click(&mut rt, &format!("thread/{A}"));
    let menu = rt.popup_menu().expect("thread context menu");
    let mark_item = menu
        .entries()
        .iter()
        .find_map(|e| match e {
            rune::PopupEntry::Item(it) if it.id() == "mark-unread" => Some(it),
            _ => None,
        })
        .expect("mark-unread menu entry");
    assert_eq!(mark_item.title, "Mark read");
    assert_eq!(mark_item.key_equivalent, "mod+shift+u".parse().ok());
    harness::dismiss_popup(&mut rt);

    // Pressing ⇧⌘U again toggles it back to read.
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0].1, ThreadChange::Visit { opened: false, .. }));
    assert!(!rt.state.has_unseen_completion(row(&rt.state, A)));
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Marked thread read"));
    finish(&mut rt.state, &changes[0].0, Ok(()));

    let item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| it.id == "cmd-mark-unread")
        .expect("palette command while read");
    assert_eq!(item.title, "Mark thread unread");
    assert_eq!(item.shortcut, Some("⇧⌘U"));

    // Plain ⌘U still switches to Usage, and ⇧⌘U on Usage does not alter the hidden thread.
    harness::command(&mut rt, 'u', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Usage);
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    assert!(told(&sent).is_empty());

    // Return to Chat: blocking modal and read-only scope both block ⇧⌘U.
    harness::command(&mut rt, 'u', false);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    rt.update(|s, _| s.open_modal(ActiveModal::Settings));
    harness::settle(&mut rt);
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    rt.update(|s, _| s.close_modals());
    harness::settle(&mut rt);

    rt.update(|s, _| {
        s.auth_session.authenticated = true;
        s.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
        s.auth_session.permissions = None;
    });
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    assert!(
        rt.state.palette_items().iter().all(|it| it.id != "cmd-mark-unread"),
        "read-only client cannot mark unread on a visit-tracking server"
    );

    // A busy or quiet thread cannot be marked unread either.
    rt.update(|s, _| {
        s.auth_session.authenticated = false;
        s.thread_by_id_mut(A).unwrap().latest_run_quiet = Some(true);
    });
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    assert!(rt.state.palette_items().iter().all(|it| it.id != "cmd-mark-unread"));

    // Popout window also supports ⇧⌘U for its own thread.
    let (mut pop_state, pop_sent) = self::state();
    pop_state.select_thread(B.to_owned());
    forget(&pop_sent);
    let mut pop = rune::Runtime::new(
        pop_state,
        crate::ui::popout::popout_thread_view,
        (760.0, 680.0),
        rune::Env::new(true, 1.0),
    );
    pop.on_key = Some(crate::ui::popout::handle_popout_key);
    pop.set_window_key(Some(&crate::ui::popout::popout_window_key(A)));
    pop.frame(0.0);
    pop.key(shortcut.clone());
    pop.frame(harness::TICK);
    assert!(pop.state.is_thread_unread(row(&pop.state, A)));
    assert!(!pop.state.is_thread_unread(row(&pop.state, B)));
    let pop_changes = told(&pop_sent);
    assert_eq!(pop_changes.len(), 1);
    assert_eq!(pop_changes[0].1, ThreadChange::MarkUnread);
    pop.click(&format!("popout-input/{A}"));
    pop.frame(harness::TICK);
    pop.key(shortcut);
    pop.frame(harness::TICK);
    assert!(!pop.state.is_thread_unread(row(&pop.state, A)));
}

#[test]
fn side_chat_can_be_marked_unread_via_context_menus_and_shortcut() {
    const SIDE: &str = "thr-side-chat-unread";
    let (mut state, sent) = state();
    let mut side = row(&state, A).clone();
    side.id = SIDE.to_owned();
    side.title = "Split PR 3796".to_owned();
    side.status = "completed".to_owned();
    side.latest_run_id = Some("run-side-1".into());
    side.latest_run_completed_at = Some(DONE_AT.into());
    side.last_visited_at = Some("2026-12-24T00:00:00Z".into());
    side.lineage = Some(Box::new(crate::protocol::ThreadLineage {
        parent_thread_id: Some(A.to_owned()),
        root_thread_id: Some(A.to_owned()),
        side_chat: Some(true),
        ..Default::default()
    }));
    state.threads.push(side);
    state.collapsed_side_chat_parents.remove(A);
    state.sidebar.set_open(true);

    let mut rt = harness::runtime(state);
    harness::settle(&mut rt);
    forget(&sent);

    let side_row_key = format!("sidebar-side-chat/{SIDE}");
    assert!(rt.find(&side_row_key).is_some(), "nested side chat row should render");
    assert!(!rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)));

    // 1. Right-clicking the sidebar side chat row opens its menu and marks it unread.
    harness::right_click(&mut rt, &side_row_key);
    let menu = rt.popup_menu().expect("sidebar side chat context menu");
    let mark_item = menu
        .entries()
        .iter()
        .find_map(|e| match e {
            rune::PopupEntry::Item(it) if it.id() == "mark-unread" => Some(it),
            _ => None,
        })
        .expect("mark-unread menu entry on side chat");
    assert_eq!(mark_item.title, "Mark unread");
    harness::pick_popup(&mut rt, "mark-unread");

    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)));
    assert!(rt.state.is_thread_unread(row(&rt.state, SIDE)));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Marked side chat unread"));
    finish(&mut rt.state, &changes[0].0, Ok(()));
    harness::settle(&mut rt);

    // 2. Right-clicking again toggles it back to read.
    harness::right_click(&mut rt, &side_row_key);
    let menu = rt.popup_menu().expect("sidebar side chat context menu while unread");
    let mark_item = menu
        .entries()
        .iter()
        .find_map(|e| match e {
            rune::PopupEntry::Item(it) if it.id() == "mark-unread" => Some(it),
            _ => None,
        })
        .expect("mark-unread menu entry while unread");
    assert_eq!(mark_item.title, "Mark read");
    harness::pick_popup(&mut rt, "mark-unread");
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0].1, ThreadChange::Visit { opened: false, .. }));
    assert!(!rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)));
    assert_eq!(rt.state.notice_banner.as_deref(), Some("Marked side chat read"));
    finish(&mut rt.state, &changes[0].0, Ok(()));
    harness::settle(&mut rt);

    // 3. Open the side chat in the right panel: right-clicking its tab marks it unread AND
    //    the unread indicator stays visible even while the side chat is actively open.
    rt.update(|s, tx| {
        s.open_side_chat_from_sidebar(SIDE);
        s.apply_pending_layout_effects(tx);
    });
    harness::settle(&mut rt);
    assert!(rt.state.is_side_chat_actively_visible(SIDE));
    forget(&sent);

    let tab_key = format!("rp-tab/side-chat:{SIDE}");
    assert!(rt.find(&tab_key).is_some(), "right-panel side chat tab should render");
    harness::right_click(&mut rt, &tab_key);
    harness::pick_popup(&mut rt, "mark-unread");
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(
        rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)),
        "explicitly marked unread side chat must stay unread while open in the right panel"
    );
    assert!(rt.state.is_thread_unread(row(&rt.state, SIDE)));
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    finish(&mut rt.state, &changes[0].0, Ok(()));
    harness::settle(&mut rt);

    // 4. Focusing the side chat composer makes ⇧⌘U and Command Palette target the side chat.
    let shortcut = harness::key_ev(rune::Key::Command('u'), true, true, false);
    rt.update(|s, _| {
        s.side_chat_composers.entry(SIDE.to_owned()).or_default().focused = true;
    });
    harness::settle(&mut rt);
    let item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| it.id == "cmd-mark-unread")
        .expect("palette command while side chat composer focused");
    assert_eq!(item.title, "Mark side chat read");
    assert_eq!(item.shortcut, Some("⇧⌘U"));

    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0].1, ThreadChange::Visit { opened: false, .. }));
    assert!(!rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)));
    finish(&mut rt.state, &changes[0].0, Ok(()));

    // Maximizing the right panel on the side chat also routes ⇧⌘U and palette to the side chat.
    rt.update(|s, _| {
        s.side_chat_composers.entry(SIDE.to_owned()).or_default().focused = false;
        s.toggle_right_panel_maximized();
    });
    harness::settle(&mut rt);
    assert!(rt.state.is_right_panel_maximized());
    let item = rt
        .state
        .palette_items()
        .into_iter()
        .find(|it| it.id == "cmd-mark-unread")
        .expect("palette command while side chat maximized");
    assert_eq!(item.title, "Mark side chat unread");
    rt.key(shortcut.clone());
    harness::settle(&mut rt);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(rt.state.is_side_chat_done_unseen(row(&rt.state, SIDE)));
    assert!(!rt.state.is_thread_unread(row(&rt.state, A)));
    finish(&mut rt.state, &changes[0].0, Ok(()));

    // Restoring split view and focusing the main composer routes ⇧⌘U back to parent thread A.
    rt.update(|s, tx| {
        s.toggle_right_panel_maximized();
        tx.focus("composer-input", false);
    });
    harness::settle(&mut rt);
    rt.key(shortcut);
    harness::settle(&mut rt);
    let changes = told(&sent);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].1, ThreadChange::MarkUnread);
    assert!(rt.state.is_thread_unread(row(&rt.state, A)));
    finish(&mut rt.state, &changes[0].0, Ok(()));
}

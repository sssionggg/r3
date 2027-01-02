#![forbid(unsafe_code)]

//! Things that must not happen by accident: an undone turn, a leaked token, a keyboard stuck in a
//! field nobody can see, or a shortcut reaching past an open dialog.

use std::sync::mpsc::Receiver;

pub(super) use super::harness::{
    click, command, commands, live, press, runtime, settle, sized, write,
};
use super::harness::{connected_state, forget, pick_popup, rect_of, right_click, shows_text, test_thread};
use super::*;
use crate::client::{ClientCommand, RuntimeKey, ServerBridge};
use crate::protocol::{ThreadChange, ThreadGroup};
use crate::storage::SavedSshTarget;

const MAIN: &str = "thr-rune-port";
const OTHER: &str = "thr-relay-reconnect";
const WAITING: &str = "thr-ws-backpressure";
const PLANNED: &str = "thr-diff-virtualization";

/// An app with a worker but no server, on its Connect dialog.
pub(super) fn connecting() -> (AppState, Receiver<ClientCommand>) {
    let mut state = AppState::new(false);
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    state.suppress_auto_connect = true;
    state.open_modal(ActiveModal::Connect);
    (state, sent)
}

pub(super) fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for ch in text.chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(rt);
}

pub(super) fn sent_to_server(sent: &Receiver<ClientCommand>) -> Vec<ClientCommand> {
    commands(sent)
}

fn rollbacks(sent: &Receiver<ClientCommand>) -> Vec<(String, String, bool)> {
    sent.try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::RollbackCheckpoint { thread_id, checkpoint_id, restore_files, .. } => {
                Some((thread_id, checkpoint_id, restore_files))
            }
            _ => None,
        })
        .collect()
}

fn checkpoint(id: &str, turn_count: u32) -> TimelineItem {
    TimelineItem::Checkpoint {
        id: id.to_owned(),
        checkpoint_id: format!("cp-{id}"),
        scope_id: "default".to_owned(),
        turn_count,
        files_count: 2,
    }
}

fn request(thread_id: &str, request_id: &str) -> RuntimeKey {
    RuntimeKey { thread_id: thread_id.to_owned(), request_id: request_id.to_owned() }
}

// Rolling back

#[test]
fn rolling_back_asks_first_and_does_what_was_picked() {
    let (mut state, sent) = live();
    state.timelines.insert(MAIN.to_owned(), vec![checkpoint("chk", 3)]);
    let mut rt = runtime(state);
    forget(&sent);

    click(&mut rt, "chk-rb/chk");
    assert!(rt.state.pending_rollback.is_some());
    assert!(shows_text(&rt, "Roll back to turn 3?"));
    assert!(rollbacks(&sent).is_empty(), "nothing is undone by asking");

    press(&mut rt, Key::Enter);
    assert!(rt.state.pending_rollback.is_none(), "Return answers no");
    click(&mut rt, "chk-rb/chk");
    press(&mut rt, Key::Escape);
    assert!(rt.state.pending_rollback.is_none());
    click(&mut rt, "chk-rb/chk");
    click(&mut rt, "confirm-rollback-cancel");
    assert!(rt.state.pending_rollback.is_none());
    assert!(rollbacks(&sent).is_empty());

    click(&mut rt, "chk-rb/chk");
    click(&mut rt, "confirm-rollback-keep-files");
    assert_eq!(rollbacks(&sent), [(MAIN.to_owned(), "cp-chk".to_owned(), false)]);
    click(&mut rt, "chk-rb/chk");
    click(&mut rt, "confirm-rollback-restore-files");
    assert_eq!(rollbacks(&sent), [(MAIN.to_owned(), "cp-chk".to_owned(), true)]);
}

#[test]
fn rolling_back_needs_a_live_server_the_user_may_change() {
    let target = RollbackTarget {
        thread_id: MAIN.to_owned(),
        scope_id: "default".to_owned(),
        checkpoint_id: "cp-chk".to_owned(),
        turn_count: 1,
    };
    let (mut state, sent) = live();
    state.timelines.insert(MAIN.to_owned(), vec![checkpoint("chk", 1)]);
    let mut rt = runtime(state);
    let asks = |rt: &mut Runtime<AppState>| {
        let target = target.clone();
        rt.update(move |s, tx| s.ask_rollback(target, tx));
        rt.state.pending_rollback.is_some()
    };

    // The connection drops while the question is open.
    assert!(asks(&mut rt));
    rt.update(|s, _| {
        s.connection = ConnectionState::Connected {
            base_url: "http://127.0.0.1:3773".to_owned(),
            ws_live: false,
        };
        s.confirm_rollback(true);
    });
    assert!(rollbacks(&sent).is_empty());
    assert!(rt.state.error_banner.as_deref().is_some_and(|e| e.contains("Could not roll back")));
    assert!(rt.state.notice_banner.is_none(), "nothing claims it worked");
    assert!(!asks(&mut rt), "and it can't be asked again until it is back");

    // Neither can someone who may only read.
    rt.update(|s, _| {
        s.connection = connected_state();
        s.auth_session.authenticated = true;
        s.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
        s.auth_session.permissions = None;
    });
    assert!(!rt.state.can_respond());
    assert!(!asks(&mut rt));
}

#[test]
fn rolling_back_goes_to_the_thread_the_checkpoint_is_in() {
    let (mut state, sent) = live();
    state.timelines.insert(OTHER.to_owned(), vec![checkpoint("chk", 2)]);
    let mut rt = runtime(state);
    rt.update(|s, tx| {
        s.ask_rollback(
            RollbackTarget {
                thread_id: OTHER.to_owned(),
                scope_id: "default".to_owned(),
                checkpoint_id: "cp-chk".to_owned(),
                turn_count: 2,
            },
            tx,
        );
        s.confirm_rollback(false);
    });
    assert_eq!(rt.state.selected_thread.as_deref(), Some(MAIN));
    assert_eq!(rollbacks(&sent), [(OTHER.to_owned(), "cp-chk".to_owned(), false)]);
}

// Connecting

const SAVED_TOKEN: &str = "saved-bearer-token";

fn saved_environment() -> SavedEnvironment {
    SavedEnvironment {
        id: "env-work".to_owned(),
        label: "Work".to_owned(),
        base_url: "https://work.example".to_owned(),
        bearer_token: SAVED_TOKEN.to_owned(),
        managed_local: false,
        paired_over_https: true,
    }
}

fn saved_ssh(user: &str, ssh_port: u16, remote_port: u16) -> SavedSshTarget {
    SavedSshTarget {
        host: "box".to_owned(),
        user: Some(user.to_owned()),
        ssh_port: Some(ssh_port),
        remote_port,
        label: None,
        environment_id: Some(format!("env-{user}")),
        bearer_token: format!("token-{user}"),
    }
}

/// The next direct connection asked for, as its URL and credential.
fn direct(sent: &Receiver<ClientCommand>) -> Option<(String, String)> {
    sent.try_iter().find_map(|cmd| match cmd {
        ClientCommand::Connect(cfg) => Some((cfg.base_url, cfg.credential)),
        _ => None,
    })
}

/// The next tunnel asked for, as its destination and credential.
fn tunnel(sent: &Receiver<ClientCommand>) -> Option<(String, String)> {
    sent.try_iter().find_map(|cmd| match cmd {
        ClientCommand::ConnectSshEnvironment { target, credential, .. } => {
            Some((target.destination(), credential))
        }
        _ => None,
    })
}

#[test]
fn a_saved_token_only_goes_to_the_server_it_is_for() {
    let (mut state, sent) = connecting();
    state.persisted.saved_environments = vec![saved_environment()];
    state.connect_saved_environment(saved_environment());
    assert_eq!(direct(&sent), Some(("https://work.example".to_owned(), SAVED_TOKEN.to_owned())));
    assert!(state.credential.text.is_empty(), "the token never shows in the form");
    state.apply_event(ClientEvent::Error("Connection refused".to_owned()));
    assert!(state.credential.text.is_empty());

    // So it can't follow the form to another address, directly or through a tunnel.
    state.server_url = TextEdit::new("https://elsewhere.example");
    state.connect_to_server();
    assert_eq!(direct(&sent), Some(("https://elsewhere.example".to_owned(), String::new())));
    state.apply_event(ClientEvent::Error("Connection refused".to_owned()));
    state.ssh_host_input = TextEdit::new("alice@box");
    state.connect_ssh_environment();
    assert_eq!(tunnel(&sent), Some(("alice@box".to_owned(), String::new())));

    // Its own address, typed by hand, still gets it.
    state.apply_event(ClientEvent::Error("Connection refused".to_owned()));
    state.server_url = TextEdit::new("https://work.example");
    state.connect_to_server();
    assert_eq!(direct(&sent), Some(("https://work.example".to_owned(), SAVED_TOKEN.to_owned())));
    assert!(state.credential.text.is_empty());
}

#[test]
fn a_direct_code_does_not_go_through_a_tunnel() {
    let (mut state, sent) = connecting();
    state.credential = TextEdit::new("DIRECT-CODE");
    state.ssh_host_input = TextEdit::new("alice@box");
    state.connect_ssh_environment();
    assert_eq!(tunnel(&sent), Some(("alice@box".to_owned(), String::new())));
}

#[test]
fn ssh_servers_on_one_host_are_kept_apart() {
    let (mut state, _sent) = connecting();
    state.persisted.saved_ssh_targets =
        vec![saved_ssh("alice", 22, 3773), saved_ssh("bob", 22, 3773), saved_ssh("bob", 22, 4000)];
    let bob = crate::ssh::SshTunnelTarget {
        host: "box".to_owned(),
        user: Some("bob".to_owned()),
        ssh_port: Some(22),
        remote_port: 3773,
    };
    state.remove_saved_ssh_target(&bob);
    let left: Vec<_> = state
        .persisted
        .saved_ssh_targets
        .iter()
        .map(|t| (t.user.clone().unwrap(), t.remote_port))
        .collect();
    assert_eq!(left, [("alice".to_owned(), 3773), ("bob".to_owned(), 4000)]);

    state.ssh_remote_port_input = TextEdit::new("4000");
    state.ssh_credential = TextEdit::new("BOBS-CODE");
    state.prefill_ssh_host(&crate::ssh::DiscoveredSshHost {
        alias: "nas".to_owned(),
        host_name: None,
        user: None,
        port: None,
        identity_file: None,
        source: "config",
    });
    assert_eq!(state.ssh_remote_port_input.text, "3773");
    assert!(state.ssh_credential.text.is_empty());
}

#[test]
fn trusting_a_changed_server_repeats_the_connection_it_refused() {
    let (mut state, sent) = connecting();
    state.connect_saved_ssh_target(saved_ssh("alice", 22, 3773));
    assert_eq!(tunnel(&sent), Some(("alice@box".to_owned(), "token-alice".to_owned())));
    state.apply_event(ClientEvent::IdentityMismatch {
        base_url: "http://127.0.0.1:50123".to_owned(),
        expected_id: "env-alice".to_owned(),
        actual_id: "env-new".to_owned(),
        actual_label: "New box".to_owned(),
    });

    // The question shows whichever tab is open, and whatever its form says.
    let mut rt = runtime(state);
    for tab in [ConnectModalTab::T3Connect, ConnectModalTab::Direct, ConnectModalTab::Ssh] {
        rt.update(move |s, _| s.connect_tab = tab);
        settle(&mut rt);
        assert!(rt.find("trust-mismatch-btn").is_some(), "on {tab:?}");
    }
    rt.update(|s, _| s.server_url = TextEdit::new("https://elsewhere.example"));
    forget(&sent);
    click(&mut rt, "trust-mismatch-btn");
    let expected: Vec<_> = sent
        .try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::ConnectSshEnvironment { target, expected_environment_id, .. } => {
                Some((target.destination(), expected_environment_id))
            }
            ClientCommand::Connect(cfg) => panic!("went to {}", cfg.base_url),
            _ => None,
        })
        .collect();
    assert_eq!(expected, [("alice@box".to_owned(), Some("env-new".to_owned()))]);
    assert!(rt.state.pending_identity_mismatch.is_none());
}

#[test]
fn a_connection_is_made_once_and_can_be_called_off() {
    let (mut state, sent) = connecting();
    state.server_url = TextEdit::new("https://work.example");
    state.connect_to_server();
    state.connect_to_server();
    let attempts =
        sent.try_iter().filter(|cmd| matches!(cmd, ClientCommand::Connect(_))).count();
    assert_eq!(attempts, 1, "Return pressed twice connects once");

    let mut rt = runtime(state);
    click(&mut rt, "connect-cancel");
    assert!(!rt.state.is_connecting());
    assert_eq!(rt.state.active_modal, ActiveModal::Connect, "the form is still there to fix");
    assert!(sent.try_iter().any(|cmd| matches!(cmd, ClientCommand::CancelConnect)));

    // The worker was busy connecting, so its answer comes after all.
    rt.update(|s, _| s.apply_event(ClientEvent::Error("Connection refused".to_owned())));
    assert!(rt.state.connect_error.is_none() && rt.state.error_banner.is_none());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ConnectCancelled);
        s.connect_to_server();
        s.apply_event(ClientEvent::Error("No route to host".to_owned()));
    });
    assert_eq!(rt.state.connect_error.as_deref(), Some("No route to host"));
}

#[test]
fn the_connect_dialog_only_shows_its_own_errors() {
    let (mut state, _sent) = connecting();
    state.active_modal = ActiveModal::None;
    state.set_error_banner("Could not save the file.");
    state.open_modal(ActiveModal::Connect);
    let mut rt = runtime(state);
    assert!(rt.find("connect-modal-error").is_none());

    rt.update(|s, _| {
        s.server_url = TextEdit::new("https://work.example");
        s.connect_to_server();
        s.apply_event(ClientEvent::Error("Connection refused".to_owned()));
    });
    settle(&mut rt);
    assert!(rt.find("connect-modal-error").is_some());
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    rt.update(|s, _| s.open_modal(ActiveModal::Connect));
    settle(&mut rt);
    assert!(rt.find("connect-modal-error").is_none(), "opening it again starts over");
}

// Renaming

#[test]
fn a_finished_rename_gives_the_keyboard_back() {
    let start = |s: &mut AppState| s.start_rename_thread(MAIN.to_owned(), "Old".to_owned());
    let let_go = |s: &AppState| {
        s.renaming_thread.is_none() && !s.rename_input.focused && !s.is_any_text_input_focused()
    };
    let mut state = AppState::new_with_fixtures();
    state.composer.focused = false;
    let title = state.thread_by_id(MAIN).unwrap().title.clone();

    start(&mut state);
    assert!(state.rename_input.focused && state.is_any_text_input_focused());
    state.end_rename_thread();
    assert!(let_go(&state));
    start(&mut state);
    state.close_modals();
    state.composer.focused = false;
    assert!(let_go(&state));
    assert_eq!(state.thread_by_id(MAIN).unwrap().title, title, "neither keeps the new title");

    start(&mut state);
    state.rename_input = TextEdit::new("New name");
    state.commit_rename_thread();
    state.composer.focused = false;
    assert!(let_go(&state));
    assert_eq!(state.thread_by_id(MAIN).unwrap().title, "New name");
}

#[test]
fn a_rename_shows_the_hidden_list_and_ends_when_the_keyboard_leaves() {
    for classic in [false, true] {
        let mut state = AppState::new_with_fixtures();
        state.boring_sidebar_enabled = classic;
        state.sidebar.set_open(false);
        let mut rt = runtime(state);
        rt.update(|s, _| s.start_rename_thread(MAIN.to_owned(), "Old".to_owned()));
        settle(&mut rt);
        assert!(rt.state.is_thread_list_visible(), "classic {classic}");
        assert!(rt.state.is_renaming_thread(MAIN), "the field is there to type in");
        type_text(&mut rt, "Typed");
        settle(&mut rt);
        assert_eq!(rt.state.rename_input.text, "Typed", "what was there is replaced");

        rt.update(|_, tx| tx.focus("composer-input", false));
        settle(&mut rt);
        assert!(rt.state.renaming_thread.is_none(), "classic {classic}");
        assert!(!rt.state.rename_input.focused);
        assert_eq!(rt.state.thread_by_id(MAIN).unwrap().title, "Typed");
    }
}

#[test]
fn every_way_to_start_a_rename_ends_up_in_its_field() {
    /// Where a rename starts, how to set up state, and how to trigger rename.
    type Start = (&'static str, fn(&mut AppState), fn(&mut Runtime<AppState>));
    let starts: [Start; 4] = [
        (
            "the row's menu",
            |s| {
                s.sidebar.set_open(true);
            },
            |rt| {
                right_click(rt, &format!("thread/{OTHER}"));
                pick_popup(rt, "rename");
            },
        ),
        (
            "the details panel",
            |s| {
                s.select_thread(OTHER.to_owned());
                s.sidebar.set_open(false);
                s.open_right_panel_details();
            },
            |rt| click(rt, "inspector-rename"),
        ),
        (
            "the details card",
            |s| {
                s.select_thread(OTHER.to_owned());
                s.sidebar.set_open(false);
            },
            |rt| {
                click(rt, "card-actions-toggle");
                pick_popup(rt, "rename");
            },
        ),
        (
            "the menu, in the classic list",
            |s| {
                s.sidebar.set_open(true);
                s.boring_sidebar_enabled = true;
            },
            |rt| {
                right_click(rt, &format!("thread/{OTHER}"));
                pick_popup(rt, "rename");
            },
        ),
    ];
    for (from, open, trigger) in starts {
        let mut rt = runtime(AppState::new_with_fixtures());
        rt.update(|s, _| open(s));
        settle(&mut rt);
        trigger(&mut rt);
        assert!(rt.state.is_renaming_thread(OTHER), "from {from}");
        type_text(&mut rt, "Named");
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.thread_by_id(OTHER).unwrap().title, "Named", "from {from}");
        assert!(rt.state.renaming_thread.is_none(), "from {from}");
    }

    let mut state = AppState::new_with_fixtures();
    state.sidebar.set_open(true);
    split_group(&mut state);
    let mut rt = runtime(state);
    right_click(&mut rt, "group/active:grp");
    pick_popup(&mut rt, "edit");
    assert_eq!(rt.state.renaming_group.as_deref(), Some("active:grp"));
    type_text(&mut rt, "Named");
    press(&mut rt, Key::Enter);
    assert!(rt.state.existing_thread_groups().iter().any(|g| g.name == "Named"));
}

#[test]
fn settled_and_archived_threads_are_renamed_in_their_own_rows() {
    let mut state = AppState::new_with_fixtures();
    state.set_thread_settled(OTHER, true);
    let archived = state.threads.iter().position(|t| t.id == PLANNED).unwrap();
    let mut archived = state.threads.remove(archived);
    archived.archived_at = Some(now_iso8601_utc().into_boxed_str());
    state.archived_threads.insert(0, archived);
    state.settled_shelf_open = false;
    let mut rt = runtime(state);
    for id in [OTHER, PLANNED] {
        rt.update(move |s, _| s.start_rename_thread(id.to_owned(), "Old".to_owned()));
        settle(&mut rt);
        assert!(rt.state.is_renaming_thread(id), "{id} has a field");
        assert!(rt.find(&thread_rename_key(id)).is_some(), "{id} shows it");
        type_text(&mut rt, "Renamed");
        press(&mut rt, Key::Enter);
        assert!(rt.state.renaming_thread.is_none());
        assert_eq!(rt.state.thread_by_id(id).unwrap().title, "Renamed", "{id}");
    }
}

#[test]
fn a_rename_without_a_field_does_not_last() {
    let mut rt = runtime(AppState::new_with_fixtures());
    // As when the row goes away before its field is built.
    rt.update(|s, _| {
        s.start_rename_thread(MAIN.to_owned(), "Old".to_owned());
        s.sidebar.set_open(false);
        s.switch_tab(WorkspaceTab::Usage);
    });
    settle(&mut rt);
    settle(&mut rt);
    assert!(rt.state.renaming_thread.is_none());
    assert!(!rt.state.rename_input.focused);
}

fn split_group(state: &mut AppState) {
    let group = ThreadGroup { id: "grp".to_owned(), name: "Both".to_owned() };
    let ids: Vec<_> = state.lab_active_threads().iter().take(2).map(|t| t.id.clone()).collect();
    assert_eq!(ids.len(), 2);
    for (i, id) in ids.iter().enumerate() {
        let thread = state.thread_by_id_mut(id).unwrap();
        thread.group = Some(Box::new(group.clone()));
        thread.pinned_at = (i == 0).then(|| now_iso8601_utc().into_boxed_str());
    }
}

#[test]
fn a_group_split_over_two_sections_is_renamed_in_one_of_them() {
    let mut state = AppState::new_with_fixtures();
    split_group(&mut state);
    let mut rt = runtime(state);
    let shown = |rt: &Runtime<AppState>| {
        ["pinned:grp", "active:grp"].map(|id| rt.find(&group_rename_key(id)).is_some())
    };
    rt.update(|s, _| s.start_rename_group("active:grp"));
    settle(&mut rt);
    assert_eq!(shown(&rt), [false, true]);
    press(&mut rt, Key::Escape);
    assert_eq!(shown(&rt), [false, false]);
    assert!(rt.state.renaming_group.is_none() && !rt.state.rename_group_input.focused);

    rt.update(|s, _| s.start_rename_group("grp"));
    settle(&mut rt);
    assert_eq!(shown(&rt), [true, false], "without a header named, the first one");
    type_text(&mut rt, "Renamed");
    press(&mut rt, Key::Enter);
    let names: Vec<_> = rt
        .state
        .threads
        .iter()
        .filter_map(|t| t.group.as_ref().filter(|g| g.id == "grp").map(|g| g.name.clone()))
        .collect();
    assert_eq!(names, ["Renamed", "Renamed"]);
    assert!(rt.state.renaming_group.is_none() && !rt.state.rename_group_input.focused);
}

#[test]
fn a_group_without_a_header_is_not_renamed_out_of_sight() {
    let mut classic = AppState::new_with_fixtures();
    split_group(&mut classic);
    classic.boring_sidebar_enabled = true;
    classic.start_rename_group("grp");
    assert!(classic.renaming_group.is_none() && !classic.rename_group_input.focused);

    let mut settled = AppState::new_with_fixtures();
    split_group(&mut settled);
    settled.toggle_settle_group("grp");
    settled.start_rename_group("grp");
    assert!(settled.renaming_group.is_none() && !settled.rename_group_input.focused);
}

#[test]
fn double_clicking_a_group_title_renames_it_without_changing_collapse_state() {
    let (mut state, sent) = live();
    state.sidebar.set_open(true);
    split_group(&mut state);
    let mut rt = runtime(state);
    forget(&sent);

    let click_at = |rt: &mut Runtime<AppState>, x: f32, y: f32| {
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
    };

    // 1. Fast double-click on an expanded group title: never collapses mid-click, opens inline
    //    rename focused, commits to all members, and keeps the group expanded.
    let (gx, gy) = rt.find("group/active:grp").expect("active group header");
    click_at(&mut rt, gx, gy);
    rt.step_headless(0.10);
    assert!(
        !rt.state.collapsed_groups.contains("active:grp"),
        "title click 1 should wait before collapsing so double-click has no flicker or scroll jump"
    );
    click_at(&mut rt, gx, gy);
    settle(&mut rt);
    assert_eq!(rt.state.renaming_group.as_deref(), Some("active:grp"));
    assert!(rt.find(&group_rename_key("active:grp")).is_some());
    assert!(!rt.state.collapsed_groups.contains("active:grp"));
    assert!(rt.state.pending_group_toggle.is_none());

    type_text(&mut rt, "Double Clicked");
    press(&mut rt, Key::Enter);
    assert!(rt.state.renaming_group.is_none());
    assert!(!rt.state.collapsed_groups.contains("active:grp"));
    let names: Vec<_> = rt
        .state
        .threads
        .iter()
        .filter_map(|t| t.group.as_ref().filter(|g| g.id == "grp").map(|g| g.name.clone()))
        .collect();
    assert_eq!(names, ["Double Clicked", "Double Clicked"]);
    let group_cmds: Vec<_> = sent_to_server(&sent)
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::SetThreadGroup { group: Some(g), .. } if g.id == "grp" && g.name == "Double Clicked"))
        .collect();
    assert_eq!(group_cmds.len(), 2, "every group member should receive SetThreadGroup");

    // 2. Single-clicking the chevron collapses immediately (0ms), and double-clicking the title
    //    of a collapsed group renames it while keeping it collapsed.
    let rect = rect_of(&rt, "group/active:grp").expect("active group rect");
    let chevron = (rect.0 + 10.0, rect.1 + rect.3 * 0.5);
    click_at(&mut rt, chevron.0, chevron.1);
    rt.step_headless(1.0 / 60.0);
    assert!(
        rt.state.collapsed_groups.contains("active:grp"),
        "clicking the chevron must collapse immediately"
    );

    let (cx, cy) = rt.find("group/active:grp").expect("collapsed group header");
    click_at(&mut rt, cx, cy);
    rt.step_headless(0.10);
    assert!(rt.state.collapsed_groups.contains("active:grp"));
    click_at(&mut rt, cx, cy);
    settle(&mut rt);
    assert_eq!(rt.state.renaming_group.as_deref(), Some("active:grp"));
    assert!(rt.state.collapsed_groups.contains("active:grp"));
    type_text(&mut rt, "Still Folded");
    press(&mut rt, Key::Enter);
    assert!(rt.state.renaming_group.is_none());
    assert!(rt.state.collapsed_groups.contains("active:grp"));
    assert!(rt.state.existing_thread_groups().iter().any(|g| g.name == "Still Folded"));

    // 3. Slow double-click (past the 220ms defer window, still within the 500ms double-click
    //    interval) restores the prior collapse state and still opens rename.
    let (px, py) = rt.find("group/pinned:grp").expect("pinned group header");
    click_at(&mut rt, px, py);
    rt.step_headless(1.0 / 60.0);
    assert!(
        !rt.state.collapsed_groups.contains("pinned:grp"),
        "title click 1 should defer collapse while waiting for a possible second click"
    );
    rt.step_headless(0.25);
    assert!(
        rt.state.collapsed_groups.contains("pinned:grp"),
        "deferred single-click should collapse once the disambiguation window elapses"
    );
    click_at(&mut rt, px, py);
    settle(&mut rt);
    assert_eq!(rt.state.renaming_group.as_deref(), Some("pinned:grp"));
    assert!(
        !rt.state.collapsed_groups.contains("pinned:grp"),
        "second click of a slow double-click should restore prior expanded state"
    );
    press(&mut rt, Key::Escape);
    assert!(rt.state.renaming_group.is_none());
    assert!(!rt.state.collapsed_groups.contains("pinned:grp"));

    // 4. Double-clicking the chevron toggles twice without starting rename.
    let pin_rect = rect_of(&rt, "group/pinned:grp").expect("pinned group rect");
    let pin_chev = (pin_rect.0 + 10.0, pin_rect.1 + pin_rect.3 * 0.5);
    click_at(&mut rt, pin_chev.0, pin_chev.1);
    rt.step_headless(0.05);
    assert!(rt.state.collapsed_groups.contains("pinned:grp"));
    click_at(&mut rt, pin_chev.0, pin_chev.1);
    settle(&mut rt);
    assert!(rt.state.renaming_group.is_none());
    assert!(!rt.state.collapsed_groups.contains("pinned:grp"));
}

#[test]
fn double_clicking_a_group_title_is_blocked_when_read_only() {
    let (mut state, _sent) = live();
    state.sidebar.set_open(true);
    split_group(&mut state);
    state.auth_session.authenticated = true;
    state.auth_session.permissions = Some(vec![]);
    state.auth_session.scopes = Some(vec![]);
    assert!(!state.can("orchestration:operate"));
    let mut rt = runtime(state);

    let (gx, gy) = rt.find("group/active:grp").expect("active group header");
    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    rt.step_headless(1.0 / 60.0);
    assert!(
        rt.state.collapsed_groups.contains("active:grp"),
        "read-only single-click toggles immediately without deferral"
    );
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    settle(&mut rt);
    assert!(rt.state.renaming_group.is_none());
    assert!(!rt.state.collapsed_groups.contains("active:grp"));
}

#[test]
fn double_clicking_an_expanded_group_at_bottom_of_scrolled_sidebar_renames_it() {
    let mut state = AppState::new_with_fixtures();
    let project_id = state.projects[0].id.clone();
    state.threads.clear();
    for i in 0..24 {
        state.threads.push(ThreadShell {
            updated_at: format!("2026-12-26T12:{:02}:00Z", 59 - i),
            ..test_thread(&format!("thr-pad-{i:02}"), &project_id, &format!("Pad thread {i}"))
        });
    }
    let bottom_group = ThreadGroup {
        id: "grp-bottom".to_owned(),
        name: "Bottom Group".to_owned(),
    };
    for i in 0..3 {
        state.threads.push(ThreadShell {
            updated_at: format!("2026-12-26T11:{:02}:00Z", 30 - i),
            group: Some(Box::new(bottom_group.clone())),
            ..test_thread(&format!("thr-bot-{i}"), &project_id, &format!("Bottom member {i}"))
        });
    }
    state.select_thread("thr-pad-00".to_owned());
    state.sidebar.set_open(true);

    let mut rt = sized(state, 1280.0, 620.0);
    let (cx, cy) = rt.find("lab-sidebar-body").expect("sidebar scroll viewport");
    for _ in 0..30 {
        rt.wheel(cx, cy, -180.0);
        rt.step_headless(1.0 / 60.0);
    }
    settle(&mut rt);

    let (gx, gy) = rt
        .find("group/active:grp-bottom")
        .expect("bottom group header visible after scrolling to bottom");
    rt.pointer_move(gx, gy);
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    rt.step_headless(1.0 / 60.0);
    rt.step_headless(0.08);
    // Header stays at the same vertical position under the cursor instead of clamping downward.
    let (_, after_y) = rt
        .find("group/active:grp-bottom")
        .expect("bottom group header still mounted");
    assert_eq!(
        after_y, gy,
        "bottom group header must not shift vertically before the second click"
    );
    rt.pointer_down(gx, gy);
    rt.pointer_up(gx, gy);
    settle(&mut rt);

    assert_eq!(rt.state.renaming_group.as_deref(), Some("active:grp-bottom"));
    assert!(!rt.state.collapsed_groups.contains("active:grp-bottom"));
    type_text(&mut rt, "Renamed At Bottom");
    press(&mut rt, Key::Enter);
    assert!(rt.state.renaming_group.is_none());
    assert!(
        rt.state
            .existing_thread_groups()
            .iter()
            .any(|g| g.id == "grp-bottom" && g.name == "Renamed At Bottom")
    );
}

// Dialogs and shortcuts

#[test]
fn settings_keeps_the_keyboard_to_itself() {
    let (mut state, sent) = live();
    write(&mut state, "Half a thought");
    state.composer.focused = true;
    let mut rt = runtime(state);
    rt.update(|s, _| s.open_modal(ActiveModal::Settings));
    settle(&mut rt);
    forget(&sent);
    assert!(!rt.state.composer.focused);

    type_text(&mut rt, "models");
    settle(&mut rt);
    assert_eq!(rt.state.settings_search.text, "models", "typing goes to its search");
    press(&mut rt, Key::Enter);
    rt.update(|s, _| assert!(!s.submit_composer(), "nor can the message be sent some other way"));
    assert!(rt.state.composer.text.contains("Half a thought"));
    assert!(!commands(&sent).iter().any(|c| matches!(c, ClientCommand::SendMessage { .. })));

    let before = (rt.state.terminal_open, rt.state.is_right_panel_open(), rt.state.active_tab);
    let (pinned, settled) =
        rt.state.active_thread().map(|t| (t.is_pinned(), t.is_settled())).unwrap();
    for (key, shift) in [('j', false), ('w', false), ('d', false), ('6', false), ('s', true), ('p', true), ('n', false)] {
        command(&mut rt, key, shift);
    }
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    assert_eq!(
        (rt.state.terminal_open, rt.state.is_right_panel_open(), rt.state.active_tab),
        before
    );
    let after = rt.state.active_thread().map(|t| (t.is_pinned(), t.is_settled())).unwrap();
    assert_eq!(after, (pinned, settled));
    assert_eq!(rt.state.selected_thread.as_deref(), Some(MAIN), "no draft was started");

    command(&mut rt, ',', false);
    assert_eq!(rt.state.active_modal, ActiveModal::None, "its own shortcut closes it");
    command(&mut rt, ',', false);
    assert_eq!(rt.state.active_modal, ActiveModal::Settings);
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
}

#[test]
fn no_dialog_lets_a_workspace_shortcut_past() {
    let target = RollbackTarget {
        thread_id: MAIN.to_owned(),
        scope_id: "default".to_owned(),
        checkpoint_id: "cp-1".to_owned(),
        turn_count: 1,
    };
    let dialogs: [fn(&mut AppState); 4] = [
        |s| s.open_modal(ActiveModal::Connect),
        |s| s.open_modal(ActiveModal::AddProject),
        |s| s.pending_delete = Some(DeleteTarget::Thread(MAIN.to_owned())),
        |_| {},
    ];
    for (i, open) in dialogs.into_iter().enumerate() {
        let mut rt = runtime(AppState::new_with_fixtures());
        let target = target.clone();
        rt.update(move |s, tx| {
            open(s);
            if i == 3 {
                s.ask_rollback(target, tx);
            }
        });
        settle(&mut rt);
        assert!(rt.state.has_blocking_modal(), "dialog {i}");
        let pinned = rt.state.active_thread().unwrap().is_pinned();
        command(&mut rt, 'j', false);
        command(&mut rt, 's', true);
        command(&mut rt, 'p', true);
        assert!(!rt.state.terminal_open, "dialog {i}");
        let thread = rt.state.active_thread().unwrap();
        assert!(!thread.is_settled() && thread.is_pinned() == pinned, "dialog {i}");
        assert!(rt.state.has_blocking_modal(), "dialog {i} is still open");
        press(&mut rt, Key::Escape);
        assert!(!rt.state.has_blocking_modal(), "Escape closes dialog {i}");
        command(&mut rt, 'j', false);
        assert!(rt.state.terminal_open, "after dialog {i} it works again");
    }
}

#[test]
fn escape_puts_things_away_before_it_stops_the_agent() {
    let (mut state, sent) = live();
    state.thread_by_id_mut(MAIN).unwrap().status = "running".to_owned();
    // Too narrow to have the panel beside the chat.
    let mut rt = sized(state, 960.0, 860.0);
    rt.update(|s, _| {
        s.close_thread_card_popover();
        s.open_right_panel_files();
        s.sidebar_snooze_menu_thread = Some(OTHER.to_owned());
    });
    settle(&mut rt);
    assert!(rt.state.right_panel_floats.get());
    let stops = |sent: &Receiver<ClientCommand>| {
        sent.try_iter().filter(|c| matches!(c, ClientCommand::StopThread(_))).count()
    };
    stops(&sent);

    let mut tx = rune::Tx::default();
    let mut escape = |rt: &mut Runtime<AppState>| {
        assert!(handle_key(&mut rt.state, &KeyEvent::from(Key::Escape), &mut tx));
        settle(rt);
    };
    escape(&mut rt);
    assert!(rt.state.sidebar_snooze_menu_thread.is_none());
    assert!(rt.state.is_right_panel_open());
    assert_eq!(stops(&sent), 0);
    escape(&mut rt);
    assert!(!rt.state.is_right_panel_open());
    assert_eq!(stops(&sent), 0);
    escape(&mut rt);
    assert_eq!(stops(&sent), 0);
    assert!(rt.state.esc_stop_armed());
    escape(&mut rt);
    assert_eq!(stops(&sent), 1, "two fresh presses with nothing left to put away");
}

#[test]
fn pin_and_settle_shortcuts_need_the_thread_on_screen_and_the_right_to() {
    let changed = |rt: &Runtime<AppState>| {
        rt.state.thread_by_id(MAIN).is_some_and(|t| t.is_pinned() || t.is_settled())
    };
    let press_both = |rt: &mut Runtime<AppState>| {
        command(rt, 'p', true);
        command(rt, 's', true);
    };
    let start = || {
        let (mut state, sent) = live();
        state.thread_by_id_mut(MAIN).unwrap().pinned_at = None;
        (runtime(state), sent)
    };

    let (mut rt, _sent) = start();
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Usage));
    settle(&mut rt);
    press_both(&mut rt);
    assert!(!changed(&rt), "not from another page");

    let (mut rt, _sent) = start();
    rt.update(|s, _| {
        s.auth_session.authenticated = true;
        s.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
        s.auth_session.permissions = None;
    });
    press_both(&mut rt);
    assert!(!changed(&rt), "not with read access");

    let (mut rt, _sent) = start();
    command(&mut rt, 'p', true);
    assert!(rt.state.thread_by_id(MAIN).unwrap().is_pinned());
    command(&mut rt, 's', true);
    assert!(rt.state.thread_by_id(MAIN).unwrap().is_settled());
}

#[test]
fn drafts_are_put_aside_without_telling_the_server() {
    let (mut state, sent) = live();
    state.draft_threads.insert(OTHER.to_owned());
    forget(&sent);
    state.snooze_thread_preset(OTHER, "1h");
    assert!(state.thread_by_id(OTHER).unwrap().is_snoozed());
    state.unsnooze_thread(OTHER);
    state.set_thread_settled(OTHER, true);
    assert!(state.thread_by_id(OTHER).unwrap().is_settled());
    let told = commands(&sent).into_iter().any(|cmd| {
        matches!(
            cmd,
            ClientCommand::ChangeThread { .. }
        )
    });
    assert!(!told);
}

#[test]
fn settling_a_group_is_settling_each_of_its_threads() {
    let (mut state, sent) = live();
    split_group(&mut state);
    let ids = state.group_member_ids("grp");
    // Kept in the inbox by hand, which a plain `settled_at` would not outweigh.
    for id in &ids {
        let thread = state.thread_by_id_mut(id).unwrap();
        thread.settled_override = Some("active".into());
        thread.snoozed_until = Some("2030-01-01T00:00:00Z".into());
    }
    state.select_thread(ids[0].clone());
    forget(&sent);
    state.toggle_settle_group("grp");
    for id in &ids {
        let thread = state.thread_by_id(id).unwrap();
        assert!(thread.is_settled() && !thread.is_snoozed(), "{id}");
    }
    assert!(!ids.contains(state.selected_thread.as_ref().unwrap()), "the selection moves on");
    let settled = commands(&sent)
        .into_iter()
        .filter(|c| matches!(c, ClientCommand::ChangeThread { change: ThreadChange::Settle, .. }))
        .count();
    assert_eq!(settled, 2);
}

#[test]
fn a_snooze_is_offered_wherever_it_would_hold() {
    let mut state = AppState::new_with_fixtures();
    let can = |s: &AppState, id: &str| s.can_snooze_thread(s.thread_by_id(id).unwrap());
    assert!(can(&state, OTHER));
    assert!(!can(&state, WAITING), "an approval would wake it");
    state.snooze_thread_preset(WAITING, "1h");
    assert!(!state.thread_by_id(WAITING).unwrap().is_snoozed());
    assert!(state.notice_banner.is_some(), "and says why");
    state.set_thread_settled(OTHER, true);
    assert!(!can(&state, OTHER));
}

// The right panel

#[test]
fn a_threads_right_panel_stays_off_other_pages() {
    for maximized in [false, true] {
        let mut state = AppState::new_with_fixtures();
        state.open_right_panel_files();
        if maximized {
            state.toggle_right_panel_maximized();
        }
        let mut rt = runtime(state);
        assert!(rt.find("right-panel-root").is_some());
        for (tab, page) in [
            (WorkspaceTab::Usage, "usage-workspace"),
            (WorkspaceTab::Automations, "automations-workspace"),
        ] {
            rt.update(move |s, _| s.switch_tab(tab));
            settle(&mut rt);
            assert!(rt.find(page).is_some(), "{page}, maximized {maximized}");
            assert!(rt.find("right-panel-root").is_none(), "{page}, maximized {maximized}");
            assert!(rt.find("inspector-toggle").is_none());
        }
        rt.update(|s, _| s.switch_tab(WorkspaceTab::Chat));
        settle(&mut rt);
        assert!(rt.find("right-panel-root").is_some(), "it is where it was left");
        assert_eq!(rt.state.is_right_panel_maximized(), maximized);

        // Asking for it from there goes to it (`⌥⌘B`, matching Electron `rightPanel.toggle`).
        rt.update(|s, _| s.switch_tab(WorkspaceTab::Usage));
        settle(&mut rt);
        command(&mut rt, '\\', false);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Usage, "⌘\\ no longer toggles right panel");
        rt.key(key_ev(Key::Command('b'), true, false, true));
        settle(&mut rt);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
        assert!(rt.state.is_right_panel_open());
    }
}

// Pasting

fn picture() -> rune::ClipboardContent {
    let image = rune::ClipboardImage::from_rgba(1, 1, &[255, 0, 0, 255]).unwrap();
    rune::ClipboardContent::new("").with_image(image)
}

#[test]
fn pictures_only_land_in_a_composer_that_is_on_screen() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| s.switch_tab(WorkspaceTab::Usage));
    settle(&mut rt);
    rt.paste_content(picture());
    settle(&mut rt);
    assert!(rt.state.composer_attachments.is_empty());

    rt.update(|s, _| s.switch_tab(WorkspaceTab::Chat));
    settle(&mut rt);
    rt.paste_content(picture());
    settle(&mut rt);
    assert_eq!(rt.state.composer_attachments.len(), 1);
}

#[test]
fn a_picture_pasted_in_a_side_chat_stays_out_of_the_main_chat() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| s.start_side_chat(None));
    settle(&mut rt);
    let side = rt.state.active_right_panel_side_chat_id().unwrap().to_owned();
    rt.update(move |_, tx| tx.focus(format!("side-chat-input/{side}"), false));
    settle(&mut rt);
    let files = [std::path::PathBuf::from("/nowhere/notes.txt")];
    for content in [picture(), rune::ClipboardContent::new("notes.txt").with_files(files)] {
        rt.update(|s, _| s.clear_notice_banner());
        rt.paste_content(content);
        settle(&mut rt);
        assert!(rt.state.composer_attachments.is_empty());
        assert!(rt.state.notice_banner.as_deref().is_some_and(|n| n.contains("Side chats")));
    }
}

// Pairing

#[test]
fn a_pairing_code_needs_a_server_and_the_right_to_make_one() {
    let (mut state, sent) = live();
    forget(&sent);
    state.auth_session.authenticated = true;
    state.auth_session.scopes = Some(vec!["orchestration:operate".to_owned()]);
    state.auth_session.permissions = None;
    state.pairing_label_input = TextEdit::new("Phone");
    let asked = |sent: &Receiver<ClientCommand>| {
        sent.try_iter().any(|c| matches!(c, ClientCommand::CreatePairingCredential { .. }))
    };
    state.create_pairing_code();
    assert!(!asked(&sent) && state.last_created_pairing.is_none());
    assert_eq!(state.pairing_label_input.text, "Phone");

    // A real app that is offline has no code to give, not even a made-up one.
    state.auth_session = AuthSessionState::default();
    state.connection = ConnectionState::Disconnected;
    state.create_pairing_code();
    assert!(!asked(&sent) && state.last_created_pairing.is_none());

    state.connection = connected_state();
    state.create_pairing_code();
    assert!(asked(&sent) && state.last_created_pairing.is_none());

    let mut demo = AppState::new_with_fixtures();
    demo.create_pairing_code();
    assert!(demo.last_created_pairing.is_some());
}

// Answering from any thread

#[test]
fn a_secret_goes_to_the_thread_that_asked_and_is_kept_until_it_arrives() {
    let (mut state, sent) = live();
    write(&mut state, "Half a thought");
    state.secret_inputs.insert("w-secret".to_owned(), TextEdit::new("hunter2"));
    forget(&sent);
    let key = request(WAITING, "w-secret");
    let status = |s: &AppState| {
        s.timelines[WAITING].iter().find_map(|item| match item {
            TimelineItem::SecretRequest(req) if req.id == "w-secret" => Some(req.status.clone()),
            _ => None,
        })
    };

    state.submit_secret_request(key.clone());
    state.submit_secret_request(key.clone());
    let answers: Vec<_> = sent
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AnswerSecretRequest { key, answer } => Some((key, answer)),
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        [(
            key.clone(),
            crate::client::SecretRequestAnswer::Single("hunter2".to_owned())
        )],
        "once, to its own thread"
    );
    assert_eq!(status(&state).as_deref(), Some("pending"), "not saved until the server says so");

    let finished = |result| ClientEvent::RuntimeResponseFinished { key: key.clone(), result };
    state.apply_event(finished(Err("The vault is locked.".to_owned())));
    assert!(state.error_banner.as_deref().is_some_and(|e| e.contains("The vault is locked.")));
    assert_eq!(state.secret_inputs["w-secret"].text, "hunter2", "it can be sent again");
    assert_eq!(status(&state).as_deref(), Some("pending"));

    state.submit_secret_request(key.clone());
    state.apply_event(finished(Ok(())));
    assert!(!state.secret_inputs.contains_key("w-secret"));
    assert_eq!(status(&state).as_deref(), Some("saved"));
    assert_eq!(state.selected_thread.as_deref(), Some(MAIN));
    assert!(state.composer.text.contains("Half a thought"));
}

#[test]
fn feedback_goes_to_the_thread_that_asked() {
    let (mut state, sent) = live();
    state.timelines.insert(
        OTHER.to_owned(),
        vec![TimelineItem::FeedbackRequest {
            id: "fb".to_owned(),
            summary: "The relay drops".to_owned(),
            status: "pending".to_owned(),
        }],
    );
    forget(&sent);
    let key = request(OTHER, "fb");
    // The selected thread has no such request.
    state.answer_feedback_request(request(MAIN, "fb"), true);
    assert!(commands(&sent).is_empty());

    state.answer_feedback_request(key.clone(), true);
    assert!(sent.try_iter().any(|c| {
        matches!(c, ClientCommand::AnswerFeedbackRequest { key: to, send: true } if to == key)
    }));
    let pending = |s: &AppState| {
        matches!(&s.timelines[OTHER][0], TimelineItem::FeedbackRequest { status, .. } if status == "pending")
    };
    assert!(pending(&state));
    state.apply_event(ClientEvent::RuntimeResponseFinished { key, result: Ok(()) });
    assert!(!pending(&state));
}

#[test]
fn going_ahead_with_a_plan_leaves_the_draft_alone() {
    let (mut state, sent) = live();
    write(&mut state, "Half a thought");
    state.composer_attachments.push(ComposerAttachment {
        local_id: "a".to_owned(),
        kind: "file".to_owned(),
        name: "a.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 4,
        status: ComposerAttachmentStatus::Ready("att-a".to_owned()),
        preview: None,
        raw_bytes: None,
    });
    state.thread_by_id_mut(PLANNED).unwrap().interaction_mode = "plan".to_owned();
    forget(&sent);
    let messages = |sent: &Receiver<ClientCommand>| -> Vec<(String, usize)> {
        sent.try_iter()
            .filter_map(|c| match c {
                ClientCommand::SendMessage { thread_id, draft, .. } => {
                    Some((thread_id, draft.attachments.len()))
                }
                _ => None,
            })
            .collect()
    };

    let streaming = |state: &mut AppState, on: bool| {
        for item in state.timelines.get_mut(PLANNED).unwrap() {
            if let TimelineItem::ProposedPlan { streaming, .. } = item {
                *streaming = on;
            }
        }
    };
    streaming(&mut state, true);
    state.implement_proposed_plan(PLANNED, "d-plan");
    assert!(messages(&sent).is_empty(), "not while the plan is still being written");
    streaming(&mut state, false);
    state.implement_proposed_plan(PLANNED, "d-plan");
    assert_eq!(messages(&sent), [(PLANNED.to_owned(), 0)]);
    assert_eq!(state.thread_by_id(PLANNED).unwrap().interaction_mode, "default");
    assert_eq!(state.selected_thread.as_deref(), Some(MAIN));
    assert!(state.composer.text.contains("Half a thought"));
    assert_eq!(state.composer_attachments.len(), 1);
}

#[test]
fn a_quote_goes_to_the_composer_of_the_thread_it_is_from() {
    let mut rt = runtime(AppState::new_with_fixtures());
    rt.update(|s, _| {
        write(s, "Half a thought");
        s.start_side_chat(None);
    });
    settle(&mut rt);
    let side = rt.state.active_right_panel_side_chat_id().unwrap().to_owned();
    let from = side.clone();
    rt.update(move |s, tx| s.quote_text_into_thread(&from, "It drops the ack", tx));
    settle(&mut rt);
    assert!(rt.state.side_chat_composers[&side].text.contains("It drops the ack"));
    assert_eq!(rt.state.composer.text.trim(), "Half a thought");
}

#[test]
fn escape_only_arms_for_the_visible_run_and_an_empty_composer() {
    let (mut state, sent) = live();
    state.active_thread_mut().unwrap().status = "running".into();
    let escape =
        |s: &mut AppState| handle_key(s, &KeyEvent::from(Key::Escape), &mut rune::Tx::default());
    for tab in [WorkspaceTab::PullRequests, WorkspaceTab::Automations, WorkspaceTab::Usage] {
        state.active_tab = tab;
        escape(&mut state);
        escape(&mut state);
        assert!(!state.esc_stop_armed());
    }
    state.active_tab = WorkspaceTab::Chat;
    state.open_thread_find();
    assert!(escape(&mut state));
    assert!(!state.thread_find_open && !state.esc_stop_armed());
    state.search.focused = true;
    state.search_history_open = true;
    assert!(escape(&mut state));
    assert!(!state.search_history_open && !state.esc_stop_armed());
    state.search.focused = false;
    state.model_picker_open = true;
    assert!(escape(&mut state));
    assert!(!state.model_picker_open && !state.esc_stop_armed());
    state.side_chat_composer_mut(OTHER).focused = true;
    escape(&mut state);
    assert!(!state.esc_stop_armed());
    state.side_chat_composer_mut(OTHER).focused = false;
    state.composer_context_threads.push(("env".into(), OTHER.into(), "ref".into()));
    escape(&mut state);
    assert!(!state.esc_stop_armed());
    state.composer_context_threads.clear();
    state.auth_session.authenticated = true;
    state.auth_session.scopes = Some(vec!["orchestration:read".into()]);
    state.auth_session.permissions = None;
    escape(&mut state);
    assert!(!state.esc_stop_armed());
    state.auth_session.authenticated = false;

    assert!(escape(&mut state));
    assert!(state.esc_stop_armed());
    state.active_thread_mut().unwrap().active_run_id = Some("another-run".into());
    assert!(escape(&mut state));
    assert!(state.esc_stop_armed());
    let mut tx = rune::Tx::default();
    assert!(state.poll_esc_stop(Instant::now() + Duration::from_secs(2), &mut tx));
    assert!(!state.esc_stop_armed());
    escape(&mut state);
    write(&mut state, "pending");
    assert!(state.poll_esc_stop(Instant::now(), &mut tx));
    write(&mut state, "");
    escape(&mut state);
    state.active_thread_mut().unwrap().status = "idle".into();
    assert!(state.poll_esc_stop(Instant::now(), &mut tx));
    state.active_thread_mut().unwrap().status = "running".into();
    escape(&mut state);
    state.select_thread(OTHER.into());
    assert!(!state.esc_stop_armed());
    assert!(!sent.try_iter().any(|c| matches!(c, ClientCommand::StopThread(_))));
}

#[test]
fn escape_hint_ignores_key_repeat_and_the_stop_button_is_immediate() {
    let (mut state, sent) = live();
    state.active_thread_mut().unwrap().status = "running".into();
    let mut rt = runtime(state);
    rt.update(|_, tx| tx.focus("composer-input", false));
    settle(&mut rt);
    rt.repeat_key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.esc_stop_armed());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.esc_stop_armed(), "a focused composer gets the first press");
    assert!(rt.find("composer-esc-stop-hint").is_some());
    rt.repeat_key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!sent.try_iter().any(|c| matches!(c, ClientCommand::StopThread(_))));
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.esc_stop_armed());
    assert!(sent.try_iter().any(|c| matches!(c, ClientCommand::StopThread(id) if id == MAIN)));
    click(&mut rt, "composer-send");
    assert!(sent.try_iter().any(|c| matches!(c, ClientCommand::StopThread(id) if id == MAIN)));
}

#[test]
fn dismiss_waits_for_acknowledgement_and_keeps_partial_answers_on_failure() {
    let (mut state, sent) = live();
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request", "id": "ask", "requestId": "req",
            "status": "waiting", "responseMode": "message",
            "questions": [{"id": "q", "header": "Tests", "question": "Which tests?"}]
        }),
        &[],
    )
    .unwrap();
    state.timelines.insert(MAIN.into(), vec![item]);
    let key = state.active_pending_user_input().unwrap().0;
    state.pending_question_custom_edit_mut(key.clone(), "q".into(), "my answer".into());
    let mut rt = runtime(state);
    click(&mut rt, "composer-ui-dismiss");
    assert!(shows_text(&rt, "Dismissing…"));
    assert!(rt.state.active_pending_user_input().is_some());
    rt.state.dismiss_pending_user_input(key.clone());
    assert_eq!(
        sent.try_iter().filter(|c| matches!(c, ClientCommand::DismissUserInput { .. })).count(),
        1
    );
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished {
            key: key.clone(),
            result: Err("Server refused".into()),
        })
    });
    settle(&mut rt);
    assert!(rt.state.error_banner.as_deref().unwrap().contains("Server refused"));
    assert_eq!(&*rt.state.pending_question_custom_edit(&key, "q").text, "my answer");
    click(&mut rt, "composer-ui-dismiss");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::RuntimeResponseFinished { key: key.clone(), result: Ok(()) })
    });
    settle(&mut rt);
    assert!(rt.state.active_pending_user_input().is_none());
    assert!(rt.state.pending_question_custom_edit(&key, "q").text.is_empty());
    assert!(rt.state.error_banner.is_none());
}

#[test]
fn guest_share_requires_access_write_and_confirms_before_creating_or_revoking() {
    let (mut state, sent) = live();
    // Without `access:write`, guest sharing cannot even open the confirmation dialog.
    state.auth_session.authenticated = true;
    state.auth_session.scopes = Some(vec![
        "orchestration:read".to_owned(),
        "orchestration:operate".to_owned(),
    ]);
    state.auth_session.permissions = None;
    state.ask_guest_share_for_thread(MAIN);
    assert!(state.pending_guest_share.is_none());
    assert!(commands(&sent).is_empty());

    // With `access:write`, opening asks for confirmation before creating a link.
    state.auth_session.scopes = Some(vec![
        "orchestration:read".to_owned(),
        "orchestration:operate".to_owned(),
        "access:write".to_owned(),
    ]);
    let mut rt = runtime(state);
    rt.update(|s, _| s.ask_guest_share_for_thread(MAIN));
    settle(&mut rt);
    assert!(rt.find("confirm-guest-share-create").is_some());
    assert!(commands(&sent).is_empty(), "opening the dialog must not create a link");

    click(&mut rt, "confirm-guest-share-create");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::CreateGuestShare(id) if id == MAIN))
    );
    rt.update(|s, _| {
        s.apply_event(ClientEvent::GuestShareCreated {
            thread_id: MAIN.to_owned(),
            result: Ok(crate::protocol::GuestShareResult {
                url: "https://example.t3.codes/guest?share=abc".to_owned(),
            }),
        })
    });
    settle(&mut rt);
    assert!(rt.find("confirm-guest-share-url").is_some());
    assert!(rt.find("confirm-guest-share-copy").is_some());

    // Revoking must wait for server acknowledgement instead of clearing optimistically.
    click(&mut rt, "confirm-guest-share-revoke");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::CloseGuestShare(id) if id == MAIN))
    );
    assert_eq!(rt.state.guest_share_url(MAIN), Some("https://example.t3.codes/guest?share=abc"));
    assert!(rt.state.revoking_guest_shares.contains(MAIN));
    assert!(rt.state.notice_banner.as_deref() != Some("Guest share link revoked"));

    // A rejected revoke keeps the URL and lets the user retry.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::GuestShareClosed {
            thread_id: MAIN.to_owned(),
            result: Err("Server rejected revoke".to_owned()),
        })
    });
    settle(&mut rt);
    assert_eq!(rt.state.guest_share_url(MAIN), Some("https://example.t3.codes/guest?share=abc"));
    assert!(rt.find("confirm-guest-share-revoke").is_some());

    // Only an acknowledged close clears the URL and dialog.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::GuestShareClosed {
            thread_id: MAIN.to_owned(),
            result: Ok(()),
        })
    });
    settle(&mut rt);
    assert!(rt.state.guest_share_url(MAIN).is_none());
    assert!(rt.state.pending_guest_share.is_none());
}

#[test]
fn guest_share_ignores_unrelated_errors_and_survives_same_server_reconnect() {
    let (mut state, _sent) = live();
    state.ask_guest_share_for_thread(MAIN);
    state.confirm_create_guest_share();
    assert!(state.pending_guest_share.as_ref().unwrap().creating);
    state.apply_event(ClientEvent::Error("Couldn't rename the thread".into()));
    let p = state.pending_guest_share.as_ref().unwrap();
    assert!(p.creating && p.error.is_none());

    state.apply_event(ClientEvent::GuestShareCreated {
        thread_id: MAIN.to_owned(),
        result: Ok(crate::protocol::GuestShareResult {
            url: "https://example.t3.codes/guest?share=keep".to_owned(),
        }),
    });
    let descriptor = state.environment.clone();
    state.apply_event(ClientEvent::Connected {
        base_url: "http://127.0.0.1:3773".into(),
        bearer_token: "t".into(),
        descriptor: Box::new(descriptor),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    });
    assert_eq!(state.guest_share_url(MAIN), Some("https://example.t3.codes/guest?share=keep"));

    state.apply_event(ClientEvent::SessionRevoked("gone".into()));
    assert!(state.pending_guest_share.is_none());
}

#[test]
fn pending_question_digit_and_option_digit_shortcuts_select_options() {
    let (mut state, _sent) = live();
    let opts: Vec<_> = (1..=9)
        .map(|i| serde_json::json!({"label": format!("o{i}"), "value": format!("o{i}")}))
        .collect();
    let qs: Vec<_> = (0..3)
        .map(|i| {
            serde_json::json!({
                "id": format!("q{i}"),
                "header": "Mode",
                "question": "Pick a mode",
                "multiSelect": false,
                "options": opts
            })
        })
        .collect();
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "user_input_request",
            "id": "ask-opts",
            "requestId": "req-opts",
            "status": "pending",
            "questions": qs
        }),
        &[],
    )
    .unwrap();
    state.timelines.insert(MAIN.into(), vec![item]);
    let key = state.active_pending_user_input().unwrap().0;
    let mut rt = runtime(state);

    // Unfocused: plain `2` selects option 2 once; OS key repeat must NOT answer later questions.
    rt.update(|s, _| s.composer.focused = false);
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Text("2".into())));
    for _ in 0..4 {
        rt.repeat_key(KeyEvent::from(Key::Text("2".into())));
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt);
    assert!(rt.state.composer.text.is_empty());
    assert_eq!(
        rt.state.runtime_requests.drafts.get(&key).map_or(0, |m| m.len()),
        1
    );
    assert!(
        rt.state
            .runtime_requests
            .drafts
            .get(&key)
            .and_then(|m| m.get("q0"))
            .is_some_and(|d| d.selected("o2"))
    );

    // Non-US Option character without matching physical key must not select the wrong US option.
    let mut german_opt3 = KeyEvent::from(Key::Text("¶".into()));
    german_opt3.mods.alt = true;
    rt.key(german_opt3);
    settle(&mut rt);
    assert!(
        rt.state
            .runtime_requests
            .drafts
            .get(&key)
            .and_then(|m| m.get("q1"))
            .is_none()
    );

    // Focused in main composer during IME preedit: Option+1 must not select an option.
    click(&mut rt, "composer-input");
    rt.ime(rune::Ime::Preedit("に".into(), None, vec![]));
    settle(&mut rt);
    let mut opt1_ime = KeyEvent::from(Key::Text("¡".into()));
    opt1_ime.mods.alt = true;
    rt.key_with(opt1_ime, rune::PhysicalKeyCode::Digit1, Some('1'));
    settle(&mut rt);
    assert!(
        rt.state
            .runtime_requests
            .drafts
            .get(&key)
            .and_then(|m| m.get("q1"))
            .is_none()
    );
    rt.ime(rune::Ime::Preedit(String::new(), None, vec![]));
    rt.update(|s, _| s.composer = crate::composer_md::new_edit(""));
    settle(&mut rt);

    // Focused in main composer without IME: physical Option+5 (`[` on German Mac) selects option 5
    // without inserting `[` into the composer.
    click(&mut rt, "composer-input");
    let mut opt5 = KeyEvent::from(Key::Text("[".into()));
    opt5.mods.alt = true;
    rt.key_with(opt5, rune::PhysicalKeyCode::Digit5, Some('5'));
    settle(&mut rt);
    assert_eq!(&*rt.state.composer.text, "");
    assert!(
        rt.state
            .runtime_requests
            .drafts
            .get(&key)
            .and_then(|m| m.get("q1"))
            .is_some_and(|d| d.selected("o5"))
    );
}

#[test]
fn link_and_handoff_requests_offer_decline_and_clear_guidance() {
    let (mut state, sent) = live();
    let link_item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "link_request",
            "id": "lnk-1",
            "reason": "Run tests on staging",
            "label": "staging",
            "linkStatus": "pending"
        }),
        &[],
    )
    .unwrap();
    let handoff_item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "handoff_request",
            "id": "ho-1",
            "label": "staging",
            "continuationPrompt": "Continue there",
            "handoffStatus": "pending"
        }),
        &[],
    )
    .unwrap();
    state.timelines.insert(MAIN.into(), vec![link_item, handoff_item]);
    let mut rt = runtime(state);
    assert!(rt.find("link-decline/lnk-1").is_some());
    assert!(rt.find("handoff-decline/ho-1").is_some());

    // Link decline requires `access:write` alone (not `orchestration:operate`), and losing
    // `access:write` updates the memoized timeline button to disabled.
    let mut sess = rt.state.auth_session.clone();
    sess.scopes = Some(vec!["orchestration:read".into(), "access:write".into()]);
    sess.permissions = None;
    rt.update(|s, _| s.apply_event(ClientEvent::SessionLoaded(sess)));
    settle(&mut rt);
    click(&mut rt, "link-decline/lnk-1");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::DeclineLinkRequest { key } if key.request_id == "lnk-1"
    )));

    // Restore full scopes to test handoff decline too.
    let mut full = rt.state.auth_session.clone();
    full.scopes = Some(vec![
        "orchestration:read".into(),
        "orchestration:operate".into(),
    ]);
    rt.update(|s, _| s.apply_event(ClientEvent::SessionLoaded(full)));
    settle(&mut rt);
    let link_disabled = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("link-decline/lnk-1"))
        .map(|e| e.disabled);
    assert_eq!(link_disabled, Some(true));
    click(&mut rt, "handoff-decline/ho-1");
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::DeclineHandoffRequest { key } if key.request_id == "ho-1"
    )));
}

#[test]
fn popout_approval_is_isolated_from_main_window_modals_and_input() {
    let (mut state, _sent) = live();
    let item = TimelineItem::from_turn_item_value(
        &serde_json::json!({
            "type": "approval_request",
            "id": "apr-1",
            "requestId": "req-apr-1",
            "requestKind": "command",
            "prompt": "cargo test",
            "status": "pending"
        }),
        &[],
    )
    .unwrap();
    state.timelines.insert(OTHER.into(), vec![item]);
    let key = crate::client::RuntimeKey {
        thread_id: OTHER.to_owned(),
        request_id: "req-apr-1".to_owned(),
    };
    state.open_modal(ActiveModal::Settings);
    state.set_error_banner("Popout visible error");

    // Opening approval review inside the pop-out must not touch main's active_modal.
    let mut pop_rt = Runtime::new(
        state,
        crate::ui::popout::popout_thread_view,
        (760.0, 680.0),
        Env::new(true, 1.0),
    );
    pop_rt.set_window_key(Some(&crate::ui::popout::popout_window_key(OTHER)));
    settle(&mut pop_rt);
    pop_rt.update(|s, tx| s.review_approval_in_window(key.clone(), tx));
    settle(&mut pop_rt);

    assert_eq!(pop_rt.state.active_modal, ActiveModal::Settings);
    assert!(pop_rt.find("review-command").is_some());
    assert!(pop_rt.find("approve/req-apr-1").is_some());
    assert!(shows_text(&pop_rt, "Command approval"));
    assert!(pop_rt.find("banner-error").is_some());

    // Closing Settings in main leaves the pop-out review intact; composer & terminal work in main.
    pop_rt.state.active_modal = ActiveModal::None;
    assert!(!pop_rt.state.has_blocking_modal());
    assert!(pop_rt.state.is_chat_composer_on_screen());
    let mut tx = rune::Tx::default();
    pop_rt.state.ask_delete(DeleteTarget::Thread(MAIN.into()), &mut tx);
    pop_rt.key(KeyEvent::from(Key::Escape));
    settle(&mut pop_rt);
    assert!(pop_rt.find("review-command").is_none());
    assert!(
        pop_rt.state.pending_delete.is_some(),
        "Escape in pop-out must not discard main's delete prompt"
    );
}

#[test]
fn unsaved_work_guards_tasks_git_notes_partial_answers_and_direct_quit() {
    let (mut state, _sent) = live();
    state.persisted.quit_confirmation_mode = crate::storage::QuitConfirmationMode::Direct;
    state.composer = crate::composer_md::new_edit("unsent draft");
    assert_ne!(
        state.quit_mode(),
        crate::storage::QuitConfirmationMode::Direct,
        "Direct quit must confirm when an unsent draft would be lost"
    );

    let (mut state, _sent) = live();
    let task = state.scheduled_tasks.first().unwrap().clone();
    let mut form = crate::app::automations::TaskForm::for_task(&task);
    form.prompt = TextEdit::new("rewritten prompt");
    state.new_task = form;
    state.disconnect_from_server();
    assert!(state.disconnect_prompt().is_some());

    let (mut state, _sent) = live();
    state.commit_message = TextEdit::new("feat: keep me");
    state.disconnect_from_server();
    assert!(state.disconnect_prompt().is_some());
}

#[test]
fn pr_prefill_stashes_existing_draft_and_merge_confirm_invalidates_on_head_change() {
    let (mut state, _sent) = live();
    state.composer = crate::composer_md::new_edit("my careful reply");
    state.prefill_composer("Fix CI on PR #42".to_owned());
    assert_eq!(&*state.composer.text, "Fix CI on PR #42");
    assert_eq!(state.composer_stashes.len(), 1);
    assert_eq!(state.composer_stashes[0].content.markdown, "my careful reply");

    // Merge confirmation must invalidate if the PR's head SHA changes before the second click.
    let pr = state
        .pull_requests
        .iter()
        .find(|p| p.state.eq_ignore_ascii_case("open"))
        .unwrap()
        .clone();
    state.open_pull_request_entry(&pr);
    let key = state.active_pr_view.as_ref().unwrap().key.clone();
    if let Some(view) = state.active_pr_view.as_mut() {
        let mut detail = view.detail.take().unwrap_or_default();
        detail.state = "open".to_owned();
        detail.head_sha = Some("sha-old".to_owned());
        view.detail = Some(detail);
    }
    state.confirm_or_merge_active_pr();
    assert!(state.pr_confirm_merge.is_some());
    if let Some(view) = state.active_pr_view.as_mut()
        && let Some(detail) = view.detail.as_mut()
    {
        detail.head_sha = Some("sha-new".to_owned());
    }
    let gate = state.pr_gate(&key).unwrap();
    let view = state.active_pr_view.as_ref().unwrap();
    assert!(!state.is_confirming_pr_merge(view, &gate));
}

#[test]
fn settings_access_lists_shared_threads_and_stops_sharing() {
    let (mut state, sent) = live();
    state.environment.capabilities.guest_share_list = Some(true);
    state.settings_tab = SettingsTab::Access;
    let mut rt = runtime(state);
    commands(&sent);

    rt.update(|s, _| s.open_modal(ActiveModal::Settings));
    settle(&mut rt);
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::ListGuestShares)),
        "opening Settings must fetch guestShare.list when supported"
    );

    rt.update(|s, _| {
        s.apply_event(ClientEvent::GuestSharesLoaded(Ok(vec![
            crate::protocol::GuestShareListEntry {
                thread_id: MAIN.to_owned(),
                share_id: "share-1".to_owned(),
                title: "Shared thread one".to_owned(),
                guest_name: Some("Alex".to_owned()),
            },
            crate::protocol::GuestShareListEntry {
                thread_id: "thr-relay-reconnect".to_owned(),
                share_id: "share-2".to_owned(),
                title: "Shared thread two".to_owned(),
                guest_name: None,
            },
        ])));
    });
    settle(&mut rt);

    assert!(rt.find(&format!("settings-shared-thread/{MAIN}")).is_some());
    assert!(rt.find(&format!("settings-stop-sharing/{MAIN}")).is_some());

    // Clicking "Stop sharing" dispatches CloseGuestShareById with the exact shareId.
    click(&mut rt, &format!("settings-stop-sharing/{MAIN}"));
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::CloseGuestShareById { thread_id, share_id }
            if thread_id == MAIN && share_id == "share-1"
    )));

    // Server ack removes the revoked entry from the list.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::GuestShareClosed {
            thread_id: MAIN.to_owned(),
            result: Ok(()),
        });
    });
    settle(&mut rt);
    assert!(rt.find(&format!("settings-shared-thread/{MAIN}")).is_none());

    // Clicking the remaining shared thread opens it and closes Settings.
    click(&mut rt, "settings-shared-thread-open/thr-relay-reconnect");
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("thr-relay-reconnect"));
}

#[test]
fn move_thread_workspace_and_worktree_ahead_and_branding() {
    let (mut state, sent) = live();
    state.environment.capabilities.thread_workspace_moves = Some(true);
    state.scratch_workspace_root = Some("/tmp/scratch".to_owned());
    let dest_project = state
        .projects
        .iter()
        .find(|p| p.id != state.thread_by_id(MAIN).unwrap().project_id && p.archived_at.is_none())
        .unwrap()
        .clone();

    let busy_thr = state.thread_by_id(MAIN).unwrap().clone();
    assert!(!state.can_move_thread_workspace(&busy_thr), "busy thread cannot be moved");
    if let Some(t) = state.thread_by_id_mut(MAIN) {
        t.status = "completed".to_owned();
        t.active_run_id = None;
    }
    let thr = state.thread_by_id(MAIN).unwrap().clone();
    assert!(state.can_move_thread_workspace(&thr));
    let dests = state.move_thread_destinations(&thr);
    assert!(dests.iter().any(|(id, _)| id.as_deref() == Some(dest_project.id.as_str())));
    assert!(dests.iter().any(|(id, label)| id.is_none() && label == "No project"));

    commands(&sent);
    state.move_thread_workspace(MAIN, Some(dest_project.id.clone()));
    assert!(commands(&sent).iter().any(|c| matches!(
        c,
        ClientCommand::MoveThreadWorkspace {
            thread_id,
            target: crate::client::ThreadMoveTarget::Project(pid),
            ..
        } if thread_id == MAIN && pid == &dest_project.id
    )));

    state.apply_event(ClientEvent::ThreadWorkspaceMoved {
        thread_id: MAIN.to_owned(),
        destination_label: dest_project.title.clone(),
        result: Ok((dest_project.id.clone(), dest_project.workspace_root.clone())),
    });
    assert_eq!(state.thread_by_id(MAIN).unwrap().project_id, dest_project.id);
    assert!(
        state
            .notice_banner
            .as_deref()
            .is_some_and(|m| m.contains("Thread moved"))
    );

    // createWorktreeAhead fires when typing on a draft thread with fastWorktreeCheckout + capability.
    state.environment.capabilities.create_worktree_ahead = Some(true);
    state.fast_worktree_checkout = true;
    state.new_thread_worktree = true;
    state.start_new_draft_thread_for_project(Some(dest_project.id.clone()), false);
    commands(&sent);
    state.composer = crate::composer_md::new_edit("Start building");
    state.maybe_prepare_worktree_ahead();
    assert!(
        commands(&sent).iter().any(|c| matches!(
            c,
            ClientCommand::CreateWorktreeAhead { cwd, .. } if cwd == &dest_project.workspace_root
        )),
        "typing in a worktree draft must trigger CreateWorktreeAhead"
    );

    // Disabled when fast_worktree_checkout is false.
    state.fast_worktree_checkout = false;
    commands(&sent);
    state.maybe_prepare_worktree_ahead();
    assert!(commands(&sent).is_empty());

    // Upstream provider/editor display branding sync.
    assert_eq!(crate::ui::theme::provider_display_name("githubCopilot"), "GitHub Copilot");
    assert_eq!(crate::ui::theme::provider_display_name("cursor"), "Grok Build");
    assert_eq!(crate::protocol::editor_display_label("cursor"), "Cursor");
}

#[test]
fn fold_background_updates_collapses_superseded_wake_replies_and_expands() {
    let (mut state, _sent) = live();
    let turn = vec![
        TimelineItem::UserMessage {
            id: "u1".into(),
            message_id: "m-u1".into(),
            text: "Watch the subagents".into(),
            attachments: Vec::new(),
            timestamp: "2026-12-26T10:00:00Z".into(),
            automation: None,
        },
        TimelineItem::AssistantMessage {
            id: "a0".into(),
            message_id: "m-a0".into(),
            text: "Launched two subagents and waiting for both.".into(),
            streaming: false,
            timestamp: "2026-12-26T10:00:05Z".into(),
            meta: None,
        },
        TimelineItem::Notice {
            id: "n1".into(),
            title: "Subagent 1 completed".into(),
            body: String::new(),
            is_error: false,
            is_subtle: true,
            source_kind: Some("subagent".into()),
            source_thread_id: None,
            source_environment_id: None,
        },
        TimelineItem::AssistantMessage {
            id: "a1".into(),
            message_id: "m-a1".into(),
            text: "Subagent 1 finished, still waiting on subagent 2.".into(),
            streaming: false,
            timestamp: "2026-12-26T10:01:00Z".into(),
            meta: None,
        },
        TimelineItem::Notice {
            id: "n2".into(),
            title: "Subagent 2 completed".into(),
            body: String::new(),
            is_error: false,
            is_subtle: true,
            source_kind: Some("subagent".into()),
            source_thread_id: None,
            source_environment_id: None,
        },
        TimelineItem::AssistantMessage {
            id: "a2".into(),
            message_id: "m-a2".into(),
            text: "Both subagents finished and all checks pass.".into(),
            streaming: false,
            timestamp: "2026-12-26T10:02:00Z".into(),
            meta: None,
        },
    ];
    let mask = crate::ui::timeline::select_folded_background_update_mask(&turn[1..]);
    assert_eq!(mask, vec![false, true, true, false, false]);

    if let Some(t) = state.thread_by_id_mut(MAIN) {
        t.status = "completed".to_owned();
        t.active_run_id = None;
        t.pending_background_tasks.clear();
    }
    state.timelines.insert(MAIN.to_owned(), turn);
    state.select_thread(MAIN.to_owned());
    let mut rt = runtime(state);
    assert!(rt.find("bg-update-toggle/bgu-n1").is_none(), "off by default");

    // Enabling fold_background_updates folds the superseded update and passes memo verification.
    rt.update(|s, _| s.toggle_fold_background_updates());
    settle(&mut rt);
    assert!(rt.find("bg-update-toggle/bgu-n1").is_some());

    // Clicking the disclosure expands the folded background update inline.
    click(&mut rt, "bg-update-toggle/bgu-n1");
    assert!(rt.state.expanded_work_groups.contains("bgu-n1"));
}

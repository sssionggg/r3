#![forbid(unsafe_code)]

//! Threads of the other saved servers, in one list with those of the open one.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::harness::{
    click, commands, connected_state, forget, live, pick_popup, popup_direct_item_ids, press,
    rect_of, right_click, runtime, says, settle, shows, shows_text,
};
use super::*;
use crate::app::Reach;
use crate::client::{AuthMode, ClientCommand, ConnectConfig};
use crate::protocol::{
    AuthSessionState, EnvironmentDescriptor, ProjectShell, ShellSnapshot, ThreadChange,
    ThreadGroup, ThreadShell,
};
use crate::t3_connect::PersistedCloudAccount;

type Rt = Runtime<AppState>;

const HOME: &str = "env-home";
const BUILD: &str = "env-build";

fn saved(id: &str, label: &str) -> SavedEnvironment {
    SavedEnvironment {
        id: id.to_owned(),
        label: label.to_owned(),
        base_url: format!("http://{id}.example.test"),
        bearer_token: format!("token-of-{id}"),
        managed_local: false,
        paired_over_https: false,
    }
}

fn way_to(id: &str) -> ConnectConfig {
    ConnectConfig {
        base_url: format!("http://{id}.example.test"),
        credential: format!("token-of-{id}"),
        auth_mode: AuthMode::BearerToken,
        expected_environment_id: Some(id.to_owned()),
        require_https: false,
    }
}

fn descriptor(id: &str, label: &str) -> EnvironmentDescriptor {
    let mut descriptor = EnvironmentDescriptor::disconnected();
    descriptor.environment_id = id.to_owned();
    descriptor.label = label.to_owned();
    descriptor.capabilities.thread_visited_tracking = Some(true);
    descriptor
}

fn project(id: &str, title: &str) -> ProjectShell {
    ProjectShell { id: id.to_owned(), title: title.to_owned(), ..Default::default() }
}

/// A thread that finished at `hour`, and was seen after that.
fn thread(id: &str, project: &str, title: &str, hour: u32) -> ThreadShell {
    let at = format!("2026-12-20T{hour:02}:00:00Z");
    ThreadShell {
        status: "completed".to_owned(),
        created_at: "2026-12-01T00:00:00Z".to_owned(),
        updated_at: at.clone(),
        latest_run_id: Some("run-1".into()),
        latest_run_completed_at: Some(at.into_boxed_str()),
        last_visited_at: Some("2026-12-21T00:00:00Z".into()),
        ..harness::test_thread(id, project, title)
    }
}

fn near() -> Vec<ThreadShell> {
    vec![
        thread("near-1", "p-site", "Shorter landing page", 10),
        thread("near-2", "p-site", "Broken footer links", 8),
    ]
}

fn far() -> Vec<ThreadShell> {
    vec![
        thread("far-1", "p-app", "Crash on launch", 9),
        thread("far-2", "p-app", "Upload the beta", 7),
    ]
}

fn list_of(projects: Vec<ProjectShell>, threads: Vec<ThreadShell>) -> ClientEvent {
    ClientEvent::ShellLoaded(ShellSnapshot { projects, threads, ..Default::default() })
}

fn connected_to(id: &str, label: &str) -> ClientEvent {
    ClientEvent::Connected {
        base_url: format!("http://{id}.example.test"),
        bearer_token: format!("token-of-{id}"),
        descriptor: Box::new(descriptor(id, label)),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    }
}

/// r3 with the home server open, and the build server saved as well.
fn at_home() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.environment = descriptor(HOME, "Home server");
    state.auth_session = AuthSessionState::default();
    state.persisted.saved_environments =
        vec![saved(HOME, "Home server"), saved(BUILD, "Build server")];
    state.projects = vec![project("p-site", "acme/site")].into();
    state.threads = near().into();
    state.persisted.thread_last_visited_at.clear();
    state.thread_completed_unseen.clear();
    state.select_thread("near-1".to_owned());
    state.sidebar.set_open(true);
    (state, sent)
}

/// The same, once the build server told its threads.
fn both() -> (Rt, Receiver<ClientCommand>) {
    both_from(at_home())
}

fn both_from((state, sent): (AppState, Receiver<ClientCommand>)) -> (Rt, Receiver<ClientCommand>) {
    let mut rt = runtime(state);
    join(&mut rt, BUILD, "Build server");
    say(&mut rt, BUILD, list_of(vec![project("p-app", "acme/app")], far()));
    forget(&sent);
    (rt, sent)
}

/// The server lets r3's follower in.
fn join(rt: &mut Rt, server: &str, label: &str) {
    say(rt, server, connected_to(server, label));
    say(rt, server, ClientEvent::SessionLoaded(AuthSessionState::default()));
}

/// The server's bridge says something.
fn say(rt: &mut Rt, server: &str, event: ClientEvent) {
    rt.state.other_servers.wires[server].1.send(event).expect("the server is followed");
    settle(rt);
}

fn patch(rt: &mut Rt, server: &str, thread: &str, patch: Value) {
    say(rt, server, ClientEvent::ThreadPatched { thread_id: thread.to_owned(), patch });
}

/// What the server's bridge was asked since the last look.
fn asked(rt: &Rt, server: &str) -> Vec<ClientCommand> {
    commands(&rt.state.other_servers.wires[server].0)
}

/// Whether r3 let go of the server's bridge.
fn is_let_go(rt: &Rt, server: &str) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        match rt.state.other_servers.wires[server].0.try_recv() {
            Err(TryRecvError::Disconnected) => return true,
            _ => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    false
}

fn reach(rt: &Rt, server: &str) -> Reach {
    rt.state.other_servers.get(server).expect("the server is followed").reach
}

fn far_key(thread: &str) -> String {
    format!("elsewhere/{BUILD}/{thread}")
}

/// These rows from top to bottom. All of them have to be there.
fn top_down<'a>(rt: &Rt, keys: &[&'a str]) -> Vec<&'a str> {
    let mut rows: Vec<(f32, &str)> = keys
        .iter()
        .map(|key| (rect_of(rt, key).unwrap_or_else(|| panic!("{key} is on screen")).1, *key))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, key)| key).collect()
}

fn hover(rt: &mut Rt, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
    rt.pointer_move(x, y);
    settle(rt);
}

fn search(rt: &mut Rt, query: &str) {
    click(rt, "thread-search");
    press(rt, Key::Text(query.into()));
}

fn account() -> PersistedCloudAccount {
    PersistedCloudAccount {
        client_token: "first".to_owned(),
        session_id: "sess".to_owned(),
        email: "dev@example.com".to_owned(),
        account_id: "acct-1".to_owned(),
    }
}

// Which servers are followed
// ---------------------------------------------------------------------------

#[test]
fn a_saved_server_is_followed_while_another_is_open() {
    let (state, sent) = at_home();
    let mut rt = runtime(state);
    let followed: Vec<&String> = rt.state.other_servers.wires.keys().collect();
    assert_eq!(followed, [BUILD], "the open one has its bridge already");
    let asked_for = asked(&rt, BUILD);
    let [ClientCommand::Connect(way)] = &asked_for[..] else { panic!("one way in") };
    assert!(*way == way_to(BUILD));
    assert_eq!(reach(&rt, BUILD), Reach::Connecting);
    join(&mut rt, BUILD, "Build server");
    say(&mut rt, BUILD, list_of(vec![project("p-app", "acme/app")], far()));
    assert_eq!(reach(&rt, BUILD), Reach::Live);
    assert!(shows(&rt, &far_key("far-1")) && shows(&rt, &far_key("far-2")));
    assert!(asked(&rt, BUILD).is_empty(), "nothing is asked for but the list");

    // It is a list and no more: the open thread, and what the server is asked, stay as they are.
    assert_eq!(rt.state.selected_thread.as_deref(), Some("near-1"));
    assert_eq!(rt.state.environment.environment_id, HOME);
    assert!(!commands(&sent).iter().any(|cmd| matches!(cmd, ClientCommand::Connect(_))));
}

#[test]
fn a_server_can_be_left_out_of_the_list() {
    let (mut rt, _sent) = both();
    click(&mut rt, "project-scope-trigger");
    let menu = rt.popup_menu().expect("the menu is open");
    assert!(popup_direct_item_ids(menu).ends_with(&["open-server", "server:env-build", "add-project"]));
    pick_popup(&mut rt, "server:env-build");
    assert_eq!(rt.state.other_servers.list().len(), 1, "hiding from sidebar must keep live pool connection");
    assert!(!shows(&rt, &far_key("far-1")));
    assert!(!is_let_go(&rt, BUILD));
    assert_eq!(rt.state.persisted.hidden_servers, [BUILD]);

    click(&mut rt, "project-scope-trigger");
    pick_popup(&mut rt, "server:env-build");
    assert!(rt.state.persisted.hidden_servers.is_empty());
    assert!(shows(&rt, &far_key("far-1")), "re-listing restores sidebar rows immediately without reconnect");

    // From one of its threads, too.
    right_click(&mut rt, &far_key("far-1"));
    pick_popup(&mut rt, "hide");
    assert_eq!(rt.state.persisted.hidden_servers, [BUILD]);
    assert!(!shows(&rt, &far_key("far-1")));

    // The classic list has no such menu, so the palette can do it as well.
    let has = |rt: &Rt, title: &str| rt.state.palette_items().iter().any(|item| item.title == title);
    command_palette(&mut rt);
    press(&mut rt, Key::Text("threads of build".into()));
    assert!(has(&rt, "List threads of Build server"));
    press(&mut rt, Key::Enter);
    assert!(rt.state.persisted.hidden_servers.is_empty());
    command_palette(&mut rt);
    press(&mut rt, Key::Text("threads of build".into()));
    assert!(has(&rt, "Hide threads of Build server"));
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.persisted.hidden_servers, [BUILD]);

    // A server that is removed and saved again starts over.
    rt.update(|s, _| s.remove_saved_environment(BUILD));
    assert!(rt.state.persisted.hidden_servers.is_empty());
    assert!(rt.state.server_choices().is_empty());
}

#[test]
fn servers_are_let_go_when_r3_disconnects_and_when_they_are_removed() {
    let (mut rt, _sent) = both();
    rt.update(|s, _| s.disconnect_from_server());
    settle(&mut rt);
    assert!(rt.state.other_servers.list().is_empty());
    assert!(is_let_go(&rt, BUILD));

    let (mut rt, _sent) = both();
    rt.update(|s, _| s.remove_saved_environment(BUILD));
    settle(&mut rt);
    assert!(rt.state.other_servers.list().is_empty());
    assert!(is_let_go(&rt, BUILD));
}

#[test]
fn r3s_own_server_is_followed_while_it_runs() {
    let (mut state, _sent) = at_home();
    state.persisted.saved_environments[1].managed_local = true;
    let mut rt = runtime(state);
    assert!(rt.state.other_servers.list().is_empty() && rt.state.server_choices().is_empty());
    rt.update(|s, _| s.local_server_url = Some(saved(BUILD, "").base_url));
    settle(&mut rt);
    assert_eq!(rt.state.other_servers.list().len(), 1);
    rt.update(|s, _| s.local_server_url = None);
    settle(&mut rt);
    assert!(rt.state.other_servers.list().is_empty());
}

#[test]
fn a_server_with_a_new_address_or_token_is_followed_there() {
    let (mut rt, _sent) = both();
    forget(&rt.state.other_servers.wires[BUILD].0);
    rt.update(|s, _| s.persisted.saved_environments[1].bearer_token = "renewed".to_owned());
    settle(&mut rt);
    let asked_for = asked(&rt, BUILD);
    let [ClientCommand::Connect(way)] = &asked_for[..] else { panic!("one way in") };
    assert_eq!(way.credential, "renewed");
    assert!(shows(&rt, &far_key("far-1")), "what is known of it stays meanwhile");
}

#[test]
fn a_t3_connect_server_that_was_opened_from_here_is_followed() {
    let (mut state, sent) = at_home();
    state.persisted.saved_environments.truncate(1);
    state.persisted.cloud_account = Some(account());
    let opened = &mut state.persisted.opened_connect_servers;
    opened.insert("env-studio".to_owned(), "Studio".to_owned());
    opened.insert("env-den".to_owned(), "Den".to_owned());
    opened.insert(HOME.to_owned(), "Home server".to_owned());
    let mut rt = runtime(state);
    let names: Vec<&str> = rt.state.other_servers.list().iter().map(|o| o.label.as_str()).collect();
    assert_eq!(names, ["Den", "Studio"]);
    let asked_for = asked(&rt, "env-den");
    let [ClientCommand::ConnectT3ConnectEnvironment { account, environment_id, .. }] = &asked_for[..]
    else {
        panic!("one way in")
    };
    assert_eq!((account.client_token.as_str(), environment_id.as_str()), ("first", "env-den"));

    // The account's token changes whenever a bridge renews it, and the one before is no good.
    for server in ["env-den", "env-studio"] {
        forget(&rt.state.other_servers.wires[server].0);
    }
    forget(&sent);
    let told = |sent: Vec<ClientCommand>| -> Vec<String> {
        let tokens = sent.into_iter().filter_map(|cmd| match cmd {
            ClientCommand::UseCloudToken(token) => Some(token),
            _ => None,
        });
        tokens.collect()
    };
    say(&mut rt, "env-den", ClientEvent::CloudAccountTokenRotated("second".to_owned()));
    assert_eq!(rt.state.persisted.cloud_account.as_ref().unwrap().client_token, "second");
    assert_eq!(told(commands(&sent)), ["second"]);
    assert_eq!(told(asked(&rt, "env-studio")), ["second"]);
    assert!(told(asked(&rt, "env-den")).is_empty());
    rt.update(|s, _| s.apply_event(ClientEvent::CloudAccountTokenRotated("third".to_owned())));
    assert!(told(commands(&sent)).is_empty());
    assert_eq!(told(asked(&rt, "env-den")), ["third"]);
    settle(&mut rt);
    assert!(
        !asked(&rt, "env-studio")
            .iter()
            .any(|cmd| matches!(cmd, ClientCommand::ConnectT3ConnectEnvironment { .. })),
        "it is the same account, so nobody starts over",
    );

    // Signed out, there is no way in any more.
    rt.update(|s, _| s.apply_event(ClientEvent::CloudSignedOut));
    settle(&mut rt);
    assert!(rt.state.other_servers.list().is_empty());
}

#[test]
fn servers_with_the_same_name_are_told_apart() {
    let (mut state, _sent) = at_home();
    let mut local = saved("env-local", "Laptop");
    local.base_url = "http://127.0.0.1:3773/".to_owned();
    state.persisted.saved_environments.push(local);
    state.persisted.cloud_account = Some(account());
    let opened = &mut state.persisted.opened_connect_servers;
    opened.insert("env-studio".to_owned(), "Laptop".to_owned());
    let mut rt = runtime(state);
    let names = |rt: &Rt| -> Vec<String> {
        rt.state.other_servers.list().iter().map(|o| o.label.clone()).collect()
    };
    assert_eq!(names(&rt), ["Build server", "Laptop (:3773)", "Laptop (T3 Connect)"]);
    let asked_for = asked(&rt, "env-studio");
    let [ClientCommand::ConnectT3ConnectEnvironment { label, .. }] = &asked_for[..] else {
        panic!("one way in")
    };
    assert_eq!(label, "Laptop", "its name is kept as it is");

    // A server can be renamed. The open one's name counts too.
    say(&mut rt, "env-local", connected_to("env-local", "Home server"));
    assert_eq!(names(&rt), ["Build server", "Home server (:3773)", "Laptop"]);
    assert_eq!(rt.state.persisted.saved_environments[2].label, "Home server");
    say(&mut rt, "env-studio", connected_to("env-studio", "Studio"));
    assert_eq!(names(&rt), ["Build server", "Home server (:3773)", "Studio"]);
    assert_eq!(rt.state.persisted.opened_connect_servers["env-studio"], "Studio");
    say(&mut rt, BUILD, connected_to(BUILD, "Home server"));
    assert_eq!(names(&rt)[0], "Home server (env-build.example.test)");
    assert_eq!(rt.state.server_choices()[0].label, names(&rt)[0]);
}

// What is known of them
// ---------------------------------------------------------------------------

#[test]
fn the_list_follows_what_the_server_says() {
    let (mut rt, _sent) = both();
    patch(&mut rt, BUILD, "far-1", json!({ "title": "Crash on every launch" }));
    assert!(shows_text(&rt, "Crash on every launch"));
    assert!(shows_text(&rt, "acme/app"));
    say(&mut rt, BUILD, ClientEvent::ProjectUpdated(Box::new(project("p-app", "acme/phone"))));
    assert!(shows_text(&rt, "acme/phone") && !shows_text(&rt, "acme/app"));

    let new = thread("far-3", "p-app", "Translate the settings", 11);
    say(&mut rt, BUILD, ClientEvent::ThreadUpdated(Box::new(new)));
    assert!(shows(&rt, &far_key("far-3")));
    patch(&mut rt, BUILD, "far-3", json!({ "archivedAt": "2026-12-21T00:00:00Z" }));
    assert!(!shows(&rt, &far_key("far-3")));
    say(&mut rt, BUILD, ClientEvent::ThreadRemoved("far-2".to_owned()));
    assert!(!shows(&rt, &far_key("far-2")));

    // A subagent's question shows on the thread it works for.
    let mut child = thread("far-sub", "p-app", "Look for the cause", 9);
    child.lineage = Some(Box::new(test_lineage("far-1", "subagent")));
    child.status = "waiting".to_owned();
    say(&mut rt, BUILD, ClientEvent::ThreadUpdated(Box::new(child)));
    assert!(!shows(&rt, &far_key("far-sub")) && !shows_text(&rt, "Approval"));
    let request = json!({ "id": "r1", "kind": "command" });
    patch(&mut rt, BUILD, "far-sub", json!({ "pendingRuntimeRequest": request }));
    assert!(shows_text(&rt, "Approval"));
}

#[test]
fn threads_of_all_servers_are_in_one_order() {
    let keys = ["thread/near-1", "elsewhere/env-build/far-1", "thread/near-2", "elsewhere/env-build/far-2"];
    let (mut rt, _sent) = both();
    assert_eq!(top_down(&rt, &keys), keys, "the latest first");
    // One that finished since goes to the top.
    patch(&mut rt, BUILD, "far-2", json!({ "latestRunCompletedAt": "2026-12-20T12:00:00Z" }));
    assert_eq!(top_down(&rt, &keys)[0], "elsewhere/env-build/far-2");

    // The pinned ones come first, the open server's before the others.
    patch(&mut rt, BUILD, "far-1", json!({ "pinnedAt": "2026-12-20T00:00:00Z" }));
    rt.update(|s, _| {
        s.thread_by_id_mut("near-2").unwrap().pinned_at = Some("2026-12-19T00:00:00Z".into());
    });
    settle(&mut rt);
    let pinned_first =
        ["thread/near-2", "elsewhere/env-build/far-1", "elsewhere/env-build/far-2", "thread/near-1"];
    assert_eq!(top_down(&rt, &keys), pinned_first);

    // Those of a group stay together.
    let (mut state, sent) = at_home();
    let group = ThreadGroup { id: "g".to_owned(), name: "Website".to_owned() };
    for thread in &mut state.threads {
        thread.group = Some(Box::new(group.clone()));
    }
    let (rt, _sent) = both_from((state, sent));
    let grouped =
        ["thread/near-1", "thread/near-2", "elsewhere/env-build/far-1", "elsewhere/env-build/far-2"];
    assert_eq!(top_down(&rt, &keys), grouped);
}

#[test]
fn the_shelves_hold_threads_of_all_servers() {
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.working_shelf_enabled = true;
        s.working_shelf_open = true;
        s.settled_shelf_open = true;
        s.snoozed_shelf_open = true;
        s.thread_by_id_mut("near-2").unwrap().settled_at = Some("2026-12-20T12:00:00Z".into());
    });
    patch(&mut rt, BUILD, "far-1", json!({ "settledAt": "2026-12-20T13:00:00Z" }));
    patch(&mut rt, BUILD, "far-2", json!({
        "status": "running", "activeRunId": "run-2", "latestRunCompletedAt": null,
        "latestRunStartedAt": "2026-12-20T13:00:00Z",
    }));
    let lists = rt.state.threads_elsewhere();
    let ids = |list: &[crate::app::ThreadElsewhere<'_>]| -> Vec<String> {
        list.iter().map(|it| it.thread.id.clone()).collect()
    };
    assert_eq!((ids(&lists.settled), ids(&lists.working)), (vec!["far-1".into()], vec!["far-2".into()]));
    assert!(lists.active.is_empty() && lists.pinned.is_empty() && lists.snoozed.is_empty());
    let settled = ["elsewhere/env-build/far-1", "thread/near-2"];
    assert_eq!(top_down(&rt, &settled), settled, "the one settled last comes first");
    assert!(shows(&rt, &far_key("far-2")));
    patch(&mut rt, BUILD, "far-1", json!({
        "settledAt": null, "snoozedUntil": "2099-01-01T00:00:00Z",
    }));
    assert_eq!(rt.state.threads_elsewhere().snoozed.len(), 1);
    assert!(shows(&rt, &far_key("far-1")));

    // One project of the open server is looked at, which no other server has.
    rt.update(|s, _| s.set_scoped_project(Some("p-site".to_owned())));
    settle(&mut rt);
    assert!(!shows(&rt, &far_key("far-1")) && !shows(&rt, &far_key("far-2")));
    assert!(shows(&rt, "thread/near-1"));
}

#[test]
fn a_server_that_is_away_keeps_its_threads_in_the_list() {
    let (mut rt, sent) = both();
    say(&mut rt, BUILD, ClientEvent::WsStatus(false));
    assert!(shows_text(&rt, "Build server · offline"));
    click(&mut rt, &far_key("far-1"));
    assert!(says(&rt, "Build server can’t be reached right now."));
    assert!(rt.state.connection.is_live() && commands(&sent).is_empty(), "the open one stays open");
    assert!(rt.state.pending_open_thread.is_none());
    hover(&mut rt, &far_key("far-1"));
    assert!(!shows(&rt, "elsewhere-settle/env-build/far-1"));
    say(&mut rt, BUILD, ClientEvent::WsStatus(true));
    assert!(shows_text(&rt, "Build server"));
}

#[test]
fn a_server_that_needs_the_user_shows_nothing_until_it_is_sorted_out() {
    let refusals = [
        (ClientEvent::SessionRevoked("expired".to_owned()), "sign in again"),
        (
            ClientEvent::ConnectApprovalPending {
                environment_id: BUILD.to_owned(),
                label: "Build server".to_owned(),
                verification_code: "123".to_owned(),
            },
            "needs approval",
        ),
        (
            ClientEvent::IdentityMismatch {
                base_url: "http://env-build.example.test".to_owned(),
                expected_id: BUILD.to_owned(),
                actual_id: "env-stranger".to_owned(),
                actual_label: "Stranger".to_owned(),
            },
            "changed",
        ),
    ];
    for (event, trouble) in refusals {
        let (mut rt, _sent) = both();
        say(&mut rt, BUILD, event);
        assert_eq!(reach(&rt, BUILD).trouble(), Some(trouble));
        assert!(!shows(&rt, &far_key("far-1")), "{trouble}");
        assert!(is_let_go(&rt, BUILD));
        assert_eq!(rt.state.active_modal, ActiveModal::None, "nothing is asked out of the blue");
        assert!(rt.state.pending_identity_mismatch.is_none());
        assert!(rt.state.connection.is_live());
        // The menu says it, as no thread does.
        let choice = rt.state.server_choices().pop().unwrap();
        assert_eq!(choice.reach.and_then(Reach::trouble), Some(trouble));
    }
}

#[test]
fn a_server_that_isnt_there_is_tried_again() {
    let (state, _sent) = at_home();
    let mut rt = runtime(state);
    say(&mut rt, BUILD, ClientEvent::Error("connection refused".to_owned()));
    assert_eq!(reach(&rt, BUILD), Reach::Offline);
    assert!(is_let_go(&rt, BUILD));
    assert!(rt.state.error_banner.is_none(), "it is no news that a server is off");
    // At once when the network is back, or else in a while.
    rt.update(|s, _| s.wake_other_servers());
    settle(&mut rt);
    assert!(matches!(&asked(&rt, BUILD)[..], [ClientCommand::Connect(_)]));
    assert_eq!(reach(&rt, BUILD), Reach::Connecting);

    // Once it was in, the bridge comes back by itself, and only has to be woken.
    join(&mut rt, BUILD, "Build server");
    say(&mut rt, BUILD, ClientEvent::Error("something small".to_owned()));
    assert_eq!(reach(&rt, BUILD), Reach::Live);
    rt.update(|s, _| s.wake_other_servers());
    assert!(matches!(&asked(&rt, BUILD)[..], [ClientCommand::WakeProbe]));
}

// What can be done with their threads
// ---------------------------------------------------------------------------

#[test]
fn picking_a_thread_opens_its_server_and_the_other_ones_stay_in_the_list() {
    let (mut rt, sent) = both();
    forget(&rt.state.other_servers.wires[BUILD].0);
    click(&mut rt, &far_key("far-1"));

    // Live simultaneous pool: clicking a thread on a connected server hot-swaps instantaneously
    // without reconnecting or dropping either WebSocket!
    let went = commands(&sent);
    assert!(
        !went.iter().any(|cmd| matches!(cmd, ClientCommand::Connect(_))),
        "live pooled server swaps focus without reconnecting"
    );
    assert!(
        went.iter().any(|cmd| matches!(cmd, ClientCommand::SetBackgroundMode(true))),
        "previous focused bridge switches cleanly to background mode"
    );
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));
    assert!(rt.state.pending_open_thread.is_none());
    assert!(rt.state.other_servers.get(BUILD).is_none(), "it is the open one now");
    assert_eq!(reach(&rt, HOME), Reach::Live, "previous server stays live in the pool");
    // Its threads are the open server's, and the ones before stay listed without a gap or reconnect.
    assert!(shows(&rt, "thread/far-1") && !shows(&rt, &far_key("far-1")));
    assert!(shows(&rt, "elsewhere/env-home/near-1"));
    assert!(!shows_text(&rt, "Home server · connecting"));

    // And instantaneously back to HOME.
    click(&mut rt, "elsewhere/env-home/near-2");
    assert_eq!(rt.state.environment.environment_id, HOME);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("near-2"));
    assert!(shows(&rt, &far_key("far-1")));
    assert_eq!(reach(&rt, BUILD), Reach::Live);
}

#[test]
fn a_thread_isnt_opened_after_the_user_changed_their_mind() {
    // 1. Live pooled switch preserves unsaved work without asking "Discard & switch".
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        let key = ("pr".to_owned(), "comment".to_owned());
        s.pr_reply_drafts.insert(key, rune::TextEdit::new("reply"));
    });
    assert!(!rt.state.unsaved_work_items(true).is_empty());
    click(&mut rt, &far_key("far-1"));
    assert!(!shows_text(&rt, "Discard & switch"));
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));
    // Unsaved work on HOME is preserved when switching back.
    click(&mut rt, "elsewhere/env-home/near-1");
    assert_eq!(
        rt.state
            .pr_reply_drafts
            .get(&("pr".to_owned(), "comment".to_owned()))
            .map(|e| e.text.as_str()),
        Some("reply")
    );

    // 2. Non-live reconnect path still prompts when unsaved work would be lost, and cancels cleanly.
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.persisted.saved_environments.push(saved("env-cold", "Cold server"));
        s.persisted.hidden_servers.push("env-cold".to_owned());
        let key = ("pr".to_owned(), "comment".to_owned());
        s.pr_reply_drafts.insert(key, rune::TextEdit::new("reply"));
        s.open_thread_on_server("env-cold", "cold-1".to_owned());
    });
    settle(&mut rt);
    assert!(shows_text(&rt, "Discard & switch"));
    press(&mut rt, Key::Escape);
    assert!(rt.state.disconnect_prompt().is_none() && rt.state.pending_open_thread.is_none());
    assert!(!shows_text(&rt, "Opening…"));

    // Another server answers than the one the thread is on.
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.persisted.saved_environments.push(saved("env-cold", "Cold server"));
        s.persisted.hidden_servers.push("env-cold".to_owned());
        s.open_thread_on_server("env-cold", "cold-1".to_owned());
        s.apply_event(connected_to("env-third", "Third server"));
        s.apply_event(list_of(Vec::new(), vec![thread("t-1", "", "Hello", 9)]));
    });
    assert!(rt.state.pending_open_thread.is_none());
    assert_ne!(rt.state.selected_thread.as_deref(), Some("cold-1"));

    // The attempt is called off.
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.persisted.saved_environments.push(saved("env-cold", "Cold server"));
        s.persisted.hidden_servers.push("env-cold".to_owned());
        s.open_thread_on_server("env-cold", "cold-1".to_owned());
        s.cancel_connecting();
    });
    assert!(rt.state.pending_open_thread.is_none());
}

#[test]
fn a_thread_is_settled_without_opening_its_server() {
    let (mut rt, sent) = both();
    forget(&rt.state.other_servers.wires[BUILD].0);
    let button = "elsewhere-settle/env-build/far-1";
    assert!(!shows(&rt, button));
    hover(&mut rt, &far_key("far-1"));
    assert!(matches!(
        &asked(&rt, BUILD)[..],
        [ClientCommand::PrefetchThreadSnapshot(tid)] if tid == "far-1"
    ));
    click(&mut rt, button);
    let sent_there = asked(&rt, BUILD);
    let [ClientCommand::ChangeThread { command_id, thread_id, change: ThreadChange::Settle }] =
        &sent_there[..]
    else {
        panic!("one change")
    };
    assert_eq!(thread_id, "far-1");
    assert_eq!(rt.state.threads_elsewhere().settled.len(), 1);
    assert!(commands(&sent).is_empty() && rt.state.connection.is_live());

    // The server refuses, so the list is asked for again.
    let refused = || ClientEvent::ThreadChangeFinished {
        command_id: command_id.clone(),
        result: Err("the thread is busy".to_owned()),
    };
    say(&mut rt, BUILD, refused());
    assert!(says(&rt, "“Crash on launch” on Build server couldn’t be settled: the thread is busy"));
    assert!(matches!(&asked(&rt, BUILD)[..], [ClientCommand::RefreshShell]));
    say(&mut rt, BUILD, refused());
    assert!(asked(&rt, BUILD).is_empty(), "it is told once");

    // From the menu.
    say(&mut rt, BUILD, list_of(vec![project("p-app", "acme/app")], far()));
    right_click(&mut rt, &far_key("far-2"));
    pick_popup(&mut rt, "settle");
    assert_eq!(rt.state.threads_elsewhere().settled.len(), 1);
    assert!(says(&rt, "⌘Z"));

    // Pressing ⌘Z immediately unsettles the remote thread and ⇧⌘Z re-settles it, without
    // disturbing an active draft in the focused server's composer.
    forget(&rt.state.other_servers.wires[BUILD].0);
    super::harness::command(&mut rt, 'z', false);
    assert_eq!(rt.state.threads_elsewhere().settled.len(), 0);
    assert!(matches!(
        &asked(&rt, BUILD)[..],
        [ClientCommand::ChangeThread { thread_id, change: ThreadChange::Unsettle, .. }]
            if thread_id == "far-2"
    ));
    super::harness::command(&mut rt, 'z', true);
    assert_eq!(rt.state.threads_elsewhere().settled.len(), 1);
    assert!(matches!(
        &asked(&rt, BUILD)[..],
        [ClientCommand::ChangeThread { thread_id, change: ThreadChange::Settle, .. }]
            if thread_id == "far-2"
    ));

    // Not with a session that may only look.
    let look_only = AuthSessionState {
        authenticated: true,
        scopes: Some(vec!["orchestration:read".to_owned()]),
        ..Default::default()
    };
    say(&mut rt, BUILD, ClientEvent::SessionLoaded(look_only));
    forget(&rt.state.other_servers.wires[BUILD].0);
    hover(&mut rt, &far_key("far-1"));
    assert!(!shows(&rt, button));
    rt.update(|s, _| s.settle_thread_elsewhere(BUILD, "far-1", true));
    assert!(asked(&rt, BUILD).is_empty());
}

// Where they are found
// ---------------------------------------------------------------------------

#[test]
fn searches_find_threads_of_all_servers() {
    let (mut rt, _sent) = both();
    search(&mut rt, "launch");
    assert_eq!(rt.state.sidebar_search_ids(), ["far-1"]);
    assert!(shows(&rt, "search-result/far-1"));
    assert!(shows_text(&rt, "acme/app · Build server"));
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));

    // By the server's name, with the arrow keys.
    let (mut rt, sent) = both();
    search(&mut rt, "build server");
    assert_eq!(rt.state.sidebar_search_ids(), ["far-1", "far-2"]);
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-2"));
    assert!(!commands(&sent).iter().any(|cmd| matches!(cmd, ClientCommand::Connect(_))));

    // A click does as well.
    let (mut rt, _sent) = both();
    search(&mut rt, "launch");
    click(&mut rt, "search-result/far-1");
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));

    let (mut rt, _sent) = both();
    command_palette(&mut rt);
    assert!(rt.state.palette_items().iter().all(|item| !item.id.starts_with("jump-env-build/")));
    press(&mut rt, Key::Text("crash".into()));
    let items = rt.state.palette_items();
    let found = items.iter().find(|item| item.id == "jump-env-build/far-1").expect("it is found");
    assert_eq!(found.subtitle, "acme/app · on Build server");
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));
}

fn command_palette(rt: &mut Rt) {
    harness::command(rt, 'k', false);
    assert_eq!(rt.state.active_modal, ActiveModal::CommandPalette);
}

#[test]
fn the_classic_list_has_a_folder_for_each_project_of_theirs() {
    let (mut rt, _sent) = both();
    rt.update(|s, _| s.boring_sidebar_enabled = true);
    settle(&mut rt);
    assert!(shows_text(&rt, "acme/app · Build server"));
    let rows = ["thread/near-1", "thread/near-2", "thread/far-1", "thread/far-2"];
    assert_eq!(top_down(&rt, &rows), rows, "the open server's projects come first");
    patch(&mut rt, BUILD, "far-2", json!({ "settledAt": "2026-12-20T13:00:00Z" }));
    assert!(!shows(&rt, "thread/far-2"));
    rt.update(|s, _| s.thread_filter = ThreadFilter::Settled);
    settle(&mut rt);
    assert!(shows(&rt, "thread/far-2") && !shows(&rt, "thread/far-1"));
    rt.update(|s, _| {
        s.thread_filter = ThreadFilter::Active;
        s.toggle_project_collapsed("env-build/acme/app");
    });
    settle(&mut rt);
    assert!(!shows(&rt, "thread/far-1"));
    // A search looks into closed folders.
    search(&mut rt, "crash");
    assert!(shows(&rt, "thread/far-1") && !shows(&rt, "thread/near-1"));
    click(&mut rt, "thread/far-1");
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-1"));
}

// What is told of them
// ---------------------------------------------------------------------------

#[test]
fn threads_elsewhere_are_told_of_like_the_ones_here() {
    let (mut rt, _sent) = both();
    rt.update(|s, _| s.handle_window_focus(false));
    assert_eq!(rt.state.dock_badge_count(), 0);
    let start = |run: u32| json!({
        "status": "running", "activeRunId": format!("run-{run}"), "latestRunId": format!("run-{run}"),
        "latestRunCompletedAt": null,
    });
    patch(&mut rt, BUILD, "far-1", start(2));
    let done = json!({
        "status": "completed", "activeRunId": null, "latestRunCompletedAt": "2027-01-02T00:00:00Z",
    });
    patch(&mut rt, BUILD, "far-1", done);
    let posted = std::mem::take(&mut rt.state.alerts.posted);
    let [alert] = &posted[..] else { panic!("{posted:?}") };
    assert_eq!((alert.thread_id.as_str(), alert.title.as_str()), ("far-1", "Finished"));
    assert_eq!(alert.body, "Crash on launch · acme/app · Build server");
    assert_eq!(rt.state.dock_badge_count(), 1);
    assert!(rt.state.thread_elsewhere(BUILD, "far-1").unwrap().unseen);

    let request = json!({ "id": "r1", "kind": "command" });
    patch(&mut rt, BUILD, "far-2", json!({ "status": "waiting", "pendingRuntimeRequest": request }));
    let posted = std::mem::take(&mut rt.state.alerts.posted);
    assert_eq!(posted.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Command approval"]);
    assert_eq!(rt.state.dock_badge_count(), 2);

    // The same list again, after a reconnect or once the server is open, is no news.
    let mut list = rt.state.other_servers.get(BUILD).unwrap().threads.clone();
    say(&mut rt, BUILD, list_of(vec![project("p-app", "acme/app")], list.clone()));
    list[0].title = "Crash".to_owned();
    rt.update(move |s, _| {
        s.apply_event(connected_to(BUILD, "Build server"));
        s.apply_event(list_of(vec![project("p-app", "acme/app")], list));
    });
    settle(&mut rt);
    assert_eq!(rt.state.alerts.posted, Vec::new());
    assert_eq!(rt.state.dock_badge_count(), 2, "they count once, wherever they are listed");

    // Nor is what the server that was left had to say.
    join(&mut rt, HOME, "Home server");
    say(&mut rt, HOME, list_of(vec![project("p-site", "acme/site")], near()));
    assert_eq!(rt.state.alerts.posted, Vec::new());
    patch(&mut rt, HOME, "near-2", json!({ "status": "waiting", "pendingRuntimeRequest": {
        "id": "r2", "kind": "command",
    } }));
    assert_eq!(rt.state.alerts.posted.len(), 1);
}

#[test]
fn an_old_server_is_known_to_have_been_read_by_what_r3_kept() {
    let (state, _sent) = at_home();
    let mut rt = runtime(state);
    let ClientEvent::Connected { mut descriptor, base_url, bearer_token, .. } =
        connected_to(BUILD, "Build server")
    else {
        unreachable!()
    };
    descriptor.capabilities.thread_visited_tracking = None;
    say(&mut rt, BUILD, ClientEvent::Connected {
        base_url, bearer_token, descriptor, ws_live: true, paired_over_https: false,
        via_t3_connect: false,
    });
    say(&mut rt, BUILD, list_of(Vec::new(), far()));
    let unseen = |rt: &Rt, id: &str| rt.state.thread_elsewhere(BUILD, id).unwrap().unseen;
    assert!(!unseen(&rt, "far-1"), "r3 never saw it, so it doesn't know");
    let visited = &mut rt.state.persisted.thread_last_visited_at;
    visited.insert("far-1".to_owned(), "2026-12-20T08:00:00Z".to_owned());
    visited.insert("far-2".to_owned(), "2026-12-20T08:00:00Z".to_owned());
    assert!(unseen(&rt, "far-1") && !unseen(&rt, "far-2"));
}

#[test]
fn what_was_never_sent_isnt_listed_for_a_server_that_was_left() {
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.connection = connected_state();
        s.threads.push(thread("draft-1", "p-site", "Not sent yet", 11));
        s.draft_threads.insert("draft-1".to_owned());
        s.apply_event(connected_to(BUILD, "Build server"));
    });
    let left = rt.state.other_servers.get(HOME).expect("its threads stay listed");
    let ids: Vec<&str> = left.threads.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["near-1", "near-2"]);
}

fn file(local_id: &str, status: ComposerAttachmentStatus) -> ComposerAttachment {
    ComposerAttachment {
        local_id: local_id.to_owned(),
        kind: "file".to_owned(),
        name: format!("{local_id}.txt"),
        mime_type: "text/plain".to_owned(),
        size_bytes: 5,
        status,
        preview: None,
        raw_bytes: Some(std::sync::Arc::from(&b"hello"[..])),
    }
}

fn uploads(sent: Vec<ClientCommand>) -> Vec<String> {
    sent.into_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::UploadAttachment { local_id, .. } => Some(local_id),
            _ => None,
        })
        .collect()
}

#[test]
fn files_in_the_hub_go_up_only_to_the_server_they_are_for() {
    use crate::app::{ATTACHMENT_FILE_GONE, ATTACHMENT_REATTACH_ON_ENV};
    use ComposerAttachmentStatus::{Failed, Uploading, Waiting};

    let (mut rt, sent) = both();
    rt.update(|s, _| {
        s.master.attachments =
            vec![file("near", Waiting), file("far", Waiting), file("nobodys", Waiting)];
        s.master_feed.new_work.attachments = vec![
            file("near-new", Failed("Connection lost".to_owned())),
            file("far-new", Failed("Connection lost".to_owned())),
            file("far-gone", Failed(ATTACHMENT_FILE_GONE.to_owned())),
        ];
        for (id, env) in [
            ("near", HOME),
            ("far", BUILD),
            ("near-new", HOME),
            ("far-new", BUILD),
            ("far-gone", BUILD),
        ] {
            s.master_feed.attachment_envs.insert(id.to_owned(), env.to_owned());
        }
    });
    forget(&sent);
    let _ = asked(&rt, BUILD);
    let status = |rt: &Rt, id: &str| rt.state.draft_attachment(id).unwrap().status.clone();

    // The open server is back. It gets its own, and the others stay as they are.
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(true)));
    assert_eq!(uploads(commands(&sent)), ["near", "near-new"]);
    assert!(uploads(asked(&rt, BUILD)).is_empty());
    assert_eq!(status(&rt, "far"), Waiting);
    assert_eq!(status(&rt, "far-new"), Failed("Connection lost".to_owned()));
    // One whose server was forgotten isn't for whichever is open.
    assert_eq!(status(&rt, "nobodys"), Failed(ATTACHMENT_REATTACH_ON_ENV.to_owned()));

    // The build server is back, and gets its own.
    say(&mut rt, BUILD, ClientEvent::WsStatus(false));
    assert!(uploads(asked(&rt, BUILD)).is_empty());
    say(&mut rt, BUILD, ClientEvent::WsStatus(true));
    assert_eq!(uploads(asked(&rt, BUILD)), ["far", "far-new"]);
    assert!(uploads(commands(&sent)).is_empty());
    assert_eq!(status(&rt, "far"), Uploading);
    assert_eq!(status(&rt, "far-gone"), Failed(ATTACHMENT_FILE_GONE.to_owned()));

    // Once each. A new connection retries what failed since.
    say(&mut rt, BUILD, ClientEvent::WsStatus(true));
    assert!(uploads(asked(&rt, BUILD)).is_empty());
    rt.update(|s, _| s.draft_attachment_mut("far").unwrap().status = Failed("Timed out".to_owned()));
    say(&mut rt, BUILD, connected_to(BUILD, "Build server"));
    assert_eq!(uploads(asked(&rt, BUILD)), ["far"]);
    assert!(uploads(commands(&sent)).is_empty());
}

#[test]
fn files_for_a_forgotten_server_have_to_be_attached_again() {
    let (mut rt, sent) = both();
    rt.update(|s, _| {
        s.master.attachments = vec![file("far", ComposerAttachmentStatus::Waiting)];
        s.master_feed.attachment_envs.insert("far".to_owned(), BUILD.to_owned());
        s.remove_saved_environment(BUILD);
        s.apply_event(ClientEvent::WsStatus(true));
    });
    assert!(uploads(commands(&sent)).is_empty());
    assert_eq!(
        rt.state.master.attachments[0].failed_error(),
        Some(crate::app::ATTACHMENT_REATTACH_ON_ENV)
    );
}

struct Folder(std::path::PathBuf);

impl Folder {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("r3-pooled-drafts-{}", uuid::Uuid::new_v4())))
    }

    fn open(&self) -> crate::saved_drafts::DraftFiles {
        crate::saved_drafts::DraftFiles::open(self.0.clone())
    }

    fn seed(&self, key: &str, thread: &str, words: &str) {
        let mut files = self.open();
        let mut drafts = crate::saved_drafts::ServerDrafts::default();
        let draft = crate::saved_drafts::SavedDraft { markdown: words.to_owned(), ..Default::default() };
        drafts.composers.insert(thread.to_owned(), draft);
        files.save(key, drafts);
        files.finish();
    }

    /// What is on disk for `thread` under `key`, once everything is written.
    fn words(&self, rt: &mut Rt, key: &str, thread: &str) -> Option<String> {
        rt.state.draft_keeper.files.finish();
        rt.state.draft_keeper.files = self.open();
        let kept = rt.state.draft_keeper.files.of(key);
        kept.composers.get(thread).map(|draft| draft.markdown.clone())
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const BUILD_KEY: &str = "env-build@direct:http://env-build.example.test";

fn build_at(base_url: &str) -> ClientEvent {
    ClientEvent::Connected {
        base_url: base_url.to_owned(),
        bearer_token: String::new(),
        descriptor: Box::new(descriptor(BUILD, "Build server")),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    }
}

#[test]
fn a_server_in_the_background_has_the_key_it_has_when_it_is_open() {
    let (mut rt, _sent) = both();
    let key_of = |rt: &Rt| rt.state.other_servers.get(BUILD).unwrap().live.draft_server_key.clone();
    assert_eq!(key_of(&rt).as_deref(), Some(BUILD_KEY));
    rt.update(|s, _| assert!(s.focus_environment(BUILD, None)));
    assert_eq!(rt.state.draft_server_key().as_deref(), Some(BUILD_KEY));
    rt.update(|s, _| assert!(s.focus_environment(HOME, None)));
    assert_eq!(key_of(&rt).as_deref(), Some(BUILD_KEY));

    // A tunnel's own address is on this computer. The server isn't.
    let (mut rt, _sent) = both();
    let tunnel = crate::ssh::ActiveSshTunnelInfo {
        destination: "dev@build.lan".to_owned(),
        ssh_port: None,
        local_port: 51000,
        remote_port: 3773,
        forwards: Vec::new(),
    };
    say(&mut rt, BUILD, ClientEvent::SshTunnelUpdated(Some(tunnel)));
    say(&mut rt, BUILD, build_at("http://127.0.0.1:51000"));
    assert_eq!(key_of(&rt).as_deref(), Some("env-build@ssh:dev@build.lan:22:3773"));
    rt.update(|s, _| assert!(s.focus_environment(BUILD, None)));
    assert_eq!(rt.state.last_connected_server_key, key_of_open(&rt));
    assert_eq!(key_of_open(&rt).as_deref(), Some("env-build@ssh:dev@build.lan:22:3773"));
}

fn key_of_open(rt: &Rt) -> Option<String> {
    rt.state.draft_server_key()
}

#[test]
fn saving_a_server_nobody_opened_leaves_its_drafts_on_disk() {
    let folder = Folder::new();
    folder.seed(BUILD_KEY, "far-1", "From last week");
    let (mut rt, _sent) = both();
    rt.state.draft_keeper.files = folder.open();
    rt.update(|s, _| s.save_pooled_drafts());
    assert_eq!(folder.words(&mut rt, BUILD_KEY, "far-1").as_deref(), Some("From last week"));

    // It knows its key before it is opened, and still reads them then.
    rt.update(|s, _| assert!(s.focus_environment(BUILD, Some("far-1".to_owned()))));
    assert_eq!(crate::composer_md::to_markdown(&rt.state.composer), "From last week");
}

#[test]
fn another_origin_with_the_same_id_gets_no_drafts_of_a_background_server() {
    const OTHER: &str = "https://elsewhere.example";
    const OTHER_KEY: &str = "env-build@direct:https://elsewhere.example";

    let folder = Folder::new();
    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        s.draft_keeper.files = folder.open();
        assert!(s.focus_environment(BUILD, Some("far-1".to_owned())));
        harness::write(s, "For the build server");
        assert!(s.focus_environment(HOME, None));
    });

    // The same origin comes back, and nothing changes.
    say(&mut rt, BUILD, connected_to(BUILD, "Build server"));
    let live = &rt.state.other_servers.get(BUILD).unwrap().live;
    assert!(live.drafts_hydrated);
    assert_eq!(live.composer_content.markdown, "For the build server");

    say(&mut rt, BUILD, build_at(OTHER));
    let live = &rt.state.other_servers.get(BUILD).unwrap().live;
    assert_eq!(live.draft_server_key.as_deref(), Some(OTHER_KEY));
    assert!(live.composer_content.is_empty() && !live.drafts_hydrated);
    rt.update(|s, _| {
        s.save_pooled_drafts();
        assert!(s.focus_environment(BUILD, Some("far-1".to_owned())));
        assert!(s.composer_is_empty());
        s.save_drafts();
    });
    assert_eq!(folder.words(&mut rt, OTHER_KEY, "far-1"), None);
    assert_eq!(
        folder.words(&mut rt, BUILD_KEY, "far-1").as_deref(),
        Some("For the build server"),
        "the first origin's draft waits for it on disk"
    );
}

#[test]
fn opening_a_followed_server_brings_its_drafts_only_from_the_same_origin() {
    let run = |connect_to: &str, key: Option<&str>| {
        let folder = Folder::new();
        let (mut rt, _sent) = both();
        rt.update(|s, _| {
            s.draft_keeper.files = folder.open();
            assert!(s.focus_environment(BUILD, Some("far-1".to_owned())));
            harness::write(s, "Once");
            assert!(s.focus_environment(HOME, None));
            let parked = s.other_servers.get_mut(BUILD).unwrap();
            parked.live.draft_server_key = key.map(str::to_owned);
            parked.live.last_connected_server_key = key.map(str::to_owned);
            // This one is in memory only.
            let review = ("acme/app#1".to_owned(), "comment".to_owned());
            parked.live.pr_reply_drafts.insert(review, TextEdit::new("Looks wrong"));
            s.apply_event(build_at(connect_to));
            s.apply_event(list_of(vec![project("p-app", "acme/app")], far()));
            s.select_thread("far-1".to_owned());
        });
        (crate::composer_md::to_markdown(&rt.state.composer), rt.state.pr_reply_drafts.len())
    };
    let own = "http://env-build.example.test";
    assert_eq!(run(own, Some(BUILD_KEY)), ("Once".to_owned(), 1), "neither lost, nor there twice");
    assert_eq!(run("https://elsewhere.example", Some(BUILD_KEY)), (String::new(), 0));
    assert_eq!(run("https://elsewhere.example", None), (String::new(), 0), "no match when unknown");
}

#[test]
fn cached_threads_show_only_for_the_origin_they_came_from() {
    let (mut state, _sent) = at_home();
    let scopes = |s: &AppState, id: &str| s.thread_page_scopes(id);
    state.connection = ConnectionState::Connected {
        base_url: "https://home.example".to_owned(),
        ws_live: true,
    };
    assert_eq!(scopes(&state, HOME), ["env-home@direct:https://home.example"]);
    state.connection = connected_state();
    assert_eq!(scopes(&state, HOME), [HOME], "a server on this computer changes its port");

    // Before any server answered, every saved way to it counts, and its bare ID doesn't.
    state.connection = ConnectionState::Disconnected;
    assert_eq!(scopes(&state, HOME), ["env-home@direct:http://env-home.example.test"]);
    state.persisted.saved_environments.clear();
    state.persisted.environment_catalog.clear();
    assert_eq!(scopes(&state, HOME), [HOME]);
}

/// What the Connect dialog asks for when it is told to connect.
fn direct(sent: &Receiver<ClientCommand>) -> Option<ConnectConfig> {
    commands(sent).into_iter().find_map(|cmd| match cmd {
        ClientCommand::Connect(cfg) => Some(cfg),
        _ => None,
    })
}

fn local_server(id: &str, origin: &str) -> crate::local_server::DiscoveredLocalServer {
    crate::local_server::DiscoveredLocalServer {
        base_dir: "/tmp/t3".into(),
        origin: origin.to_owned(),
        pid: 1,
        environment_id: id.to_owned(),
        label: "This computer".to_owned(),
        server_version: None,
    }
}

#[test]
fn only_a_token_of_this_computer_goes_to_a_server_found_on_it() {
    use crate::app::env_catalog::{make_direct_route, make_ssh_route};
    use crate::storage::{CatalogEnvironment, SavedSshTarget};

    let (mut state, sent) = guards_connecting();
    let here = "http://127.0.0.1:3773";
    let cases = [
        ("no token", here, "", false, None),
        ("this computer", here, "tok", false, Some("tok")),
        ("only over HTTPS", "https://127.0.0.1:3773", "tok", true, None),
        ("another computer", "http://studio.lan:3773", "tok", false, None),
        ("another computer, over HTTPS", "https://studio.example", "tok", true, None),
    ];
    for (what, base_url, token, over_https, expected) in cases {
        state.persisted.environment_catalog.clear();
        state.persisted.saved_environments = vec![SavedEnvironment {
            base_url: base_url.to_owned(),
            bearer_token: token.to_owned(),
            paired_over_https: over_https,
            ..saved("env-1", "Studio")
        }];
        assert_eq!(state.reusable_loopback_token("env-1").as_deref(), expected, "{what}, saved");

        state.persisted.saved_environments.clear();
        state.persisted.environment_catalog = vec![CatalogEnvironment {
            environment_id: "env-1".to_owned(),
            routes: vec![make_direct_route(base_url, token.to_owned(), over_https, false)],
            ..Default::default()
        }];
        assert_eq!(state.reusable_loopback_token("env-1").as_deref(), expected, "{what}, catalog");
        assert_eq!(state.reusable_loopback_token("env-2"), None);
    }
    state.persisted.environment_catalog[0].routes = vec![make_ssh_route(SavedSshTarget {
        host: "studio".to_owned(),
        bearer_token: "ssh-tok".to_owned(),
        remote_port: 3773,
        ..Default::default()
    })];
    assert_eq!(state.reusable_loopback_token("env-1"), None, "its tunnel ends on another computer");

    // A program on this computer says it is the remote server. It is asked to pair, and the token
    // of the real one stays where it is.
    state.persisted.environment_catalog[0].routes =
        vec![make_direct_route("https://studio.example", "remote-tok".to_owned(), true, false)];
    state.discovered_local_servers = vec![local_server("env-1", "http://127.0.0.1:4000")];
    state.attach_discovered_local_server(0);
    let asked = commands(&sent);
    assert!(matches!(&asked[..], [ClientCommand::AttachDiscoveredLocalServer { .. }]), "{asked:?}");

    // The same when local servers are switched on beside an open remote one.
    let (mut state, sent) = at_home();
    state.persisted.local_environment_enabled = false;
    state.persisted.environment_catalog = vec![CatalogEnvironment {
        environment_id: "env-1".to_owned(),
        enabled: true,
        routes: vec![make_direct_route("https://studio.example", "remote-tok".to_owned(), true, false)],
        ..Default::default()
    }];
    state.discovered_local_servers = vec![local_server("env-1", "http://127.0.0.1:4000")];
    state.set_local_environment_enabled(true);
    let routes = &state.persisted.environment_catalog[0].routes;
    assert_eq!(routes.len(), 1, "no route to the local port got the token: {routes:?}");
    assert!(direct(&sent).is_none());
    assert!(state.pending_additive_bridge.is_some(), "it is paired with instead");
}

/// r3 with a worker and no server, on its Connect dialog.
fn guards_connecting() -> (AppState, Receiver<ClientCommand>) {
    super::guards::connecting()
}

#[test]
fn the_token_of_a_started_local_server_never_shows_in_the_form() {
    let (mut state, sent) = guards_connecting();
    state.start_local_server();
    assert!(matches!(&commands(&sent)[..], [ClientCommand::StartManagedLocalServer]));
    let started = || ClientEvent::ManagedLocalServerStarted {
        environment_id: "env-mine".to_owned(),
        label: "This computer".to_owned(),
        base_url: "http://127.0.0.1:4100".to_owned(),
        bearer_token: "LOCAL-SECRET".to_owned(),
    };
    state.apply_event(started());
    let cfg = direct(&sent).expect("it connects to the server it waited for");
    assert_eq!(cfg.base_url, "http://127.0.0.1:4100");
    assert_eq!(cfg.credential, "LOCAL-SECRET");
    assert_eq!(cfg.expected_environment_id.as_deref(), Some("env-mine"));
    assert!(state.credential.text.is_empty());

    // It fails, and the user types another address.
    state.apply_event(ClientEvent::Error("refused".to_owned()));
    state.server_url = TextEdit::new("https://elsewhere.example");
    state.connect_to_server();
    let cfg = direct(&sent).unwrap();
    assert_eq!((cfg.base_url.as_str(), cfg.credential.as_str()), ("https://elsewhere.example", ""));

    // While r3 is on its way to another server, the local one is only added.
    state.apply_event(started());
    assert!(direct(&sent).is_none());
    assert!(state.persisted.environment_catalog.iter().any(|e| e.environment_id == "env-mine"));
}

#[test]
fn a_code_goes_only_to_the_server_it_is_for() {
    // From a link, until connecting with it fails.
    let (mut state, sent) = guards_connecting();
    state.server_url = TextEdit::new("https://studio.example/pair#token=PAIR-1");
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "PAIR-1");
    state.apply_event(ClientEvent::Error("expired".to_owned()));
    assert!(state.credential.text.is_empty());

    // What the user typed stays after a failure, for the same server.
    state.server_url = TextEdit::new("https://studio.example");
    state.credential = TextEdit::new("TYPED");
    state.credential_edited();
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "TYPED");
    state.apply_event(ClientEvent::Error("offline".to_owned()));
    assert_eq!(state.credential.text, "TYPED");
    state.server_url = TextEdit::new("https://STUDIO.example/");
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "TYPED", "the same origin");
    state.apply_event(ClientEvent::Error("offline".to_owned()));

    // And for no other, whichever way the address changed.
    state.server_url = TextEdit::new("https://elsewhere.example");
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "");
    assert!(state.credential.text.is_empty());

    // One that was there before r3 kept track is bound to where it first goes.
    state.apply_event(ClientEvent::Error("offline".to_owned()));
    state.credential = TextEdit::new("EARLY");
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "EARLY");
    state.apply_event(ClientEvent::Error("offline".to_owned()));
    state.server_url = TextEdit::new("http://elsewhere.example");
    state.connect_to_server();
    assert_eq!(direct(&sent).unwrap().credential, "", "without encryption it is another origin");
}

#[test]
fn typing_another_address_clears_the_code() {
    let (mut state, _sent) = guards_connecting();
    state.connect_tab = ConnectModalTab::Direct;
    state.server_url = TextEdit::new("https://studio.example");
    let mut rt = runtime(state);
    click(&mut rt, "connect-cred-input");
    press(&mut rt, Key::Text("CODE".into()));
    assert_eq!(rt.state.credential.text, "CODE");
    click(&mut rt, "connect-url-input");
    press(&mut rt, Key::Text("x".into()));
    assert_ne!(rt.state.server_url.text, "https://studio.example");
    assert!(rt.state.credential.text.is_empty());
}

#[test]
fn both_tabs_warn_about_an_address_without_encryption() {
    let (mut state, _sent) = guards_connecting();
    state.persisted.cloud_account = Some(account());
    state.cloud_environments.clear();
    let mut rt = runtime(state);
    for tab in [ConnectModalTab::T3Connect, ConnectModalTab::Direct] {
        let input = if tab == ConnectModalTab::Direct {
            "connect-url-input"
        } else {
            "cloud-direct-url-input"
        };
        for (typed, warns) in [
            ("", false),
            ("http://127.0.0.1:3773", false),
            ("http://localhost:3773/pair#token=ABCD1234", false),
            ("studio.lan:3773", false),
            ("https://studio.example", false),
            ("http://studio.lan:3773", true),
            ("http://192.168.1.50:3773/pair#token=ABCD1234", true),
            ("t3code://pair?pairingUrl=http%3A%2F%2Fstudio.lan%2Fpair%23token%3DABCD1234", true),
        ] {
            rt.update(|s, _| {
                s.connect_tab = tab;
                s.server_url = TextEdit::new(typed);
            });
            settle(&mut rt);
            assert!(shows(&rt, input));
            assert_eq!(shows(&rt, "plain-http-warning"), warns, "{typed} in {input}");
        }
    }
}

#[test]
fn pairing_link_extracted_on_edit_and_ssh_cred_cleared_on_target_edit() {
    let (mut state, _sent) = guards_connecting();
    state.server_url = TextEdit::new("https://real.example/pair#token=PAIRSECRET99");
    state.server_url_edited();
    assert_eq!(state.server_url.text, "https://real.example");
    assert_eq!(state.credential.text, "PAIRSECRET99");

    // Changing the host after pasting must clear the bound pairing code immediately.
    state.server_url = TextEdit::new("https://evil.example");
    state.server_url_edited();
    assert!(state.credential.text.is_empty(), "bound pairing code must clear on host edit");

    // Changing SSH host/port must clear any entered SSH credential.
    state.ssh_credential = TextEdit::new("ssh-bearer-secret");
    state.ssh_target_edited();
    assert!(state.ssh_credential.text.is_empty(), "ssh credential must clear on target edit");
}

#[test]
fn cancelling_connect_does_not_leak_drafts_to_spoofed_origin() {
    let (mut state, _sent) = live();
    let dir = std::env::temp_dir().join(format!("r3-cancel-scope-{}", uuid::Uuid::new_v4()));
    state.draft_keeper.files = crate::saved_drafts::DraftFiles::open(dir.clone());
    state.apply_event(ClientEvent::Connected {
        base_url: "https://real.example".to_owned(),
        bearer_token: "tok-real".to_owned(),
        descriptor: Box::new(EnvironmentDescriptor {
            environment_id: "env-shared".to_owned(),
            label: "Real".to_owned(),
            ..EnvironmentDescriptor::disconnected()
        }),
        ws_live: true,
        paired_over_https: true,
        via_t3_connect: false,
    });
    state.composer = crate::composer_md::new_edit("TOP SECRET DRAFT FOR REAL");
    state.cancel_connecting();

    // Connecting to a different origin claiming the same environment_id must NOT preserve drafts.
    state.apply_event(ClientEvent::Connected {
        base_url: "https://spoof.example".to_owned(),
        bearer_token: "tok-spoof".to_owned(),
        descriptor: Box::new(EnvironmentDescriptor {
            environment_id: "env-shared".to_owned(),
            label: "Spoof".to_owned(),
            ..EnvironmentDescriptor::disconnected()
        }),
        ws_live: true,
        paired_over_https: true,
        via_t3_connect: false,
    });
    assert!(
        state.composer.text.is_empty(),
        "draft from real.example must not survive cancel into spoof.example: {}",
        state.composer.text
    );
    state.draft_keeper.files.finish();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn orphaned_hub_http_403_attachment_refuses_manual_retry_on_focused_server() {
    let (mut state, sent) = live();
    state.environment.environment_id = "env-home".to_owned();
    state.master.attachments.push(ComposerAttachment {
        local_id: "att-orphaned-403".to_owned(),
        kind: "file".to_owned(),
        name: "secret.txt".to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 6,
        status: ComposerAttachmentStatus::Failed("HTTP 403 Forbidden".to_owned()),
        preview: None,
        raw_bytes: Some(std::sync::Arc::from(b"secret".as_slice())),
    });
    // Owner was removed when Server B was forgotten.
    state.fail_hub_attachments_without_server();
    sent.try_iter().for_each(drop);

    assert!(
        !state.retry_attachment_upload("att-orphaned-403"),
        "manual retry must refuse orphaned Hub attachment without an owner"
    );
    assert!(
        sent.try_iter().all(|c| !matches!(c, ClientCommand::UploadAttachment { .. })),
        "orphaned Hub file must never upload to focused server"
    );
}

#[test]
fn forget_matching_deletes_freshly_attached_draft_files_immediately() {
    let dir = std::env::temp_dir().join(format!("r3-forget-fresh-file-{}", uuid::Uuid::new_v4()));
    let mut files = crate::saved_drafts::DraftFiles::open(dir.clone());
    files.keep_file("fresh-file-1", std::sync::Arc::from(b"private-bytes".as_slice()));
    let mut drafts = crate::saved_drafts::ServerDrafts::default();
    drafts.composers.insert(
        "t-1".to_owned(),
        crate::saved_drafts::SavedDraft {
            markdown: "draft".to_owned(),
            attachments: vec![crate::saved_drafts::SavedAttachment {
                local_id: "fresh-file-1".to_owned(),
                kind: "file".to_owned(),
                name: "a.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                size_bytes: 13,
                uploaded: None,
            }],
            ..Default::default()
        },
    );
    files.save("env-ssh@ssh:devbox:22:3773", drafts);
    files.forget_matching(|k| k.starts_with("env-ssh@ssh:"));
    files.finish();

    assert!(
        !dir.join("files").join("fresh-file-1").exists(),
        "forgotten server's freshly attached file must be removed immediately"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pooled_unquarantined_browser_download_surfaces_warning_banner() {
    let (mut state, _sent) = live();
    let (bridge_b, _rx_b) = ServerBridge::recording();
    let mut other = OtherServer::new("env-b".to_owned(), "Server B".to_owned());
    other.bridge = Some(bridge_b);
    other.reach = Reach::Live;
    state.other_servers.list_mut().push(other);

    state.hear_other_server(
        "env-b",
        ClientEvent::BrowserDownloadSaved {
            to: std::path::PathBuf::from("/Volumes/FatDisk/report.pdf"),
            quarantined: false,
            result: Ok(()),
        },
    );
    assert!(
        state
            .error_banner
            .as_deref()
            .is_some_and(|msg| msg.contains("without macOS quarantine")),
        "pooled download warning must reach the UI: {:?}",
        state.error_banner
    );
}

#[test]
fn palette_and_sidebar_search_find_older_settled_and_pr_matched_threads_on_other_servers() {
    use crate::client::ThreadSearchOrigin;
    use crate::protocol::{
        OlderSettledCount, OlderSettledSummary, ThreadPullRequestLink, ThreadPullRequestSnapshot,
        ThreadSearchMatch,
    };

    let (mut rt, _sent) = both();
    rt.update(|s, _| {
        let build = s.other_servers.get_mut(BUILD).expect("build server");
        build.live.older_settled = Some(OlderSettledSummary {
            before: "2026-12-12T00:00:00Z".to_owned(),
            as_of_sequence: 19,
            counts: vec![OlderSettledCount {
                project_id: "p-app".to_owned(),
                count: 4,
            }],
        });
        let far2 = build.threads.iter_mut().find(|t| t.id == "far-2").unwrap();
        far2.settled_at = Some("2026-12-18T00:00:00Z".into());
        far2.settled_override = Some("settled".into());
        far2.pull_requests.push(ThreadPullRequestLink {
            host: "github.com".to_owned(),
            repository: "acme/router-rs".to_owned(),
            number: 3605,
            url: "https://github.com/acme/router-rs/pull/3605".to_owned(),
            source: "linked".to_owned(),
            linked_at: "2026-12-18T00:00:00Z".to_owned(),
            snapshot: Some(Box::new(ThreadPullRequestSnapshot {
                state: Some("merged".to_owned()),
                title: Some("feat(planner): add slot lookahead".to_owned()),
                ..Default::default()
            })),
        });
    });
    forget(&rt.state.other_servers.wires[BUILD].0);

    // 1. Cmd+K searches BUILD with `older_settled_before` and matches loaded PR-titled settled
    //    threads plus unloaded older settled threads + In messages returned from BUILD.
    command_palette(&mut rt);
    press(&mut rt, Key::Text("lookahead".into()));
    settle(&mut rt);
    let build_cmds = asked(&rt, BUILD);
    assert!(
        build_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::SearchThreads {
                query,
                older_settled_before,
                environment_label,
                origin: ThreadSearchOrigin::Palette,
                ..
            } if query == "lookahead"
                && older_settled_before.as_deref() == Some("2026-12-12T00:00:00Z")
                && environment_label.as_deref() == Some("Build server")
        )),
        "Cmd+K must query pooled servers with their older_settled_before: {build_cmds:?}"
    );
    assert!(rt.state.is_palette_thread_search_pending());

    let mut remote_old = thread("far-old-1", "p-app", "Landing-slot lookahead cleanup", 2);
    remote_old.settled_at = Some("2026-12-01T00:00:00Z".into());
    remote_old.settled_override = Some("settled".into());
    let mut remote_msg = thread("far-old-msg", "p-app", "Auto rebase queue", 1);
    remote_msg.settled_at = Some("2026-11-28T00:00:00Z".into());
    remote_msg.settled_override = Some("settled".into());

    say(
        &mut rt,
        BUILD,
        ClientEvent::ThreadSearchResults {
            query: "lookahead".to_owned(),
            origin: ThreadSearchOrigin::Palette,
            matches: vec![ThreadSearchMatch {
                thread_id: "far-old-msg".to_owned(),
                project_id: "p-app".to_owned(),
                source: "assistant".to_owned(),
                snippet: "Enabled lookahead fallback on Build server".to_owned(),
                quality: Some(1.1),
                message_id: Some("msg-build-9".to_owned()),
                ..Default::default()
            }],
            threads: vec![remote_old, remote_msg],
        },
    );

    let items = rt.state.palette_items();
    let pr_loaded = items
        .iter()
        .find(|it| it.id == "jump-env-build/far-2")
        .expect("loaded settled thread on BUILD matched by PR title must appear in Cmd+K");
    assert!(pr_loaded.settled);
    assert!(pr_loaded.subtitle.contains("PR: #3605 feat(planner): add slot lookahead"));
    assert!(pr_loaded.subtitle.contains("on Build server"));

    let older_found = items
        .iter()
        .find(|it| it.id == "jump-env-build/far-old-1")
        .expect("unloaded older settled thread on BUILD must appear in Cmd+K");
    assert!(older_found.settled);
    assert!(older_found.subtitle.contains("Settled"));
    assert!(older_found.subtitle.contains("on Build server"));

    let msg_found = items
        .iter()
        .find(|it| it.id == "jump-msg-env-build/far-old-msg")
        .expect("message match on BUILD must appear under In messages");
    assert_eq!(msg_found.group, "In messages");
    assert!(msg_found.settled);
    assert!(msg_found.subtitle.starts_with("Agent: "));

    // Clicking the unloaded older settled thread switches to BUILD and retains it in `threads`.
    click(&mut rt, "jump-env-build/far-old-1");
    assert_eq!(rt.state.environment.environment_id, BUILD);
    assert_eq!(rt.state.selected_thread.as_deref(), Some("far-old-1"));
    assert!(
        rt.state.thread_by_id("far-old-1").is_some(),
        "opening an older settled thread on another server from Cmd+K must retain its shell"
    );

    // 2. Sidebar search on the original pair matches PR titles on BUILD and waits while BUILD is pending.
    let (mut rt2, _sent2) = both();
    rt2.update(|s, _| {
        let far2 = s
            .other_servers
            .get_mut(BUILD)
            .unwrap()
            .threads
            .iter_mut()
            .find(|t| t.id == "far-2")
            .unwrap();
        far2.settled_at = Some("2026-12-18T00:00:00Z".into());
        far2.settled_override = Some("settled".into());
        far2.pull_requests.push(ThreadPullRequestLink {
            host: "github.com".to_owned(),
            repository: "acme/router-rs".to_owned(),
            number: 3605,
            url: "https://github.com/acme/router-rs/pull/3605".to_owned(),
            source: "linked".to_owned(),
            linked_at: "2026-12-18T00:00:00Z".to_owned(),
            snapshot: Some(Box::new(ThreadPullRequestSnapshot {
                state: Some("merged".to_owned()),
                title: Some("feat(planner): add slot lookahead".to_owned()),
                ..Default::default()
            })),
        });
    });
    search(&mut rt2, "planner lookahead");
    // Focused server answers empty, but BUILD is still pending -> sidebar remains pending.
    rt2.update(|s, _| {
        s.apply_event(ClientEvent::ThreadSearchResults {
            query: "planner lookahead".to_owned(),
            origin: ThreadSearchOrigin::Sidebar,
            matches: Vec::new(),
            threads: Vec::new(),
        });
    });
    settle(&mut rt2);
    assert!(
        rt2.state.is_sidebar_thread_search_pending(),
        "sidebar search must stay pending while a pooled server search is still in flight"
    );
    assert!(shows(&rt2, "sidebar-search-pending"));
    say(
        &mut rt2,
        BUILD,
        ClientEvent::ThreadSearchResults {
            query: "planner lookahead".to_owned(),
            origin: ThreadSearchOrigin::Sidebar,
            matches: Vec::new(),
            threads: Vec::new(),
        },
    );
    assert!(!rt2.state.is_sidebar_thread_search_pending());
    assert_eq!(rt2.state.sidebar_search_ids(), ["far-2"]);
    assert!(shows(&rt2, "search-result/far-2"));
}

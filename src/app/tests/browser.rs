#![forbid(unsafe_code)]

//! The Browser tab of the right panel.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use rune::{Key, PointerButton, Runtime};
use serde_json::{Value, json};

use super::harness::{
    self, click, command, commands, forget, info, key_ev, press, rect_of, runtime, says, settle,
    shows, shows_text,
};
use super::*;
use crate::client::{BrowserWatch, ClientCommand, PageEvent};
use crate::protocol::{
    BrowserNews, BrowserTabList, LocalSite, PageInput, PageNews, ScriptSettings,
};

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";
/// The size of the pages here, in their own pixels.
const PAGE: [f32; 2] = [400.0, 400.0];

/// A connected app on thread `A`, whose server has a browser.
fn live() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.environment.capabilities.server_browser = Some(true);
    state.select_thread(A.to_owned());
    forget(&sent);
    (state, sent)
}

fn tab_json(thread: &str, id: &str, url: &str) -> Value {
    json!({
        "threadId": thread, "tabId": id, "runtime": "server",
        "navStatus": { "_tag": "Success", "url": url, "title": format!("Page {id}") },
        "canGoBack": true, "canGoForward": false,
    })
}

fn listed(state: &mut AppState, thread: &str, revision: u64, tabs: &[Value]) {
    let list = json!({ "sessions": tabs, "serverEpoch": "e", "revision": revision });
    let list = BrowserTabList::from_wire(&list).unwrap();
    state.apply_event(ClientEvent::BrowserTabs { thread_id: thread.to_owned(), list });
}

fn changed(state: &mut AppState, revision: u64, tab: Value) {
    news(state, json!({
        "type": "navigated", "threadId": tab["threadId"], "tabId": tab["tabId"],
        "serverEpoch": "e", "revision": revision, "snapshot": tab,
    }));
}

fn news(state: &mut AppState, news: Value) {
    let news = BrowserNews::from_wire(&news).unwrap();
    state.apply_event(ClientEvent::BrowserTabsChanged(vec![news]));
}

/// The page the app began to watch.
fn watched(sent: &Receiver<ClientCommand>) -> BrowserWatch {
    let watch = commands(sent).into_iter().rev().find_map(|cmd| match cmd {
        ClientCommand::WatchBrowserTab(watch) => Some(*watch.expect("a page is watched")),
        _ => None,
    });
    watch.expect("a page is watched")
}

fn page_says(state: &mut AppState, watch: &BrowserWatch, news: PageEvent) {
    state.apply_event(ClientEvent::BrowserPage { watch: watch.id, news });
}

fn tells(state: &mut AppState, watch: &BrowserWatch, said: Value) {
    let news = PageNews::from_text(&said.to_string()).unwrap();
    page_says(state, watch, PageEvent::News(Box::new(news)));
}

fn control(state: &mut AppState, watch: &BrowserWatch, holder: &str, dialog: Value) {
    tells(state, watch, json!({
        "type": "control", "canOperate": true, "controller": holder, "dialog": dialog,
    }));
}

/// Shows a tab with a page that the user has control of.
fn on_page() -> (Runtime<AppState>, Receiver<ClientCommand>, BrowserWatch) {
    let (mut state, sent) = live();
    listed(&mut state, A, 1, &[tab_json(A, "t1", "http://localhost:5173/")]);
    state.open_right_panel_browser();
    let mut rt = runtime(state);
    let watch = watched(&sent);
    rt.update(|s, _| {
        page_says(s, &watch, PageEvent::Connected);
        page_says(s, &watch, PageEvent::Drawn);
        tells(s, &watch, json!({ "type": "viewport", "width": PAGE[0], "height": PAGE[1] }));
        control(s, &watch, "you", Value::Null);
    });
    settle(&mut rt);
    drain(&watch);
    (rt, sent, watch)
}

fn drain(watch: &BrowserWatch) -> Vec<PageInput> {
    watch.input.try_iter().collect()
}

/// What was done to the page, without where it is on screen.
fn done(watch: &BrowserWatch) -> Vec<Value> {
    let inputs = drain(watch).into_iter().filter(|input| !matches!(input, PageInput::Room { .. }));
    inputs.map(|input| input.to_wire().unwrap()).collect()
}

/// Where the middle of the page is in the window.
fn middle(rt: &Runtime<AppState>) -> (f32, f32) {
    let (x, y, w, h) = rect_of(rt, BROWSER_PAGE).expect("the page is on screen");
    (x + w / 2.0, y + h / 2.0)
}

fn opened(sent: &Receiver<ClientCommand>) -> Vec<String> {
    let opened = commands(sent).into_iter().filter_map(|cmd| match cmd {
        ClientCommand::OpenBrowserTab { thread_id, url } => Some(format!("{thread_id} {url}")),
        _ => None,
    });
    opened.collect()
}

// Tabs

#[test]
fn the_browser_is_there_only_if_the_server_has_one() {
    let (mut state, _sent) = live();
    assert!(state.can_open_panel_option(PanelOption::Browser));
    state.environment.capabilities.server_browser = None;
    assert!(!state.can_open_panel_option(PanelOption::Browser));
    // It was open when the server changed.
    state.open_right_panel_browser();
    let rt = runtime(state);
    assert!(shows(&rt, "browser-missing") && !shows(&rt, "browser-new"));
}

#[test]
fn an_empty_browser_lists_what_runs_on_the_server() {
    let (mut state, sent) = live();
    state.open_panel_option(PanelOption::Browser);
    let mut rt = runtime(state);
    let looks = |sent: &_, on| {
        commands(sent).iter().any(|cmd| matches!(cmd, ClientCommand::WatchLocalSites(is) if *is == on))
    };
    assert!(looks(&sent, true));
    assert!(says(&rt, "Looking for local sites"));
    assert!(rt.state.browser.address.focused, "ready to type an address");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::LocalSites(Vec::new()));
    });
    settle(&mut rt);
    assert!(shows(&rt, "browser-sites-none"));
    let site = |port: u16, thread: Option<&str>| LocalSite {
        url: format!("http://localhost:{port}"),
        port,
        process: Some("node".to_owned()),
        thread_id: thread.map(str::to_owned),
    };
    rt.update(|s, _| {
        s.apply_event(ClientEvent::LocalSites(vec![site(3000, Some(B)), site(5173, Some(A))]));
    });
    settle(&mut rt);
    let row = |rt: &_, key| rect_of(rt, key).unwrap().1;
    assert!(row(&rt, "browser-site/5173") < row(&rt, "browser-site/3000"), "its own come first");
    assert!(shows_text(&rt, "This thread"));

    click(&mut rt, "browser-site/5173");
    assert_eq!(opened(&sent), [format!("{A} http://localhost:5173/")]);
    assert!(shows(&rt, "browser-opening"));
    rt.update(|s, _| {
        let list = json!({ "sessions": [tab_json(A, "t1", "http://localhost:5173/")],
            "serverEpoch": "e", "revision": 1 });
        let tab = BrowserTabList::from_wire(&list).unwrap().tabs.remove(0);
        s.apply_event(ClientEvent::BrowserTabOpened {
            thread_id: A.to_owned(),
            result: Ok(Box::new(tab)),
        });
    });
    settle(&mut rt);
    let sent = commands(&sent);
    assert!(sent.iter().any(|cmd| matches!(cmd, ClientCommand::WatchLocalSites(false))));
    assert!(sent.iter().any(|cmd| matches!(
        cmd, ClientCommand::WatchBrowserTab(Some(watch)) if watch.tab_id == "t1"
    )));
    assert_eq!(rt.state.shown_browser_tab().unwrap().tab_id, "t1");
}

#[test]
fn a_page_that_does_not_open_says_why() {
    let (mut state, _sent) = live();
    state.open_right_panel_browser();
    let mut rt = runtime(state);
    rt.update(|s, _| {
        s.open_in_browser("http://localhost:1/");
        s.apply_event(ClientEvent::BrowserTabOpened {
            thread_id: A.to_owned(),
            result: Err("There are too many tabs".to_owned()),
        });
    });
    settle(&mut rt);
    assert!(!shows(&rt, "browser-opening"));
    assert!(says(&rt, "There are too many tabs"));
}

#[test]
fn one_page_is_watched_and_only_while_it_shows() {
    let (mut state, sent) = live();
    listed(&mut state, A, 1, &[
        tab_json(A, "t1", "http://localhost:5173/"),
        tab_json(A, "t2", "https://example.com/"),
    ]);
    let mut rt = runtime(state);
    let watches = |sent: &_| -> Vec<Option<String>> {
        let watches = commands(sent).into_iter().filter_map(|cmd| match cmd {
            ClientCommand::WatchBrowserTab(watch) => Some(watch.map(|watch| watch.tab_id)),
            _ => None,
        });
        watches.collect()
    };
    assert!(watches(&sent).is_empty(), "nobody looks at it");
    rt.update(|s, _| s.open_right_panel_browser());
    settle(&mut rt);
    assert_eq!(watches(&sent), [Some("t2".to_owned())]);
    click(&mut rt, "browser-tab/t1");
    assert_eq!(watches(&sent), [Some("t1".to_owned())]);
    rt.update(|s, _| s.open_right_panel_files());
    settle(&mut rt);
    assert_eq!(watches(&sent), [None]);
    rt.update(|s, _| s.right_panel_activate_surface("browser"));
    settle(&mut rt);
    assert_eq!(watches(&sent), [Some("t1".to_owned())]);
    // Another thread has tabs of its own.
    rt.update(|s, _| {
        s.select_thread(B.to_owned());
    });
    settle(&mut rt);
    assert_eq!(watches(&sent), [None]);
}

#[test]
fn closing_a_tab_shows_its_neighbour() {
    let (mut state, sent) = live();
    let tabs = ["t1", "t2", "t3"].map(|id| tab_json(A, id, "https://example.com/"));
    listed(&mut state, A, 1, &tabs);
    state.open_right_panel_browser();
    let mut rt = runtime(state);
    click(&mut rt, "browser-tab/t2");
    forget(&sent);
    click(&mut rt, "browser-tab-close/t2");
    let closed = commands(&sent).into_iter().any(|cmd| matches!(
        cmd, ClientCommand::CloseBrowserTab { tab_id, .. } if tab_id == "t2"
    ));
    assert!(closed);
    assert!(!shows(&rt, "browser-tab/t2"), "it goes at once");
    assert_eq!(rt.state.shown_browser_tab().unwrap().tab_id, "t3");
    rt.update(|s, _| {
        news(s, json!({ "type": "closed", "threadId": A, "tabId": "t2", "serverEpoch": "e",
            "revision": 2 }));
    });
    settle(&mut rt);
    assert_eq!(rt.state.browser_tabs().len(), 2);
    command(&mut rt, 'w', false);
    assert_eq!(rt.state.shown_browser_tab().unwrap().tab_id, "t1");
    command(&mut rt, 'w', false);
    assert!(rt.state.shown_browser_tab().is_none() && shows(&rt, "browser-new-tab"));
}

#[test]
fn an_agent_shows_a_page_without_taking_the_panel() {
    let (mut state, sent) = live();
    listed(&mut state, A, 1, &[]);
    state.open_right_panel_files();
    let mut rt = runtime(state);
    let mut tab = tab_json(A, "t1", "http://localhost:5173/");
    tab["reveal"] = json!(true);
    rt.update(|s, _| changed(s, 2, tab.clone()));
    settle(&mut rt);
    assert!(!rt.state.is_browser_visible());
    assert!(says(&rt, "The agent opened localhost:5173"));
    click(&mut rt, "banner-notice-show-page");
    assert!(rt.state.is_browser_visible() && !shows(&rt, "banner-notice"));
    assert_eq!(watched(&sent).tab_id, "t1");

    // One that insists comes up by itself, and the same request counts once.
    rt.update(|s, _| s.open_right_panel_files());
    tab["revealRequest"] = json!({ "id": "r1", "force": true });
    rt.update(|s, _| changed(s, 3, tab.clone()));
    settle(&mut rt);
    assert!(rt.state.is_browser_visible());
    rt.update(|s, _| s.open_right_panel_files());
    rt.update(|s, _| changed(s, 4, tab));
    settle(&mut rt);
    assert!(!rt.state.is_browser_visible());

    // What an agent does in the background stays there.
    let mut hidden = tab_json(A, "t2", "https://example.com/");
    hidden["reveal"] = json!(false);
    rt.update(|s, _| changed(s, 5, hidden));
    assert_eq!(rt.state.browser_tabs().len(), 1);
}

#[test]
fn a_page_in_another_thread_waits_there() {
    let (mut state, _sent) = live();
    listed(&mut state, B, 1, &[]);
    let mut tab = tab_json(B, "t1", "http://localhost:5173/");
    tab["reveal"] = json!(true);
    tab["revealRequest"] = json!({ "id": "r1", "force": true });
    changed(&mut state, 2, tab);
    assert!(!state.is_right_panel_open() && state.notice_banner.is_none());
    state.select_thread(B.to_owned());
    assert_eq!(state.shown_browser_tab().unwrap().tab_id, "t1");
}

// Using a page

#[test]
fn the_pointer_reaches_the_right_place_in_the_page() {
    let (mut rt, _sent, watch) = on_page();
    let (x, y) = middle(&rt);
    let (_, _, w, h) = rect_of(&rt, BROWSER_PAGE).unwrap();
    let scale = (w / PAGE[0]).min(h / PAGE[1]);
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 10.0 * scale, y);
    rt.pointer_up(x + 10.0 * scale, y);
    settle(&mut rt);
    let done = done(&watch);
    let said: Vec<_> = done.iter().map(|d| (d["action"].as_str().unwrap(), d["buttons"].as_u64().unwrap())).collect();
    assert_eq!(said, [("move", 0), ("down", 1), ("move", 1), ("up", 0)]);
    let at = |i: usize| ["x", "y"].map(|side| done[i][side].as_f64().unwrap().round());
    assert_eq!((at(1), at(3)), ([200.0, 200.0], [210.0, 200.0]));
    assert_eq!(rt.presented_focus_key(), Some(BROWSER_PAGE));
    assert!(rt.state.is_page_focused());
}

#[test]
fn the_right_button_and_the_wheel_belong_to_the_page() {
    let (mut rt, _sent, watch) = on_page();
    let (x, y) = middle(&rt);
    rt.window_button_down(x, y, PointerButton::Secondary);
    rt.window_button_up(x, y, PointerButton::Secondary);
    settle(&mut rt);
    let clicks = done(&watch);
    let said: Vec<_> = clicks.iter().map(|d| (d["action"].as_str().unwrap(), d["button"].as_str().unwrap())).collect();
    assert_eq!(said, [("down", "right"), ("up", "right")]);
    rt.wheel_event(rune::WheelEvent::new(0.0, -30.0).at(x, y));
    settle(&mut rt);
    let wheel = done(&watch).into_iter().find(|d| d["type"] == "wheel").unwrap();
    assert!(wheel["deltaY"].as_f64().unwrap() > 0.0, "the page moves on");
}

#[test]
fn keys_type_in_the_page_and_shortcuts_steer_the_browser() {
    let (mut rt, sent, watch) = on_page();
    let (x, y) = middle(&rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    drain(&watch);
    press(&mut rt, Key::Text("a".to_owned()));
    let typed = done(&watch);
    assert_eq!((&typed[0]["key"], &typed[0]["text"]), (&json!("a"), &json!("a")));
    // What the app would do with it by itself.
    press(&mut rt, Key::Escape);
    assert_eq!(done(&watch)[0]["key"], "Escape");
    command(&mut rt, 'c', false);
    let copy = done(&watch);
    assert_eq!(copy.iter().map(|d| d["action"].as_str().unwrap()).collect::<Vec<_>>(), ["down", "up"]);
    assert_eq!((&copy[0]["key"], copy[0].get("text")), (&json!("c"), None));
    rt.paste("pasted");
    settle(&mut rt);
    assert_eq!(done(&watch), [json!({ "type": "text", "text": "pasted" })]);
    command(&mut rt, 'r', false);
    command(&mut rt, '[', false);
    let steered: Vec<_> = done(&watch).iter().map(|d| d["type"].as_str().unwrap().to_owned()).collect();
    assert_eq!(steered.len(), 2, "{steered:?}");
    assert!(rt.state.composer.text.is_empty());

    command(&mut rt, 'l', false);
    assert!(rt.state.browser.address.focused);
    press(&mut rt, Key::Text("example.com".to_owned()));
    press(&mut rt, Key::Enter);
    let gone = done(&watch);
    assert_eq!(gone.last().unwrap()["url"], "https://example.com/");
    assert_eq!(rt.presented_focus_key(), Some(BROWSER_PAGE));
    // And back to writing to the agent.
    rt.key(key_ev(Key::Escape, false, true, false));
    settle(&mut rt);
    assert!(rt.state.composer.focused);
    command(&mut rt, 't', false);
    assert!(opened(&sent).is_empty(), "and no page opened by itself");
}

#[test]
fn keys_that_are_down_are_let_go_when_the_page_loses_the_keyboard() {
    let (mut rt, _sent, watch) = on_page();
    let (x, y) = middle(&rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    press(&mut rt, Key::Text("w".to_owned()));
    drain(&watch);
    rt.update(|_, tx| tx.focus("composer-input", false));
    settle(&mut rt);
    let up = done(&watch);
    assert_eq!((&up[0]["action"], &up[0]["key"]), (&json!("up"), &json!("w")));
}

#[test]
fn an_agent_keeps_the_page_until_the_user_takes_it() {
    let (mut rt, _sent, watch) = on_page();
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.update(|s, _| {
        control(s, &watch, "agent", Value::Null);
        tells(s, &watch, json!({ "type": "pointer", "x": 100, "y": 100, "phase": "click" }));
    });
    settle(&mut rt);
    assert!(says(&rt, "The agent is using this page") && shows(&rt, "browser-agent-pointer"));
    let (x, y) = middle(&rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    press(&mut rt, Key::Text("a".to_owned()));
    rt.update(|s, _| tells(s, &watch, json!({ "type": "clipboard", "text": "not asked for" })));
    settle(&mut rt);
    assert!(done(&watch).is_empty());
    assert!(clipboard.content().is_none());
    assert!(info(&rt, "browser-reload").disabled);
    // What r3 itself has to say covers neither the question nor the address.
    rt.update(|s, _| s.set_error_banner("Something else failed"));
    settle(&mut rt);
    let said = rect_of(&rt, "banner-error").unwrap();
    let (bar, asks) = (rect_of(&rt, "browser-chrome").unwrap(), rect_of(&rt, "browser-control").unwrap());
    assert!(bar.1 + bar.3 <= said.1 && said.1 + said.3 <= asks.1, "{bar:?} {said:?} {asks:?}");
    click(&mut rt, "browser-control-take");
    assert_eq!(done(&watch), [json!({ "type": "takeControl" })]);

    // A page nobody has is the user's with a click.
    rt.update(|s, _| control(s, &watch, "unclaimed", Value::Null));
    settle(&mut rt);
    let (x, y) = middle(&rt);
    rt.pointer_down(x, y - 60.0);
    rt.pointer_up(x, y - 60.0);
    settle(&mut rt);
    assert_eq!(done(&watch), [json!({ "type": "takeControl" })]);
    rt.update(|s, _| {
        control(s, &watch, "you", Value::Null);
        tells(s, &watch, json!({ "type": "clipboard", "text": "unprompted" }));
    });
    settle(&mut rt);
    assert!(!shows(&rt, "browser-control") && !shows(&rt, "browser-agent-pointer"));
    assert!(clipboard.content().is_none(), "clipboard stays untouched until a user gesture");
    command(&mut rt, 'c', false);
    rt.update(|s, _| tells(s, &watch, json!({ "type": "clipboard", "text": "copied there" })));
    settle(&mut rt);
    assert_eq!(clipboard.content().unwrap().text(), "copied there");
}

#[test]
fn what_the_page_asks_is_answered_once() {
    let (mut rt, _sent, watch) = on_page();
    let ask = |kind: &str| {
        json!({ "type": kind, "message": "How many?", "defaultValue": "3", "dialogId": kind })
    };
    rt.update(|s, _| control(s, &watch, "agent", ask("prompt")));
    settle(&mut rt);
    assert!(!shows(&rt, "browser-dialog"), "the agent has to answer");
    rt.update(|s, _| control(s, &watch, "you", ask("prompt")));
    settle(&mut rt);
    assert!(shows_text(&rt, "How many?"));
    click(&mut rt, "browser-dialog-answer");
    press(&mut rt, Key::Text("0".to_owned()));
    press(&mut rt, Key::Enter);
    let answers = done(&watch);
    assert_eq!(answers.len(), 1);
    assert_eq!(
        (&answers[0]["accept"], &answers[0]["promptText"], &answers[0]["dialogId"]),
        (&json!(true), &json!("30"), &json!("prompt"))
    );
    assert!(!shows(&rt, "browser-dialog"));

    rt.update(|s, _| control(s, &watch, "you", ask("confirm")));
    settle(&mut rt);
    click(&mut rt, "browser-dialog-no");
    let confirm_ans = done(&watch);
    assert_eq!(
        (&confirm_ans[0]["accept"], &confirm_ans[0]["dialogId"]),
        (&json!(false), &json!("confirm"))
    );

    let mut sign_in = ask("auth");
    sign_in["authChallengeId"] = json!("c1");
    rt.update(|s, _| control(s, &watch, "you", sign_in));
    settle(&mut rt);
    click(&mut rt, "browser-dialog-name");
    press(&mut rt, Key::Text("alice".to_owned()));
    click(&mut rt, "browser-dialog-password");
    press(&mut rt, Key::Text("hunter2".to_owned()));
    assert!(!says(&rt, "hunter2"), "it isn't shown");
    click(&mut rt, "browser-dialog-yes");
    let answer = &done(&watch)[0];
    let given = ["authChallengeId", "username", "password"].map(|key| answer[key].as_str().unwrap());
    assert_eq!(given, ["c1", "alice", "hunter2"]);
    assert!(rt.state.browser.page().unwrap().password.text.is_empty(), "nor kept");
}

#[test]
fn a_select_field_opens_as_a_list_over_the_page() {
    let (mut rt, _sent, watch) = on_page();
    let menu = json!({ "type": "selectMenu", "id": "m1", "x": 20, "y": 30, "width": 120, "height": 24,
        "selectedIndex": 0,
        "options": [{ "label": "Red" }, { "label": "Green", "disabled": true }, { "label": "Blue" }] });
    rt.update(|s, _| tells(s, &watch, menu.clone()));
    settle(&mut rt);
    assert!(shows(&rt, "browser-select") && shows_text(&rt, "Green"));
    click(&mut rt, "browser-option/1");
    assert!(done(&watch).is_empty(), "it can't be chosen");
    click(&mut rt, "browser-option/2");
    let chosen = &done(&watch)[0];
    assert_eq!(chosen["type"], "selectMenu");
    assert!(!shows(&rt, "browser-select"));
    rt.update(|s, _| tells(s, &watch, menu));
    rt.update(|s, _| tells(s, &watch, json!({ "type": "selectMenuClosed", "id": "m1" })));
    settle(&mut rt);
    assert!(!shows(&rt, "browser-select"));
}

#[test]
fn files_go_both_ways() {
    let (mut rt, sent, watch) = on_page();
    forget(&sent);
    rt.update(|s, _| {
        tells(s, &watch, json!({ "type": "fileChooser", "id": "f1", "multiple": true }));
    });
    settle(&mut rt);
    assert!(says(&rt, "The page asks for files"));
    // Stale request ID or wrong watch must not deliver files.
    rt.update(|s, _| {
        let env_id = s.environment.environment_id.clone();
        s.give_page_files_for(&env_id, watch.id, A, "t1", "stale-req", vec![PathBuf::from("/work/no.png")]);
        s.give_page_files_for(&env_id, watch.id + 99, A, "t1", "f1", vec![PathBuf::from("/work/no.png")]);
    });
    assert!(commands(&sent).is_empty(), "stale file picker callbacks must be ignored");
    rt.update(|s, _| {
        let env_id = s.environment.environment_id.clone();
        s.give_page_files_for(&env_id, watch.id, A, "t1", "f1", vec![PathBuf::from("/work/a.png")]);
    });
    settle(&mut rt);
    assert!(!shows(&rt, "browser-files"));
    let given = commands(&sent).into_iter().find_map(|cmd| match cmd {
        ClientCommand::GiveBrowserFiles { tab_id, request, paths, .. } => Some((tab_id, request, paths)),
        _ => None,
    });
    assert_eq!(given.unwrap(), ("t1".to_owned(), "f1".to_owned(), vec![PathBuf::from("/work/a.png")]));

    // Server-supplied path traversal in download filenames is sanitized to the basename.
    rt.update(|s, _| {
        tells(
            s,
            &watch,
            json!({ "type": "download", "id": "d1", "fileName": "../../report.pdf", "sizeBytes": 9 }),
        );
    });
    settle(&mut rt);
    assert!(says(&rt, "Downloaded report.pdf"));
    rt.update(|s, _| {
        let env_id = s.environment.environment_id.clone();
        let file = s.browser.page().unwrap().download.clone().unwrap().file;
        assert_eq!(file.name, "report.pdf");
        s.save_page_file_for(&env_id, A, "t1", &file, PathBuf::from("/work/report.pdf"));
    });
    let saved = commands(&sent).into_iter().any(|cmd| matches!(
        cmd, ClientCommand::SaveBrowserDownload { download, .. } if download == "d1"
    ));
    assert!(saved);

    // Unprompted remote clipboard writes are ignored without a recent local copy/cut gesture.
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.update(|s, _| tells(s, &watch, json!({ "type": "clipboard", "text": "spoofed" })));
    settle(&mut rt);
    assert!(clipboard.content().is_none());
}

#[test]
fn a_download_that_macos_will_not_check_says_so() {
    let (mut state, _sent) = live();
    let saved = |quarantined| ClientEvent::BrowserDownloadSaved {
        to: PathBuf::from("/Volumes/USB/tool.dmg"),
        result: Ok(()),
        quarantined,
    };
    state.apply_event(saved(true));
    assert_eq!(state.notice_banner.as_deref(), Some("Saved /Volumes/USB/tool.dmg"));
    assert!(state.error_banner.is_none());

    state.clear_notice_banner();
    state.apply_event(saved(false));
    assert!(state.notice_banner.is_none());
    let warning = state.error_banner.as_deref().expect("a warning that stays until it is read");
    assert!(warning.contains("/Volumes/USB/tool.dmg") && warning.contains("without macOS quarantine"));
}

#[test]
fn each_thing_that_goes_wrong_says_what_it_is() {
    let (mut rt, sent, watch) = on_page();
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    let mut failed = tab_json(A, "t1", "http://localhost:5173/");
    failed["navStatus"] = json!({ "_tag": "LoadFailed", "url": "http://localhost:5173/", "title": "",
        "code": -102, "description": "ERR_CONNECTION_REFUSED" });
    rt.update(|s, _| changed(s, 2, failed));
    settle(&mut rt);
    assert!(says(&rt, "localhost:5173 didn’t load") && says(&rt, "Is the server running?"));
    drain(&watch);
    click(&mut rt, "browser-try-again");
    assert_eq!(done(&watch).len(), 1);

    rt.update(|s, _| page_says(s, &watch, PageEvent::Lost));
    settle(&mut rt);
    assert!(says(&rt, "Connecting to the page again"));
    rt.update(|s, _| {
        page_says(s, &watch, PageEvent::NeedsSetup(crate::protocol::HostSetup {
            libraries: true,
            command: "sudo apt install libnss3".to_owned(),
        }));
    });
    settle(&mut rt);
    click(&mut rt, "browser-setup-copy");
    assert_eq!(clipboard.content().unwrap().text(), "sudo apt install libnss3");
    forget(&sent);
    click(&mut rt, "browser-retry");
    let again = watched(&sent);
    assert_ne!(again.id, watch.id);
    rt.update(|s, _| page_says(s, &watch, PageEvent::Unavailable("late".to_owned())));
    settle(&mut rt);
    assert!(!says(&rt, "late"), "the page before has no say any more");
    rt.update(|s, _| page_says(s, &again, PageEvent::Gone));
    settle(&mut rt);
    assert!(shows(&rt, "browser-new-tab"));
}

#[test]
fn a_page_is_watched_again_after_the_server_was_gone() {
    let (mut rt, sent, _watch) = on_page();
    let descriptor = rt.state.environment.clone();
    let connection = rt.state.connection.clone();
    let ConnectionState::Connected { base_url, .. } = connection else { panic!() };
    forget(&sent);
    rt.update(|s, _| {
        s.last_connected_server_key = s.draft_server_key();
        s.apply_event(ClientEvent::Connected {
            base_url, bearer_token: String::new(), descriptor: Box::new(descriptor), ws_live: true, paired_over_https: false,
            via_t3_connect: false,
        });
        if s.selected_thread.is_none() {
            s.select_thread(A.to_owned());
        }
    });
    settle(&mut rt);
    let sent = commands(&sent);
    assert!(sent.iter().any(|cmd| matches!(cmd, ClientCommand::ListBrowserTabs { thread_id } if thread_id == A)));
    assert!(sent.iter().any(|cmd| matches!(cmd, ClientCommand::WatchBrowserTab(Some(_)))));
}

// Links and scripts

#[test]
fn links_to_the_servers_own_sites_open_where_they_can_be_reached() {
    let (mut state, sent) = live();
    state.connection = ConnectionState::Connected {
        base_url: "https://box.example.com".to_owned(),
        ws_live: true,
    };
    state.handle_markdown_link("http://localhost:5173/a?b=c");
    assert!(state.is_browser_visible());
    assert_eq!(opened(&sent), [format!("{A} http://localhost:5173/a?b=c")]);
    // One that is open comes to the front.
    listed(&mut state, A, 1, &[tab_json(A, "t1", "http://localhost:5173/")]);
    state.open_in_browser("http://localhost:5173");
    assert!(opened(&sent).is_empty());
    assert_eq!(state.shown_browser_tab().unwrap().tab_id, "t1");
    assert_eq!(state.outside_address(), None, "this computer can't reach it");
}

#[test]
fn a_script_opens_the_site_it_serves() {
    let (mut state, sent) = live();
    let project = state.active_thread().unwrap().project_id.clone();
    let script = |id: &str, opens: bool| json!({
        "id": id, "name": id, "command": "npm run dev", "icon": "play", "runOnWorktreeCreate": false,
        "previewUrl": "localhost:5173", "autoOpenPreview": opens,
    });
    let settings = json!({ "projectSettingsOverrides": {
        project: { "defaultProjectScripts": [script("dev", true), script("quiet", false)] },
    } });
    state.script_settings = ScriptSettings::from_settings(&settings);
    state.run_script("quiet");
    assert!(opened(&sent).is_empty());
    state.run_script("dev");
    assert_eq!(opened(&sent), [format!("{A} http://localhost:5173/")]);
}

#[test]
fn the_page_keeps_the_keyboard_when_the_window_changes_size() {
    let (mut rt, _sent, _watch) = on_page();
    let (x, y) = middle(&rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    assert_eq!(rt.presented_focus_key(), Some(BROWSER_PAGE));
    for size in [(1100.0, 700.0), (820.0, 620.0), (1500.0, 1000.0)] {
        rt.set_viewport(size, 2.0);
        settle(&mut rt);
        assert_eq!(rt.presented_focus_key(), Some(BROWSER_PAGE), "{size:?}");
    }
}

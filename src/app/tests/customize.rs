#![forbid(unsafe_code)]

//! Changing r3 by asking an agent for it: what goes out, what a reply does to the window, and
//! the way back.

use std::sync::mpsc::Receiver;

pub(super) use super::harness::{info, says, shows};
use super::harness::{self, TICK, apply_scene, click_rect, forget, mount, settle_frames, write};
use super::*;
use crate::client::ClientCommand;
use crate::custom::guide::is_request;
use crate::custom::store::{Fate, tests::TempStore};
use crate::custom::{Custom, cli, demo};

pub(super) const A: &str = "thr-rune-port";
pub(super) const B: &str = "thr-ws-backpressure";

/// A connected app on thread `A`, and the commands it puts on the wire.
pub(super) fn live() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    let thread = state.threads.iter_mut().find(|t| t.id == A).unwrap();
    thread.status = "idle".to_owned();
    state.select_thread(A.to_owned());
    forget(&sent);
    (state, sent)
}

pub(super) fn runtime(state: AppState) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle_frames(&mut rt, 50);
    rt
}

pub(super) fn settle(rt: &mut Runtime<AppState>) {
    // The tests change the state behind the window's back; colors and sizes take a moment to
    // get where they are going.
    settle_frames(rt, 50);
}

/// [`click`] on something further down a page.
pub(super) fn scroll_and_click(rt: &mut Runtime<AppState>, key: &str) {
    rt.update(|_, tx| tx.scroll_into_view(key));
    settle(rt);
    click(rt, key);
}

pub(super) fn click(rt: &mut Runtime<AppState>, key: &str) {
    harness::click(rt, key);
    settle_frames(rt, 30);
}

pub(super) fn press(rt: &mut Runtime<AppState>, key: Key, mods: rune::Mods) {
    rt.key(KeyEvent { key, mods });
    settle(rt);
}

fn toggle_all(rt: &mut Runtime<AppState>) {
    let mods = rune::Mods { cmd: true, shift: true, alt: true, ..rune::Mods::default() };
    press(rt, Key::Command('u'), mods);
}

/// The next message put on the wire: the thread and what the agent reads.
pub(super) fn next_message(sent: &Receiver<ClientCommand>) -> (String, String) {
    sent.try_iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage { thread_id, draft, .. } => Some((thread_id, draft.text)),
            ClientCommand::LaunchThread(launch) => {
                Some((launch.thread_id.unwrap_or_default(), launch.initial_prompt?))
            }
            _ => None,
        })
        .expect("a message was sent")
}

pub(super) fn say(state: &mut AppState, words: &str) {
    write(state, words);
    assert!(state.submit_composer(), "{words:?} was sent");
}

pub(super) fn answer(state: &mut AppState, thread: &str, id: &str, text: &str, streaming: bool) {
    let items = state.timelines.get_mut(thread).unwrap();
    let at = items.iter().position(
        |item| matches!(item, TimelineItem::AssistantMessage { message_id, .. } if message_id == id),
    );
    let reply = TimelineItem::AssistantMessage {
        id: format!("item-{id}"),
        message_id: id.to_owned(),
        text: text.to_owned(),
        streaming,
        timestamp: "now".to_owned(),
        meta: None,
    };
    match at {
        Some(at) => items[at] = reply,
        None => items.push(reply),
    }
}

/// Starts r3 again with the files in `store`, on the same conversation in `A`.
pub(super) fn restart(store: &TempStore, items: Vec<TimelineItem>) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    let (mut state, sent) = live();
    state.custom = Custom::new(Some(store.0.clone()));
    state.timelines.insert(A.to_owned(), items);
    (runtime(state), sent)
}

/// Runs `r3 ui` with `args`, as from a shell beside the running r3.
pub(super) fn shell(store: &TempStore, args: &[&str], input: &str) -> String {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    cli::command(&store.0, &args, |_| Ok(input.to_owned())).unwrap_or_else(|e| panic!("{args:?}: {e:?}"))
}

/// Applies `patch` as an agent's reply would.
pub(super) fn apply(rt: &mut Runtime<AppState>, patch: &str) {
    let change = crate::custom::spec::Change::parse(patch).expect("parses");
    let id = format!("test-{}#0", rt.state.custom.history.len());
    let applied = rt.state.apply_ui_change(A, &id, &change);
    assert!(applied, "{:?}", rt.state.custom.threads.failures);
    settle(rt);
}

#[test]
fn a_request_brings_the_guide_and_shows_only_the_users_words() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    say(&mut rt.state, "/ui Hide the usage button");
    let (thread, first) = next_message(&sent);
    assert_eq!(thread, A);
    assert!(first.starts_with("Hide the usage button\n"), "the user's words come first");
    assert!(first.contains("r3-ui") && first.contains("nav-automations"), "how to do it, and the keys");
    assert!(!first.contains("Audit WebSocket"), "what is on screen is described, not quoted");
    assert!(rt.state.custom.is_linked(A));
    settle(&mut rt);
    assert!(says(&rt, "Hide the usage button") && !says(&rt, "r3_ui_context"));
    assert!(shows(&rt, "custom-linked-banner"));

    // The agent remembers, so the next message is short.
    say(&mut rt.state, "And the automations button");
    let (_, second) = next_message(&sent);
    assert!(second.starts_with("And the automations button"));
    assert!(second.len() * 3 < first.len(), "{} after {}", second.len(), first.len());

    // Another thread has nothing to do with it.
    rt.state.select_thread("thr-relay-reconnect".to_owned());
    say(&mut rt.state, "Fix the tunnel");
    assert_eq!(next_message(&sent).1, "Fix the tunnel");
}

#[test]
fn a_reply_changes_the_window_once_it_is_finished_and_undo_brings_it_back() {
    let (mut state, _sent) = live();
    say(&mut state, "/ui Warm paper");
    let mut rt = runtime(state);
    // It takes room from wide messages.
    rt.state.toggle_thread_workspace_card();
    settle(&mut rt);
    let dark = info(&rt, "rail-shell").fill;
    assert!(shows(&rt, "toolbar-diff"));

    let half = &demo::PAPER[..demo::PAPER.len() / 2];
    answer(&mut rt.state, A, "m1", half, true);
    settle(&mut rt);
    assert_eq!(info(&rt, "rail-shell").fill, dark, "half a change does nothing");
    assert!(says(&rt, "Writing"), "but there is a card for it");

    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    assert_ne!(info(&rt, "rail-shell").fill, dark);
    assert!(!rt.state.is_dark_theme(), "a light canvas makes a light r3");
    assert!(!shows(&rt, "toolbar-diff") && shows(&rt, "toolbar-thread-title"));
    assert_eq!(info(&rt, "timeline-content").rect[2], 820.0);
    assert_eq!(info(&rt, "nav-bar").opacity, 0.8);
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Applied);

    click(&mut rt, "ui-change/m1#0/undo");
    assert_eq!(info(&rt, "rail-shell").fill, dark);
    assert!(shows(&rt, "toolbar-diff"));
    settle(&mut rt);
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Undone, "and it stays undone");

    click(&mut rt, "ui-change/m1#0/apply");
    assert_ne!(info(&rt, "rail-shell").fill, dark, "until it is applied again");
}

#[test]
fn nothing_changes_r3_without_being_asked() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    assert!(shows(&rt, "toolbar-diff"), "the thread was never asked to change r3");
    assert!(rt.state.custom.history.is_empty());

    // Asking for something now doesn't apply what was there before.
    say(&mut rt.state, "/ui Something else");
    settle(&mut rt);
    assert!(shows(&rt, "toolbar-diff"));
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Seen);

    // Neither does an offer.
    answer(&mut rt.state, A, "m2", demo::OFFER, false);
    settle(&mut rt);
    assert!(rt.state.custom.history.is_empty());
    click(&mut rt, "ui-change/m2#1/apply");
    assert_eq!(rt.state.custom.history.len(), 1);
    assert_eq!(rt.state.custom.history[0].name, "Moss");
}

#[test]
fn a_thread_that_changed_r3_can_go_on_about_something_else() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    say(&mut rt.state, "/ui Warm paper");
    assert!(is_request(&next_message(&sent).1));
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Applied);

    // Everything else goes out just as it was typed, however long it goes on.
    let question = "What does this API send back for an unknown id?";
    for _ in 0..30 {
        say(&mut rt.state, question);
        assert_eq!(next_message(&sent).1, question);
    }
    // A change in the reply to that waits for the user.
    answer(&mut rt.state, A, "m2", demo::STATUS_BAR, false);
    settle(&mut rt);
    assert_eq!(rt.state.custom.threads.changes["m2#0"], Fate::Seen);
    assert_eq!(rt.state.custom.history.len(), 1);
    assert!(!shows(&rt, "panel/status"));
    click(&mut rt, "ui-change/m2#0/apply");
    assert!(shows(&rt, "panel/status"));

    // Asking with `/ui` again brings the guide, which the agent may have forgotten by now.
    say(&mut rt.state, "/ui A page for my standup");
    let (_, text) = next_message(&sent);
    assert!(is_request(&text) && text.contains("r3-panel"), "{text}");
    answer(&mut rt.state, A, "m3", demo::STANDUP, false);
    settle(&mut rt);
    assert_eq!(rt.state.custom.threads.changes["m3#0"], Fate::Applied);
}

#[test]
fn every_request_says_that_it_is_one() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    // The same words with nothing new on screen, more often than the guide goes along.
    for n in 0..30 {
        say(&mut rt.state, "/ui Bigger");
        let (_, text) = next_message(&sent);
        assert!(is_request(&text) && text.contains("r3-ui"), "message {n}: {text}");
        assert!(text.starts_with("Bigger\n"), "message {n}");
    }
    say(&mut rt.state, "Bigger");
    assert_eq!(next_message(&sent).1, "Bigger");
}

#[test]
fn a_message_sent_early_doesnt_take_back_the_request_before_it() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    say(&mut rt.state, "/ui Warm paper");
    answer(&mut rt.state, A, "m1", &demo::PAPER[..60], true);
    settle(&mut rt);
    say(&mut rt.state, "And how are the tests doing?");
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    answer(&mut rt.state, A, "m2", demo::STATUS_BAR, false);
    settle(&mut rt);
    let changes = &rt.state.custom.threads.changes;
    assert_eq!((changes["m1#0"], changes["m2#0"]), (Fate::Applied, Fate::Seen));
}

#[test]
fn a_mistake_changes_nothing_and_the_agent_hears_of_it() {
    let (mut state, sent) = live();
    say(&mut state, "/ui Focus mode");
    next_message(&sent);
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::MISTAKE, false);
    settle(&mut rt);
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Failed);
    assert!(rt.state.custom.doc.is_empty(), "not even the half of it that was right");
    assert!(says(&rt, "opacitty"));

    click(&mut rt, "ui-change/m1#0/fix");
    let (_, asked) = next_message(&sent);
    assert!(asked.contains("Focus mode") && asked.contains("opacitty"), "{asked}");

    // Or in the user's own next message.
    answer(&mut rt.state, A, "m2", demo::MISTAKE, false);
    settle(&mut rt);
    say(&mut rt.state, "Try again");
    let (_, told) = next_message(&sent);
    assert!(told.starts_with("Try again") && told.contains("was not applied"), "{told}");
    say(&mut rt.state, "And again");
    assert!(!next_message(&sent).1.contains("was not applied"), "once is enough");
}

#[test]
fn one_shortcut_leads_back_from_anywhere() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    let shipped = info(&rt, "rail-shell").fill;
    apply(
        &mut rt,
        r##"{"theme":{"canvas":"#f6efe2"},
            "rules":{"all":{"match":{"role":"button"},"set":{"hide":true}},
                     "b":{"match":"toolbar-*","set":{"hide":true}}},
            "layout":{"rail":"hidden"}}"##,
    );
    assert!(!shows(&rt, "nav-rail") && !shows(&rt, "palette-toggle"));

    toggle_all(&mut rt);
    assert_eq!(info(&rt, "rail-shell").fill, shipped);
    assert!(shows(&rt, "nav-bar") && shows(&rt, "palette-toggle"));

    // Also over a dialog, and Settings itself is always whole.
    rt.state.open_customize_settings();
    settle(&mut rt);
    toggle_all(&mut rt);
    assert!(!rt.state.custom.off);
    for key in ["settings-close-btn", "custom-toggle", "custom-ask-send"] {
        assert!(shows(&rt, key), "{key}");
    }
}

/// How everything in the request cards looks and what it says: all but where it is in the window,
/// and how wide the window lets it be.
fn request_cards(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements()
        .iter()
        .filter(|e| e.path.contains("request%2F") && !e.exiting)
        .map(|e| {
            let paint = (e.fill, e.text_color, e.opacity);
            format!("{:?} {:?} {:?} {paint:?}", e.key, e.text, e.label)
        })
        .collect()
}

#[test]
fn requests_are_shown_as_r3_made_them_whatever_a_rule_is_about() {
    let (mut state, _sent) = live();
    state.select_thread(B.to_owned());
    let mut rt = runtime(state);
    let before = request_cards(&rt);
    for words in ["vp test run", "Answer below", "Staging NPM Publish Token"] {
        assert!(before.iter().any(|e| e.contains(words)), "{words} in {before:#?}");
    }
    let order = |rt: &Runtime<AppState>| {
        ["request/w-app", "request/w-ask", "request/w-secret"].map(|key| info(rt, key).rect)
    };
    // One under the other, each with room for its words.
    let whole = |rects: &[[f32; 4]; 3]| {
        rects.windows(2).all(|two| two[0][1] + two[0][3] <= two[1][1] + 0.5)
            && rects.iter().all(|[x, _, w, h]| *x >= 0.0 && *w > 400.0 && *h > 50.0)
    };
    assert!(whole(&order(&rt)), "{:?}", order(&rt));

    let sets = [
        r#""set":{"hide":true}"#,
        r##""set":{"text":"Yes","color":"#101010","fill":"#101010","opacity":0.1,"size":8}"##,
    ];
    let moves = [r#""move":{"last":"nav-rail"}"#, r#""move":{"after":"item/w-1"}"#];
    let keys = [r#""*/w-app""#, r#""*-42""#, r#""*w-ask*""#, r#""item/*""#, r#""turn/*""#];
    let others = [
        r#"{"text":"*"}"#,
        r#"{"text":"*Publish*"}"#,
        r#"{"role":"button"}"#,
        r#"{"role":"group"}"#,
        r#"{"role":"text"}"#,
        r#"{"key":"*","within":"timeline-content"}"#,
        r#"{"role":"text","within":"item/w-app"}"#,
        r#"{"role":"text","within":"request/*"}"#,
    ];
    // And everything the request is in, by its own key.
    let card = info(&rt, "request/w-app").path;
    let around: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| card.starts_with(&format!("{}/", e.path)))
        .filter_map(|e| Some(format!("\"{}\"", e.key?)))
        .collect();
    assert!(around.len() > 4, "{around:?}");
    let keyed = keys.iter().flat_map(|of| sets.iter().chain(&moves).map(move |what| (*of, *what)));
    let rest = others.iter().flat_map(|of| sets.iter().map(move |what| (*of, *what)));
    let rest = rest.chain(around.iter().flat_map(|of| sets.iter().map(move |what| (of.as_str(), *what))));
    for (of, what) in keyed.chain(rest) {
        let patch = format!(r#"{{"rules":{{"x":{{"match":{of},{what}}}}}}}"#);
        let change = crate::custom::spec::Change::parse(&patch).unwrap();
        if !rt.state.apply_ui_change(A, "x#0", &change) {
            let why = &rt.state.custom.threads.failures["x#0"];
            assert!(why[0].contains("holds the rest of the window"), "{patch}: {why:?}");
            continue;
        }
        settle(&mut rt);
        assert_eq!(request_cards(&rt), before, "{of} {what}");
        assert!(whole(&order(&rt)), "{of} {what}: {:?}", order(&rt));
        rt.state.undo_ui_change();
        settle(&mut rt);
    }
}

/// Checks that every word of the requests in `B` can be read, which is the open thread.
pub(super) fn requests_can_be_read(rt: &Runtime<AppState>, with: &str) {
    let all = rt.elements();
    let words = all.iter().filter(|e| e.path.contains("request%2Fw-") && !e.exiting);
    let mut read = 0;
    for e in words.filter(|e| e.text.is_some()) {
        let mut back = rune::Color::WHITE;
        for behind in all.iter().filter(|b| b.path.len() < e.path.len()) {
            if e.path.starts_with(&format!("{}/", behind.path)) {
                back = rune_kit::over(behind.fill, back);
            }
        }
        let ink = e.text_color.expect("a color");
        let contrast = crate::custom::color::ink_contrast(ink, back);
        assert!(contrast >= 2.4, "{:?} is {ink:?} on {back:?} ({contrast}) with {with}", e.text);
        read += 1;
    }
    assert!(read > 12, "{read} texts with {with}");
}

#[test]
fn no_theme_makes_a_request_unreadable() {
    let (mut state, _sent) = live();
    state.select_thread(B.to_owned());
    let mut rt = runtime(state);
    for theme in [
        r##"{"colors":{"text":"transparent","textMuted":"#ffffff00","heading":"#00000001"}}"##,
        r##"{"canvas":"#fdf6e3","colors":{"text":"#fdf6e3","card":"#fdf6e3","warning":"#fdf6e3"}}"##,
        r##"{"canvas":"#00000000","text":"#00000000"}"##,
    ] {
        let patch = format!(r#"{{"theme":{theme}}}"#);
        let change = crate::custom::spec::Change::parse(&patch).unwrap();
        if !rt.state.apply_ui_change(A, "t#0", &change) {
            continue; // refused outright, which is as good
        }
        settle(&mut rt);
        requests_can_be_read(&rt, theme);
        rt.state.undo_ui_change();
    }
}

#[test]
fn what_asks_for_a_decision_cant_be_hidden_or_changed() {
    let (mut state, _sent) = live();
    state.select_thread(B.to_owned());
    let mut rt = runtime(state);
    let asks = ["review-request/req-42"];
    let before: Vec<_> = asks.iter().map(|key| info(&rt, key)).collect();
    apply(
        &mut rt,
        r##"{"rules":{
            "a":{"match":{"role":"button"},"set":{"hide":true}},
            "b":{"match":{"text":"*"},"set":{"text":"Yes","color":"#ff0000"}},
            "c":{"match":{"key":"composer-*"},"set":{"fill":"#00ff00"}},
            "d":{"match":"chat-composer*","set":{"hide":true}},
            "e":{"match":{"key":"*banner*"},"set":{"hide":true}}}}"##,
    );
    for (key, was) in asks.iter().zip(before) {
        let now = info(&rt, key);
        assert_eq!((now.fill, now.label.clone()), (was.fill, was.label.clone()), "{key}");
        assert!(now.rect[2] > 20.0 && now.rect[3] > 12.0, "{key} has room: {:?}", now.rect);
    }
    for key in ["request/*", "settings", "confirm-delete", "banner-error"] {
        let patch = format!(r#"{{"rules":{{"x":{{"match":"{key}","set":{{"hide":true}}}}}}}}"#);
        let change = crate::custom::spec::Change::parse(&patch).unwrap();
        assert!(!rt.state.apply_ui_change(A, "x#0", &change), "{key}");
    }
}

#[test]
fn rules_reach_every_part_of_the_window() {
    let (mut state, _sent) = live();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    let (auto, title) = (info(&rt, "nav-automations").rect, info(&rt, "toolbar-thread-title"));
    let size = |rt: &Runtime<AppState>, key: &str| info(rt, key).text_style.unwrap().size;
    let was = size(&rt, "toolbar-thread-title");
    apply(
        &mut rt,
        r##"{"rules":{
            "rows":{"match":"thread/*","set":{"fill":"#123456","radius":3}},
            "title":{"match":"toolbar-thread-title","set":{"size":19,"text":"My thread","color":"#ffcc00"}},
            "swap":{"match":"nav-automations","move":{"before":"nav-prs"}},
            "header":{"match":"pinned-section-header","set":{"hide":true}},
            "card":{"match":"composer-card","set":{"radius":2,"fill":"raised"}},
            "far":{"match":"toolbar-nav-div","move":{"last":"nav-bar"}}}}"##,
    );
    let painted = rt
        .elements()
        .into_iter()
        .filter(|e| (e.fill, e.radius) == (rune::Color::srgb(0x123456), 3.0))
        .count();
    assert_eq!(painted, 3, "each row in the thread list once");
    assert_eq!(info(&rt, "pinned-section-header").rect[3], 0.0, "and what is between them");
    assert!(!says(&rt, "Pinned"));
    assert_eq!(info(&rt, "composer-card").radius, 2.0);
    let now = info(&rt, "toolbar-thread-title");
    assert_eq!(now.text.as_deref(), Some("My thread"));
    assert_eq!((size(&rt, "toolbar-thread-title"), was < 19.0), (19.0, true));
    assert_ne!(now.text_color, title.text_color);
    assert!(info(&rt, "nav-automations").rect[0] < info(&rt, "nav-prs").rect[0]);
    assert!(info(&rt, "nav-automations").rect[0] < auto[0], "it moved left in the top bar");
    assert!(info(&rt, "toolbar-nav-div").rect[1] < 48.0, "in the top bar");
    assert!(rt.state.custom.look.unmet().is_empty(), "{:?}", rt.state.custom.look.unmet());

    // A press still does what it did.
    click(&mut rt, "nav-automations");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Automations);
    click(&mut rt, "nav-hub");
    click(&mut rt, "sidebar-toggle");
    click(&mut rt, &format!("thread/{B}"));
    assert_eq!(rt.state.selected_thread.as_deref(), Some(B));
}

const PROBE: &str = r#"
const ui = require("@rune/ui");
module.exports = { render() { return ui.row({ key: "probe", w: "full", h: 22, fill: "accent" }, [ui.text("probe")]); } };
"#;

fn probe(place: &str) -> crate::custom::spec::Change {
    let patch = format!(r#"{{"name":"probe","panels":{{"probe":{{"place":{place}}}}}}}"#);
    let mut change = crate::custom::spec::Change::parse(&patch).unwrap();
    change.sources.insert("probe".to_owned(), PROBE.to_owned());
    change
}

#[test]
fn a_panel_shows_in_every_place_and_the_page_makes_room() {
    for (name, slot, _) in crate::custom::spec::Slot::ALL {
        let beside = ["dock-left", "dock-right", "float-bottom-left", "rail"].contains(&name);
        let rails: &[&str] = if beside { &["left", "right", "hidden"] } else { &["left"] };
        for rail in rails {
            let (state, _sent) = live();
            let mut rt = runtime(state);
            apply(&mut rt, &format!(r#"{{"layout":{{"rail":"{rail}"}}}}"#));
            assert!(rt.state.apply_ui_change(A, "p#0", &probe(&format!("\"{name}\""))));
            if slot == crate::custom::spec::Slot::Page {
                rt.state.open_panel_page("probe");
            } else if slot == crate::custom::spec::Slot::HubBand {
                rt.state.switch_tab(WorkspaceTab::Master);
            } else if matches!(
                slot,
                crate::custom::spec::Slot::SidebarTop | crate::custom::spec::Slot::SidebarBottom
            ) {
                rt.state.sidebar.set_open(true);
            }
            settle(&mut rt);
            let place = format!("{name} with the rail {rail}");
            let [x, y, w, h] = info(&rt, "panel/probe").rect;
            assert!(w > 8.0 && h > 8.0, "{place}: {w} by {h}");
            assert!(x >= 0.0 && y >= 0.0 && x + w <= 1360.5 && y + h <= 860.5, "{place}: {x} {y} {w} {h}");
            if slot == crate::custom::spec::Slot::HubBand {
                let [cx, cy, cw, ch] = info(&rt, "master-home-composer-wrap").rect;
                let apart = x + w <= cx + 0.5 || cx + cw <= x + 0.5 || y + h <= cy + 0.5 || cy + ch <= y + 0.5;
                assert!(apart, "{place} is over the Hub composer");
                assert!(cw > 400.0, "{place} leaves room to write in Hub: {cw}");
            } else if slot != crate::custom::spec::Slot::Page {
                let [cx, cy, cw, ch] = info(&rt, "composer-card").rect;
                let apart = x + w <= cx + 0.5 || cx + cw <= x + 0.5 || y + h <= cy + 0.5 || cy + ch <= y + 0.5;
                assert!(apart || name.starts_with("float"), "{place} is over the composer");
                assert!(cw > 400.0, "{place} leaves room to write: {cw}");
            }
        }
    }
}

#[test]
fn panels_go_beside_and_in_place_of_elements() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    let auto = info(&rt, "nav-automations").rect;
    assert!(rt.state.apply_ui_change(A, "p#0", &probe(r#"{"replace":"nav-automations"}"#)));
    settle(&mut rt);
    assert!(!shows(&rt, "nav-automations"));
    assert_eq!(info(&rt, "panel/probe").rect[0], auto[0]);

    assert!(rt.state.apply_ui_change(A, "p#1", &probe(r#"{"before":"composer-card"}"#)));
    settle(&mut rt);
    let (panel, card) = (info(&rt, "panel/probe").rect, info(&rt, "composer-card").rect);
    assert!(panel[1] + panel[3] <= card[1] + 0.5 && panel[1] > 400.0, "{panel:?} above {card:?}");
    assert!(shows(&rt, "nav-automations"), "what it stood in for is back");

    assert!(!rt.state.apply_ui_change(A, "p#2", &probe(r#"{"replace":"composer-user-input-panel"}"#)));
}

#[test]
fn a_page_of_its_own_opens_acts_and_goes_away() {
    let (mut state, _sent) = live();
    say(&mut state, "/ui A standup page");
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::STANDUP, false);
    settle(&mut rt);
    let mods = rune::Mods { cmd: true, shift: true, ..rune::Mods::default() };
    press(&mut rt, Key::Command('y'), mods);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Panel);
    assert!(says(&rt, "Needs me") && says(&rt, "Audit WebSocket Ack window backpressure"));

    // Its field is a real one, and what is typed in it goes to its script.
    let (x, y) = rt.find("panel-input/note").expect("the note field");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt);
    for ch in "Ship it".chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(&mut rt);
    assert_eq!(&*rt.state.custom.inputs["standup/note"].text, "Ship it");
    assert_eq!(rt.state.custom.panels.get("standup").unwrap().keeps("note"), Some("Ship it".into()));

    // A row in it opens the thread it is about.
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.label.as_deref() == Some("Audit WebSocket Ack window backpressure") && e.path.contains("panel-page"))
        .expect("the row");
    click_rect(&mut rt, row.rect);
    settle(&mut rt);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(B));

    click(&mut rt, "nav-page/standup");
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat, "a page that is gone isn't left open");
    assert!(!shows(&rt, "nav-page/standup"));
}

#[test]
fn a_panel_that_breaks_says_so_and_takes_nothing_else_down() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    let mut change = probe("\"statusbar\"");
    change.sources.insert(
        "probe".to_owned(),
        r#"const ui = require("@rune/ui"); const r3 = require("@r3/host");
           module.exports = { render() { if (!r3.thread()) throw new Error("no thread"); return ui.text("ok so far"); } };"#
            .to_owned(),
    );
    assert!(rt.state.apply_ui_change(A, "p#0", &change));
    settle(&mut rt);
    assert!(says(&rt, "ok so far"));
    rt.state.selected_thread = None;
    settle(&mut rt);
    assert!(says(&rt, "probe has a problem"));
    assert!(shows(&rt, "nav-bar"));

    // One that can't run at all isn't taken up in the first place.
    for bad in ["module.exports = {", "while (true) {}", "module.exports = { render() { return fetch('https://a.b'); } };"] {
        change.sources.insert("probe".to_owned(), bad.to_owned());
        assert!(!rt.state.apply_ui_change(A, "p#1", &change), "{bad}");
    }
    assert_eq!(rt.state.custom.history.len(), 1);
}

#[test]
fn every_page_is_drawn_from_what_is_there_under_a_heavy_look() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    apply(
        &mut rt,
        r##"{"theme":{"canvas":"#101510","accent":"#8fbf6a","radius":2,"textScale":1.15},
            "layout":{"chatWidth":"full","rail":"right"},
            "rules":{"a":{"match":{"role":"button"},"set":{"radius":1}},
                     "b":{"match":{"within":"workspace-main","role":"text"},"set":{"tracking":0.2}},
                     "c":{"match":{"key":"rail-prs","page":"usage"},"set":{"hide":true}},
                     "d":{"match":"thread/*","set":{"borderWidth":1}}}}"##,
    );
    assert!(rt.state.apply_ui_change(A, "p#0", &probe("\"dock-right\"")));
    for tab in [
        WorkspaceTab::Chat,
        WorkspaceTab::PullRequests,
        WorkspaceTab::Automations,
        WorkspaceTab::Usage,
        WorkspaceTab::Files,
        WorkspaceTab::Diff,
    ] {
        rt.state.switch_tab(tab);
        settle(&mut rt);
        assert_eq!(shows(&rt, "rail-prs"), tab != WorkspaceTab::Usage, "{tab:?}");
        assert!(shows(&rt, "panel/probe"), "{tab:?}");
    }
    for modal in [ActiveModal::CommandPalette, ActiveModal::Settings, ActiveModal::NewThread] {
        rt.state.open_modal(modal);
        settle(&mut rt);
    }
}

#[test]
fn zoom_sizes_everything_and_it_still_fits() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    for zoom in ["0.8", "1.3"] {
        apply(&mut rt, &format!(r#"{{"theme":{{"zoom":{zoom}}}}}"#));
        let zoom: f32 = zoom.parse().unwrap();
        let [_, _, w, h] = info(&rt, "rail-shell").rect;
        assert!((w * zoom - 1360.0).abs() < 1.0 && (h * zoom - 860.0).abs() < 1.0, "{w} by {h} at {zoom}");
        let [x, _, cw, _] = info(&rt, "composer-card").rect;
        assert!(x + cw <= w, "the composer is inside");
    }
}

#[test]
fn the_panes_take_the_width_asked_for_and_can_be_dragged_from_there() {
    let (mut state, _sent) = live();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    apply(&mut rt, r#"{"layout":{"sidebarWidth":220}}"#);
    settle(&mut rt);
    let widths = |rt: &Runtime<AppState>| {
        (info(rt, "sidebar-pane").rect[2], info(rt, "sidebar-shell").rect[2])
    };
    assert_eq!(widths(&rt), (220.0, 220.0));
    rt.state.sidebar.set_width(300.0);
    apply(&mut rt, r##"{"theme":{"accent":"#8fbf6a"}}"##);
    settle(&mut rt);
    assert_eq!(widths(&rt), (300.0, 300.0), "another change leaves it");
    rt.state.undo_ui_change();
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert_eq!(widths(&rt), (272.0, 272.0));
    let clipped = crate::custom::spec::Change::parse(
        r#"{"rules":{"a":{"match":"sidebar-pane","set":{"w":220}}}}"#,
    );
    let errors = clipped.unwrap().apply_to(&rt.state.custom.doc).unwrap_err();
    assert!(errors[0].contains("layout.sidebarWidth"), "{errors:?}");
}

#[test]
fn a_request_can_be_about_what_is_not_on_screen() {
    let (mut state, sent) = live();
    state.active_tab = WorkspaceTab::Usage;
    let mut rt = runtime(state);
    assert!(!shows(&rt, "sidebar-shell"));
    say(&mut rt.state, "/ui Make my messages green");
    let (_, text) = next_message(&sent);
    for key in ["user-bubble", "md/*", "sidebar-shell", "pr-queue", "right-panel-root", "thread/*"] {
        assert!(text.lines().any(|line| line.trim_start() == key), "{key}");
    }
    assert!(text.len() < 40_000, "{} bytes", text.len());
}

#[test]
fn customizations_are_there_after_a_restart_and_follow_their_files() {
    let store = TempStore::new();
    let (mut state, _sent) = live();
    state.custom = Custom::new(Some(store.0.clone()));
    say(&mut state, "/ui Warm paper");
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    let paper = info(&rt, "rail-shell").fill;

    let (mut state, _sent) = live();
    state.custom = Custom::new(Some(store.0.clone()));
    answer(&mut state, A, "m1", demo::PAPER, false);
    let mut rt = runtime(state);
    assert_eq!(info(&rt, "rail-shell").fill, paper);
    assert_eq!(rt.state.custom.history.len(), 1, "a reply is applied once");
    assert!(rt.state.custom.is_linked(A));

    // Someone edits the file.
    let path = store.0.root().join("ui.json");
    let edited = std::fs::read_to_string(&path).unwrap().replace("#f6efe2", "#e2ecf6");
    std::fs::write(&path, edited).unwrap();
    assert!(rt.state.custom.reread(0));
    settle(&mut rt);
    assert_ne!(info(&rt, "rail-shell").fill, paper);
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert_eq!(info(&rt, "rail-shell").fill, paper, "which can be undone as well");

    std::fs::write(&path, "{ not json").unwrap();
    assert!(rt.state.custom.reread(0));
    settle(&mut rt);
    assert_eq!(info(&rt, "rail-shell").fill, paper, "a broken file changes nothing");
    rt.state.open_customize_settings();
    settle(&mut rt);
    assert!(shows(&rt, "custom-disk-errors"));
}

/// The conversation in `A`, to go on with after a restart.
pub(super) fn conversation(rt: &Runtime<AppState>) -> Vec<TimelineItem> {
    rt.state.timelines[A].to_vec()
}

fn seed_timeline_a() -> Vec<TimelineItem> {
    live().0.timelines[A].to_vec()
}

pub(super) fn with_store(store: &TempStore) -> (Runtime<AppState>, Receiver<ClientCommand>) {
    restart(store, seed_timeline_a())
}

#[test]
fn what_settings_takes_out_leaves_files_that_can_be_read() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    say(&mut rt.state, "/ui Warm paper, and a standup page");
    answer(&mut rt.state, A, "m1", &format!("{}\n\n{}", demo::PAPER, demo::STANDUP), false);
    settle(&mut rt);
    assert_eq!(rt.state.custom.doc.spec.shortcuts.len(), 1);
    rt.state.open_customize_settings();
    settle(&mut rt);
    rt.state.edit_ui_doc("Remove the page", |doc| _ = doc.spec.panels.remove("standup"));
    settle(&mut rt);
    assert!(rt.state.custom.doc.spec.shortcuts.is_empty(), "the shortcut led to that page");

    let (mut rt, _sent) = with_store(&store);
    assert_eq!(rt.state.custom.disk_errors, Vec::<String>::new());
    assert!(!rt.state.custom.doc.is_empty() && rt.state.custom.doc.sources.is_empty());
    rt.state.undo_ui_change();
    assert!(rt.state.custom.doc.spec.panels.contains_key("standup"));
    assert_eq!(rt.state.custom.doc.spec.shortcuts.len(), 1, "both are back");
}

#[test]
fn files_that_cant_be_read_are_never_lost() {
    let store = TempStore::new();
    let write = |words: &str| {
        std::fs::create_dir_all(store.0.root()).unwrap();
        std::fs::write(store.0.root().join("ui.json"), words).unwrap();
    };
    let read = |name: &str| std::fs::read_to_string(store.0.root().join(name)).ok();
    let mine = r##"{ "theme": { "accent": "#b4532a" }, "rules": oops }"##;
    write(mine);
    let (mut rt, _sent) = with_store(&store);
    assert!(!rt.state.custom.disk_errors.is_empty());
    rt.state.set_theme_override(Some(false));
    rt.state.set_customizations_off(true);
    rt.state.set_customizations_off(false);
    settle(&mut rt);
    assert_eq!(read("ui.json").as_deref(), Some(mine), "nothing goes over it by itself");

    apply(&mut rt, r#"{"theme":{"radius":2}}"#);
    assert_eq!(read("ui.json.kept-1").as_deref(), Some(mine));
    assert_eq!(store.0.read_doc().unwrap().spec.current_theme().radius, Some(2.0));
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.contains("ui.json.kept-1"), "{notice}");

    // So is one that broke while r3 is open, whichever way the change comes.
    for (n, change) in ["settings", "undo", "shell"].into_iter().enumerate() {
        let mine = format!("{{ broken before {change}");
        write(&mine);
        match change {
            "undo" => rt.state.undo_ui_change(),
            "settings" => rt.state.edit_ui_doc("Wider", |doc| doc.spec.layout.zoom = Some(1.1)),
            _ => _ = shell(&store, &["undo"], ""),
        }
        settle(&mut rt);
        assert_eq!(read(&format!("ui.json.kept-{}", n + 2)), Some(mine), "{change}");
        assert!(store.0.read_doc().is_ok(), "{change}");
    }
}

#[test]
fn a_shell_and_the_window_share_one_history() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    let shipped = info(&rt, "rail-shell").fill;
    say(&mut rt.state, "/ui Warm paper");
    answer(&mut rt.state, A, "m1", demo::PAPER, false);
    settle(&mut rt);
    let paper = info(&rt, "rail-shell").fill;
    let names = |rt: &Runtime<AppState>| {
        rt.state.custom.history.iter().map(|e| e.name.clone()).collect::<Vec<_>>()
    };

    shell(&store, &["apply", "-"], r##"{"name":"Blue","theme":{"canvas":"#e2ecf6"}}"##);
    assert!(rt.state.custom.reread(0));
    settle(&mut rt);
    assert_ne!(info(&rt, "rail-shell").fill, paper);
    assert_eq!(names(&rt), ["Warm paper", "Blue"], "once, and by its name");

    shell(&store, &["undo"], "");
    rt.state.custom.reread(0);
    settle(&mut rt);
    assert_eq!((info(&rt, "rail-shell").fill, names(&rt)), (paper, vec!["Warm paper".to_owned()]));

    // One undone in the shell is undone on its card too, and there is nothing to undo twice.
    shell(&store, &["undo"], "");
    rt.state.custom.reread(0);
    settle(&mut rt);
    assert_eq!(info(&rt, "rail-shell").fill, shipped);
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Undone);
    assert!(shows(&rt, "ui-change/m1#0/apply"));
    rt.state.undo_ui_change();
    assert!(names(&rt).is_empty() && rt.state.custom.doc.is_empty());

    // A change made before r3 noticed what the shell did goes on top of that.
    shell(&store, &["apply", "-"], r#"{"name":"Square","theme":{"radius":0}}"#);
    let paper_change = find_paper();
    assert!(rt.state.apply_ui_change(A, "m1#0", &paper_change));
    settle(&mut rt);
    assert_eq!(names(&rt), ["Square", "Warm paper"]);
    assert_eq!(info(&rt, "rail-shell").fill, paper);
    shell(&store, &["undo"], "");
    assert_eq!(store.0.read_doc().unwrap().spec.current_theme().radius, Some(0.0));
    rt.state.undo_ui_change();
    settle(&mut rt);
    assert!(names(&rt).is_empty(), "{:?}", names(&rt));
    assert!(store.0.read_doc().unwrap().is_empty());
}

fn find_paper() -> crate::custom::spec::Change {
    crate::custom::fences::find_changes(demo::PAPER).remove(0).change.expect("parses")
}

#[test]
fn a_card_still_says_what_went_wrong_after_a_restart() {
    let store = TempStore::new();
    let (mut rt, _sent) = with_store(&store);
    say(&mut rt.state, "/ui Focus mode");
    answer(&mut rt.state, A, "m1", demo::MISTAKE, false);
    settle(&mut rt);
    assert!(says(&rt, "opacitty"));
    let (rt, _sent) = restart(&store, conversation(&rt));
    assert_eq!(rt.state.custom.threads.changes["m1#0"], Fate::Failed);
    assert!(says(&rt, "opacitty"));
}

#[test]
fn a_card_in_a_window_of_its_own_is_about_that_thread() {
    let (mut state, sent) = live();
    let thread = state.threads.iter_mut().find(|t| t.id == B).unwrap();
    thread.status = "idle".to_owned();
    state.timelines.get_mut(B).unwrap().clear();
    let words = crate::app::Words::User("/ui Focus mode".to_owned());
    state.send_text_to_thread(B, words, crate::client::ComposerKind::Popout);
    answer(&mut state, B, "m1", demo::MISTAKE, false);
    answer(&mut state, B, "m2", demo::STATUS_BAR, false);
    assert_eq!(state.selected_thread.as_deref(), Some(A));
    let window = crate::ui::popout::popout_thread_view;
    let mut rt = Runtime::new(state, window, (760.0, 1600.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.set_window_key(Some(&crate::ui::popout::popout_window_key(B)));
    settle(&mut rt);
    forget(&sent);
    click(&mut rt, "ui-change/m1#0/fix");
    let (to, text) = next_message(&sent);
    assert_eq!(to, B);
    assert!(is_request(&text) && text.contains("opacitty"), "{text}");
    assert_eq!(rt.state.custom.threads.authors["status"].0, B);
}

#[test]
fn typing_goes_to_the_composer_again_after_a_panels_field() {
    let (mut state, _sent) = live();
    say(&mut state, "/ui A standup page");
    let mut rt = runtime(state);
    answer(&mut rt.state, A, "m1", demo::STANDUP, false);
    settle(&mut rt);
    let into_field = |rt: &mut Runtime<AppState>| {
        rt.state.open_panel_page("standup");
        settle(rt);
        let (x, y) = rt.find("panel-input/note").expect("the note field");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
        assert!(rt.state.is_any_text_input_focused());
    };
    // Whether another page takes its place, or the panel itself goes away.
    into_field(&mut rt);
    rt.update(|s, tx| {
        s.switch_tab(WorkspaceTab::Chat);
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert!(!rt.state.custom.is_typing());
    rt.state.composer.focused = false;
    assert!(!rt.state.is_any_text_input_focused());
    press(&mut rt, Key::Text("h".to_owned()), rune::Mods::default());
    assert_eq!(&*rt.state.composer.text, "h");
    write(&mut rt.state, "");
    into_field(&mut rt);
    rt.state.undo_ui_change();
    settle(&mut rt);
    rt.state.composer.focused = false;
    assert!(!rt.state.is_any_text_input_focused());
    press(&mut rt, Key::Text("i".to_owned()), rune::Mods::default());
    assert_eq!(&*rt.state.composer.text, "i");
}

#[test]
fn a_card_is_drawn_again_when_what_it_says_changes() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    apply(&mut rt, r#"{"rules":{"far":{"match":"usage-*","set":{"opacity":0.5}}}}"#);
    let before = rt.state.custom.cards_version();
    rt.state.custom.threads.failures.insert("m1#0".to_owned(), vec!["why".to_owned()]);
    assert_ne!(rt.state.custom.cards_version(), before, "a reason alone is news");
    rt.state.custom.threads.failures.clear();
    assert_eq!(rt.state.custom.cards_version(), before);
    assert_eq!(rt.state.custom.look.unmet(), ["far"]);
    rt.state.switch_tab(WorkspaceTab::Usage);
    settle(&mut rt);
    assert!(rt.state.custom.look.unmet().is_empty());
    assert_ne!(rt.state.custom.cards_version(), before, "and so is a rule that found its element");
}

#[test]
fn settings_asks_an_agent_in_a_thread_of_its_own() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    rt.state.open_customize_settings();
    settle(&mut rt);
    click(&mut rt, "custom-idea/Status bar");
    click(&mut rt, "custom-ask-send");
    settle(&mut rt);
    let (thread, text) = next_message(&sent);
    assert!(text.starts_with("A status bar at the bottom") && text.contains("r3-panel"));
    assert_ne!(thread, A);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(thread.as_str()));
    assert!(rt.state.custom.is_linked(&thread));
    assert_eq!(rt.state.active_modal, ActiveModal::None);
}

#[test]
fn a_request_from_settings_goes_to_its_own_thread_or_nowhere() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    rt.state.custom.ask = TextEdit::new("A status bar");
    rt.state.ask_for_ui_change();
    let meant = rt.state.selected_thread.clone();
    // The user goes elsewhere and starts something of their own before it is sent.
    rt.state.select_thread(B.to_owned());
    rt.state.start_new_draft_thread_for_project(None, false);
    assert!(rt.state.is_active_thread_draft_hero() && rt.state.selected_thread != meant);
    settle(&mut rt);
    assert!(sent.try_iter().all(|c| !matches!(
        c,
        ClientCommand::SendMessage { .. } | ClientCommand::LaunchThread(_)
    )));
    assert!(rt.state.composer.text.is_empty());
    assert_eq!(&*rt.state.custom.ask.text, "A status bar", "it is still in Settings");

    // Without a server nothing can be asked at all.
    let threads = rt.state.threads.len();
    rt.state.connection = ConnectionState::Disconnected;
    rt.state.ask_for_ui_change();
    rt.state.ask_to_fix_panel("status", "it broke");
    settle(&mut rt);
    assert!(rt.state.custom.pending_ask.is_none());
    assert_eq!(rt.state.threads.len(), threads);
    assert_eq!(&*rt.state.custom.ask.text, "A status bar");
    let notice = rt.state.notice_banner.clone().unwrap_or_default();
    assert!(notice.contains("Connect to a server first"), "{notice}");
}

#[test]
fn a_message_that_comes_back_is_the_users_own_words() {
    let (mut state, sent) = live();
    say(&mut state, "/ui Bigger text");
    let command = sent.try_iter().find_map(|c| match c {
        ClientCommand::SendMessage { message_id, draft, .. } => Some((message_id, draft)),
        _ => None,
    });
    let (message_id, draft) = command.unwrap();
    state.apply_event(ClientEvent::MessageDispatchFailed {
        thread_id: A.to_owned(),
        message_id,
        draft,
        error: "gone".to_owned(),
    });
    let words = crate::composer_md::to_markdown(&state.composer);
    assert_eq!(words, "/ui Bigger text", "so that it asks for a change again");
    say(&mut state, &words);
    assert!(next_message(&sent).1.contains("r3-panel"), "and the guide goes along again");
}

#[test]
fn pointing_at_an_element_names_it_in_the_message() {
    let (mut state, _sent) = live();
    say(&mut state, "/ui Quieter, please");
    let mut rt = runtime(state);
    click(&mut rt, "custom-pick-start");
    let rect = info(&rt, "nav-automations").rect;
    rt.pointer_move(rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
    settle(&mut rt);
    assert_eq!(rt.state.custom.picked.as_ref().map(|(key, _)| key.as_str()), Some("nav-automations"));
    click_rect(&mut rt, rect);
    settle(&mut rt);
    assert!(!rt.state.custom.picking);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat, "it wasn't pressed");
    let words = crate::composer_md::to_markdown(&rt.state.composer);
    assert!(words.starts_with("/ui ") && words.contains("nav-automations"), "{words}");

    click(&mut rt, "custom-pick-start");
    press(&mut rt, Key::Escape, rune::Mods::default());
    assert!(!rt.state.custom.picking);
}

/// Each of r3's debug scenes that shows elements an agent may be asked to change.
const MAPPED: [&str; 22] = [
    "master-home",
    "chat-electron-parity",
    "ux-parity",
    "right-panel",
    "right-panel-empty",
    "diff",
    "files",
    "side-chat",
    "chat-pr-view",
    "inspector",
    "terminal-drawer",
    "draft-hero",
    "draft-worktree",
    "sidebar-shelves",
    "sidebar-servers",
    "sidebar-search",
    "card-prs-scroll",
    "activity-expanded",
    "prs",
    "automations",
    "usage",
    "usage-activity",
];

/// Everything the agent is told of at first is there. After renaming elements, or adding ones to
/// tell of, write the map again with `R3_WRITE_MAP=1 cargo test the_map_is_right`.
#[test]
fn the_map_is_right() {
    use crate::ui::custom::screen;

    let mut outlines = Vec::new();
    for name in MAPPED {
        screen::forget_rows();
        let mut state = AppState::new_with_fixtures();
        state.sidebar.set_open(true);
        apply_scene(&mut state, name);
        let mut rt = mount(state);
        for _ in 0..4 {
            rt.frame(TICK);
        }
        rt.state.custom.outlines.borrow_mut().clear();
        rt.update(|_, _| {});
        rt.frame(TICK);
        let shown = rt.state.custom.outlines.borrow();
        outlines.extend(shown.values().map(|outline| screen::with_rows(outline)));
    }
    let map = screen::merge(outlines.iter().map(String::as_str));
    if std::env::var_os("R3_WRITE_MAP").is_some() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui/custom/map.txt");
        std::fs::write(path, &map).unwrap();
        return;
    }
    let there: HashSet<&str> = map.lines().map(str::trim_start).collect();
    let expected = screen::active_map();
    let gone: Vec<&str> =
        expected.lines().map(str::trim_start).filter(|key| !there.contains(key)).collect();
    assert!(gone.is_empty(), "the map names elements that aren't there any more: {gone:?}");
    for key in ["sidebar-shell", "user-bubble", "composer-card", "right-panel-root", "toolbar"] {
        assert!(expected.lines().any(|line| line.trim_start() == key), "{key}");
    }
}

#[test]
fn hub_band_and_top_bar_page_buttons_render_and_avoid_duplication() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    // Empty when no hub-band panels exist.
    let k = crate::ui::theme::t3_kit(true);
    assert!(crate::ui::custom::place::hub_band(&rt.state, &k).is_none());
    assert!(crate::ui::custom::place::top_bar_page_buttons(&rt.state, &k).is_empty());

    // Add both a hub-band panel and a page panel.
    let patch = r#"{
        "name": "Hub band + page",
        "panels": {
            "kpi": { "place": "hub-band", "title": "Deploy KPI" },
            "standup": { "place": "page", "title": "Standup", "icon": "spark" }
        }
    }"#;
    let mut change = crate::custom::spec::Change::parse(patch).unwrap();
    change.sources.insert("kpi".to_owned(), PROBE.to_owned());
    change.sources.insert("standup".to_owned(), PROBE.to_owned());
    assert!(rt.state.apply_ui_change(A, "hb#0", &change));
    rt.state.switch_tab(WorkspaceTab::Master);
    settle(&mut rt);

    // Fallback anchoring mounts hub-band inside Hub automatically when not explicitly mounted.
    assert!(shows(&rt, "hub-band"));
    assert!(shows(&rt, "panel/kpi"));

    // Explicit host mounting via place::hub_band + place::top_bar_page_buttons works and anchored() does NOT duplicate.
    let mut explicit_rt = Runtime::new(
        rt.state,
        |s: &AppState, _| {
            let k = crate::ui::custom::begin(s, true);
            let shell = rune::col()
                .key("rail-shell")
                .w_full()
                .h_full()
                .child(
                    rune::row()
                        .key("nav-bar")
                        .children(crate::ui::custom::place::top_bar_page_buttons(s, &k)),
                )
                .children(crate::ui::custom::place::hub_band(s, &k))
                .child(rune::col().key("master-home-stream-col").w_full().grow(1.0));
            let mut layers = Vec::new();
            crate::ui::custom::finish(s, shell, &mut layers, &k)
        },
        (960.0, 640.0),
        Env::new(true, 1.0),
    );
    explicit_rt.poll = Some(crate::poll);
    settle(&mut explicit_rt);

    let kpi_count = explicit_rt
        .elements()
        .iter()
        .filter(|e| e.key.as_deref() == Some("panel/kpi") && !e.exiting)
        .count();
    assert_eq!(kpi_count, 1, "explicit place::hub_band must not be duplicated by anchored()");
    assert!(shows(&explicit_rt, "nav-page/standup"));
    click(&mut explicit_rt, "nav-page/standup");
    assert_eq!(explicit_rt.state.active_tab, WorkspaceTab::Panel);
    assert_eq!(explicit_rt.state.custom.page.as_deref(), Some("standup"));
}

#[test]
fn in_hub_element_picking_stays_on_hub_and_populates_master_input() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = runtime(state);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);

    rt.state.start_picking();
    settle(&mut rt);
    let rect = info(&rt, "nav-automations").rect;
    rt.pointer_move(rect[0] + rect[2] / 2.0, rect[1] + rect[3] / 2.0);
    settle(&mut rt);
    assert_eq!(
        rt.state.custom.picked.as_ref().map(|(key, _)| key.as_str()),
        Some("nav-automations")
    );
    click_rect(&mut rt, rect);
    settle(&mut rt);

    assert!(!rt.state.custom.picking);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master, "picking in Hub must not switch to Chat");
    let words = crate::composer_md::to_markdown(&rt.state.master.input);
    assert_eq!(words, "/ui nav-automations ");
    assert!(rt.state.master.input.focused);
}

#[test]
fn hub_master_thread_ui_request_auto_applies_local_and_remote_without_leaving_hub() {
    // 1. Focused (local) Hub master thread.
    let (mut state, sent) = live();
    state.set_master_thread(A.to_owned());
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = runtime(state);
    rt.state.master.input = crate::composer_md::new_edit("/ui Warm paper");
    rt.update(|s, tx| assert!(s.submit_master_message(tx)));
    let (thread, prompt) = next_message(&sent);
    assert_eq!(thread, A);
    assert!(is_request(&prompt) && prompt.contains("r3-ui") && prompt.contains("hub-band"));
    assert!(rt.state.custom.is_linked(A));

    answer(&mut rt.state, A, "hub-m1", demo::PAPER, false);
    settle(&mut rt);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master, "applying /ui must keep Hub open");
    assert_eq!(rt.state.custom.threads.changes["hub-m1#0"], Fate::Applied);
    assert!(!rt.state.custom.doc.is_plain());

    // 2. Remote Home Master thread stored in `other_servers`.
    let remote_env = "env-remote-home".to_owned();
    let remote_tid = "thr-remote-master".to_owned();
    let (bridge, _rrx) = crate::client::ServerBridge::recording();
    let mut other = crate::app::OtherServer::new(remote_env.clone(), "Remote".to_owned());
    other.reach = crate::app::Reach::Live;
    other.bridge = Some(bridge);
    other.projects.push(ProjectShell {
        id: "proj-remote".to_owned(),
        title: "Remote Workspace".to_owned(),
        workspace_root: "/remote".to_owned(),
        ..Default::default()
    });
    other.threads.push(ThreadShell {
        id: remote_tid.clone(),
        project_id: "proj-remote".to_owned(),
        title: "Hub".to_owned(),
        status: "idle".to_owned(),
        ..ThreadShell::default()
    });
    rt.state.persisted.environment_catalog.push(crate::storage::CatalogEnvironment {
        environment_id: remote_env.clone(),
        label: "Remote".to_owned(),
        machine_kind: Some("linux".to_owned()),
        is_local: false,
        enabled: true,
        pinned: false,
        routes: vec![crate::app::env_catalog::make_direct_route(
            "http://192.168.1.99:3773",
            "tok-remote".to_owned(),
            false,
            false,
        )],
    });
    rt.state.other_servers.list_mut().push(other);
    rt.state.persisted.primary_master_env_id = Some(remote_env.clone());
    rt.state.persisted.master_threads.insert(remote_env.clone(), remote_tid.clone());
    rt.state.master.input = crate::composer_md::new_edit("/ui Add status bar");
    rt.update(|s, tx| assert!(s.submit_master_message(tx)));
    assert!(rt.state.custom.is_linked(&remote_tid));

    rt.state
        .other_servers
        .get_mut_pub(&remote_env)
        .unwrap()
        .live
        .timelines
        .entry(remote_tid.clone())
        .or_default()
        .push(TimelineItem::AssistantMessage {
            id: "item-rm1".to_owned(),
            message_id: "rm1".to_owned(),
            text: demo::STATUS_BAR.to_owned(),
            streaming: false,
            timestamp: "now".to_owned(),
            meta: None,
        });
    settle(&mut rt);
    assert_eq!(rt.state.active_tab, WorkspaceTab::Master);
    assert_eq!(rt.state.custom.threads.changes.get("rm1#0").copied(), Some(Fate::Applied));
    assert!(rt.state.custom.doc.spec.panels.contains_key("status"));
}

#[test]
fn hub_ui_preview_bar_toggles_before_after_inspect_and_undo_and_stays_protected() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::Master);
    let mut rt = Runtime::new(
        state,
        |s: &AppState, _| {
            let k = crate::ui::custom::begin(s, true);
            let shell = rune::col()
                .key("rail-shell")
                .w_full()
                .h_full()
                .children(crate::ui::custom::card::hub_ui_preview_bar(s, &k))
                .child(rune::row().key("hub-header").w(200.0).h(32.0));
            let mut layers = Vec::new();
            crate::ui::custom::finish(s, shell, &mut layers, &k)
        },
        (960.0, 480.0),
        Env::new(true, 1.0),
    );
    rt.poll = Some(crate::poll);
    settle(&mut rt);

    // Hidden when plain, not typing /ui, and not picking.
    assert!(!shows(&rt, "ui-preview-bar"));

    // Shown when typing `/ui` in Hub composer.
    rt.state.master.input = crate::composer_md::new_edit("/ui make it warmer");
    settle(&mut rt);
    assert!(shows(&rt, "ui-preview-bar"));
    assert!(says(&rt, "Approvals, secrets & merge locked"));
    assert!(!shows(&rt, "ui-preview-undo"), "no history yet");

    // Apply a theme + wide hide rule (which must NOT hide the protected preview bar!).
    rt.state.master.input = crate::composer_md::new_edit("");
    apply(
        &mut rt,
        r##"{"name":"Warm hub","theme":{"name":"Warm","canvas":"#f6efe2"},
            "rules":{"hdr":{"match":"hub-header","set":{"fill":"#224466"}},
                     "allBtns":{"match":{"role":"button"},"set":{"hide":true}}}}"##,
    );
    assert!(shows(&rt, "ui-preview-bar"), "protected preview bar ignores role=button hide rules");
    assert!(shows(&rt, "ui-preview-before"));
    assert!(shows(&rt, "ui-preview-after"));
    assert!(shows(&rt, "ui-preview-inspect"));
    assert!(shows(&rt, "ui-preview-undo"));
    assert_eq!(info(&rt, "hub-header").fill, rune::Color::srgb(0x224466));

    // Before / After toggles `s.custom.off` live.
    click(&mut rt, "ui-preview-before");
    assert!(rt.state.custom.off);
    assert_ne!(info(&rt, "hub-header").fill, rune::Color::srgb(0x224466));
    assert!(shows(&rt, "ui-preview-bar"), "bar stays visible in Before mode so user can toggle back");

    click(&mut rt, "ui-preview-after");
    assert!(!rt.state.custom.off);
    assert_eq!(info(&rt, "hub-header").fill, rune::Color::srgb(0x224466));

    // Inspect keys toggles `s.custom.picking`.
    click(&mut rt, "ui-preview-inspect");
    assert!(rt.state.custom.picking);
    click(&mut rt, "ui-preview-inspect");
    assert!(!rt.state.custom.picking);

    // Undo reverts the change cleanly.
    click(&mut rt, "ui-preview-undo");
    assert!(rt.state.custom.doc.is_plain());
    assert!(rt.state.custom.history.is_empty());
    assert!(!shows(&rt, "ui-preview-bar"));
}

#[test]
fn floating_panels_are_size_capped_and_hidden_over_protected_requests() {
    // Spec rejects oversized floating panels that could blanket the viewport.
    let mut oversized = crate::custom::spec::Change::parse(
        r#"{"name":"huge","panels":{"big":{"place":"float-top-right","width":1300,"height":800}}}"#,
    )
    .unwrap();
    oversized.sources.insert("big".to_owned(), PROBE.to_owned());
    let (mut state, _sent) = live();
    assert!(
        !state.apply_ui_change(A, "huge#0", &oversized),
        "oversized floating panel must be rejected"
    );

    // Valid floating panel shows on an idle thread (A), then disappears when switching to thread B
    // which has protected inline approval/question/secret cards (`request/w-app`).
    let mut valid = crate::custom::spec::Change::parse(
        r#"{"name":"ok","panels":{"badge":{"place":"float-top-right","width":320,"height":180}}}"#,
    )
    .unwrap();
    valid.sources.insert("badge".to_owned(), PROBE.to_owned());
    let mut rt = runtime(state);
    assert!(rt.state.apply_ui_change(A, "ok#0", &valid));
    settle(&mut rt);
    assert!(shows(&rt, "panel/badge"), "floating panel renders on idle thread");

    // A rule targeting the floating panel cannot expand it past the floating size cap.
    apply(
        &mut rt,
        r#"{"rules":{"grow":{"match":"panel/badge","set":{"w":1200,"h":800,"maxW":1200,"maxH":800}}}}"#,
    );
    let [_, _, fw, fh] = info(&rt, "panel/badge").rect;
    assert!(fw <= 480.5 && fh <= 560.5, "floating panel must stay capped: {fw}x{fh}");

    rt.state.select_thread(B.to_owned());
    settle(&mut rt);
    assert!(shows(&rt, "request/w-app"), "inline approval card is visible");
    assert!(
        !shows(&rt, "panel/badge"),
        "floating panel must hide while a protected inline request is visible"
    );

    // Scheduled-task row controls are protected from customization rules.
    for key in ["sched-run/*", "sched-edit/*", "sched-delete/*", "sched-enabled/*"] {
        assert!(
            crate::custom::protect::why_protected(key).is_some(),
            "{key} must be protected"
        );
    }
}

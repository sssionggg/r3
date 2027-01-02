#![forbid(unsafe_code)]

//! Using r3 with the keyboard alone, and what lists what: everything that waits on the user, what
//! the banners said, an issue in full. Snoozing for a time the user types, and a page that stays
//! wide enough to read whatever is docked beside it.

use std::sync::mpsc::Receiver;

use jiff::Zoned;
use rune::Mods;

use super::customize::{apply as apply_look, info, press, runtime, settle, shows};
use super::integrity::{issue, issues_page};
use super::*;
use crate::app::issue_detail::issue_key;
use crate::app::{SnoozeError, SnoozeTarget, parse_snooze_spec};
use crate::client::{ClientCommand, RuntimeKey, ServerBridge};
use crate::protocol::{
    IssueComment, IssueDetail, IssueEntry, IssueLinkedPullRequest, PendingRuntimeRequestSummary,
    PullRequestActor, ThreadChange, epoch_secs_now, parse_iso8601_utc_ms,
};

const PINNED: &str = "thr-rune-port";
const ASKING: &str = "thr-ws-backpressure";
const QUIET: &str = "thr-relay-reconnect";

fn live() -> (AppState, Receiver<ClientCommand>) {
    let mut state = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    };
    state.draft_threads.clear();
    state.select_thread(PINNED.to_owned());
    commands(&sent);
    (state, sent)
}

fn commands(sent: &Receiver<ClientCommand>) -> Vec<ClientCommand> {
    sent.try_iter().collect()
}

fn sized(state: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    settle(rt);
}

fn command_click(rt: &mut Runtime<AppState>, key: &str) {
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods { cmd: true, ..Mods::default() }));
    click(rt, key);
    rt.physical_input(rune::PhysicalInput::Modifiers(Mods::default()));
}

fn key(rt: &mut Runtime<AppState>, key: Key) {
    press(rt, key, Mods::default());
}

fn type_in(rt: &mut Runtime<AppState>, words: &str) {
    for letter in words.chars() {
        rt.key(KeyEvent::from(Key::Text(letter.to_string())));
    }
    settle(rt);
}

fn says(rt: &Runtime<AppState>, words: &str) -> bool {
    rt.elements().iter().any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
}

/// The keys on screen that start with `prefix`, from top to bottom.
fn keys(rt: &Runtime<AppState>, prefix: &str) -> Vec<String> {
    let mut found: Vec<_> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| Some((e.rect[1], e.key.filter(|k| k.starts_with(prefix))?)))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, key)| key).collect()
}

// The thread menu

fn open_menu(rt: &mut Runtime<AppState>, thread: &str) {
    let id = thread.to_owned();
    rt.update(move |s, tx| {
        crate::ui::native_menus::open_thread_context_menu(s, id, (120.0, 90.0), tx);
    });
    settle(rt);
}

#[test]
fn native_thread_menu_exposes_reorder_group_and_snooze_submenus() {
    let (mut state, sent) = live();
    state.last_custom_snooze = Some("2h".to_owned());
    let mut rt = runtime(state);

    open_menu(&mut rt, QUIET);
    let menu = rt.popup_menu().expect("native thread menu");
    assert!(super::harness::popup_has_item(menu, "pin"));
    assert!(super::harness::popup_has_item(menu, "move-up"));
    assert!(super::harness::popup_has_item(menu, "move-down"));
    let snooze = super::harness::popup_submenu(menu, "Snooze").expect("Snooze submenu");
    assert!(super::harness::popup_has_item(snooze, "snooze:1h"));
    assert!(super::harness::popup_has_item(snooze, "snooze:again"));
    assert!(super::harness::popup_has_item(snooze, "snooze:custom"));
    assert!(
        super::harness::popup_submenu(menu, "Add to group").is_some()
            || super::harness::popup_submenu(menu, "Move to group").is_some()
    );
    commands(&sent);
    super::harness::pick_popup(&mut rt, "snooze:1h");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(
                c,
                ClientCommand::ChangeThread { thread_id, change: ThreadChange::Snooze { .. }, .. }
                    if thread_id == QUIET
            )),
    );
    assert!(rt.state.sidebar_thread_menu.is_none());

    // An approval waits in ASKING, so Snooze is disabled in its native menu.
    open_menu(&mut rt, ASKING);
    let asking_menu = rt.popup_menu().expect("asking native menu");
    assert!(
        asking_menu
            .entries()
            .iter()
            .any(|item| matches!(item, rune::PopupEntry::Submenu { title, enabled, .. } if title == "Snooze" && !enabled)),
        "thread waiting on approval must disable Snooze submenu"
    );
    rt.resolve_popup(None).unwrap();
    settle(&mut rt);
    assert!(rt.state.sidebar_thread_menu.is_none());
}

// Moving a thread

fn active(rt: &Runtime<AppState>) -> Vec<String> {
    rt.state.lab_active_threads().iter().map(|t| t.id.clone()).collect()
}

fn alt_command() -> Mods {
    Mods { cmd: true, alt: true, ..Mods::default() }
}

#[test]
fn a_thread_moves_up_and_down_without_dragging() {
    let (mut state, sent) = live();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    click(&mut rt, &format!("thread/{QUIET}"));
    let before = active(&rt);
    let at = |order: &[String], id: &str| order.iter().position(|t| t == id).unwrap();
    assert!(at(&before, ASKING) < at(&before, QUIET), "{before:?}");

    rt.update(|s, tx| {
        s.composer.focused = true;
        tx.focus("composer-input", false);
    });
    commands(&sent);
    press(&mut rt, Key::Up, alt_command());
    let moved = active(&rt);
    assert!(at(&moved, QUIET) < at(&moved, ASKING), "{moved:?}");
    assert!(
        commands(&sent)
            .iter()
            .any(|c| matches!(c, ClientCommand::ReorderActiveThread { thread_id, .. } if thread_id == QUIET)),
        "the server hears of it, as when it is dragged"
    );
    assert_eq!(rt.state.selected_thread.as_deref(), Some(QUIET), "it stays open");

    // It is the first of its section. What is pinned is another one.
    press(&mut rt, Key::Up, alt_command());
    assert_eq!(active(&rt), moved);
    assert!(commands(&sent).is_empty(), "nothing moved, nothing is sent");

    open_menu(&mut rt, QUIET);
    let menu = rt.popup_menu().expect("native thread menu");
    assert!(!rt.state.can_move_thread(QUIET, true) && rt.state.can_move_thread(QUIET, false));
    assert!(super::harness::popup_has_item(menu, "move-down"));
    super::harness::pick_popup(&mut rt, "move-down");
    assert_eq!(active(&rt), before, "the menu does the same");
    assert!(rt.state.sidebar_thread_menu.is_none());
}

#[test]
fn the_palette_moves_the_open_thread() {
    let (mut state, _sent) = live();
    state.sidebar.set_open(true);
    let mut rt = runtime(state);
    click(&mut rt, &format!("thread/{QUIET}"));
    let before = active(&rt);
    rt.update(|s, _| {
        s.open_modal(ActiveModal::CommandPalette);
        s.palette_query = rune::TextEdit::new("move thread up");
        s.palette_query.focused = true;
    });
    settle(&mut rt);
    assert!(says(&rt, "Move thread up"));
    key(&mut rt, Key::Enter);
    assert_ne!(active(&rt), before);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
}

#[test]
fn hand_made_buttons_are_reached_with_tab() {
    let focusable = |rt: &Runtime<AppState>, key: &str| {
        rt.elements().iter().any(|e| e.key.as_deref() == Some(key) && e.focusable)
    };
    let (mut state, _sent) = live();
    state.set_notice_banner("Copied");
    let rt = runtime(state);
    for button in ["palette-toggle", "toolbar-diff", "toolbar-files", "banner-notice-dismiss"] {
        assert!(focusable(&rt, button), "{button}");
    }
    for page in ["nav-hub", "nav-prs", "nav-automations", "nav-usage", "nav-server"] {
        assert!(focusable(&rt, page), "{page}");
    }
    let mut rt = rt;
    apply_look(&mut rt, RAIL_ON_THE_LEFT);
    for tile in ["rail-master", "rail-prs", "rail-attention-badge"] {
        assert!(focusable(&rt, tile), "{tile}");
    }
    let (rt, _sent) = issues_page(vec![issue("proj-t3code", "7", "open")]);
    for button in ["pr-proj-dropdown-btn", "pr-proj-chip-btn", "pr-page/refresh", "issue-row/acme/shop-7"] {
        let shown = keys(&rt, button);
        assert!(!shown.is_empty() && focusable(&rt, &shown[0]), "{button}: {shown:?}");
    }
}

// The approvals inbox

const RAIL_ON_THE_LEFT: &str = r#"{"name":"r","layout":{"rail":"left"}}"#;

#[test]
fn the_inbox_lists_what_every_thread_asks_and_leads_there() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    apply_look(&mut rt, RAIL_ON_THE_LEFT);
    let list = rt.state.is_thread_list_visible();
    click(&mut rt, "rail-attention-badge");
    assert_eq!(rt.state.active_modal, ActiveModal::ApprovalsInbox);
    assert_eq!(rt.state.is_thread_list_visible(), list, "the tile under it isn't pressed");
    assert!(shows(&rt, "approvals-inbox-dialog"));
    assert!(says(&rt, "Audit WebSocket Ack window backpressure") && says(&rt, "Command approval"));
    let kinds: Vec<_> = rt.state.attention_items().iter().map(|i| i.kind).collect();
    use crate::app::AttentionKind as K;
    for kind in [K::Approval, K::Question, K::Secret] {
        assert!(kinds.contains(&kind), "{kind:?} in {kinds:?}");
    }

    // It only leads to the answer.
    commands(&sent);
    let jump = keys(&rt, &format!("approvals-inbox-jump/{ASKING}/")).remove(0);
    click(&mut rt, &jump);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert_eq!(rt.state.selected_thread.as_deref(), Some(ASKING));
    assert!(!commands(&sent).iter().any(|c| matches!(c, ClientCommand::RespondRuntime { .. })));
}

#[test]
fn the_badge_says_what_it_opens() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    apply_look(&mut rt, RAIL_ON_THE_LEFT);
    let hint = |rt: &Runtime<AppState>| rt.state.active_tooltip.as_ref().map(|t| t.anchor_key.clone());
    let (x, y) = rt.find("rail-attention-badge").expect("something waits");
    rt.pointer_move(x, y);
    settle(&mut rt);
    assert_eq!(hint(&rt).as_deref(), Some("rail-attention-badge"));
    let [x, y, _, h] = info(&rt, "rail-prs").rect;
    rt.pointer_move(x + 6.0, y + h - 6.0);
    settle(&mut rt);
    assert_eq!(hint(&rt).as_deref(), Some("rail-prs"));
}

#[test]
fn the_inbox_opens_the_review_of_an_approval() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    // Also while writing.
    rt.update(|s, tx| {
        s.composer.focused = true;
        tx.focus("composer-input", false);
    });
    type_in(&mut rt, "Wait");
    assert_eq!(&*rt.state.composer.text, "Wait");
    press(&mut rt, Key::Command('i'), Mods { cmd: true, shift: true, ..Mods::default() });
    assert_eq!(rt.state.active_modal, ActiveModal::ApprovalsInbox, "⇧⌘I");
    let review = keys(&rt, "approvals-inbox-review/").remove(0);
    click(&mut rt, &review);
    assert_eq!(rt.state.active_modal, ActiveModal::ReviewApproval);
    assert!(shows(&rt, "review-command"));

    press(&mut rt, Key::Escape, Mods::default());
    press(&mut rt, Key::Command('i'), Mods { cmd: true, shift: true, ..Mods::default() });
    press(&mut rt, Key::Command('i'), Mods { cmd: true, shift: true, ..Mods::default() });
    assert_eq!(rt.state.active_modal, ActiveModal::None, "and closes it");
}

#[test]
fn the_inbox_has_threads_that_never_loaded_and_drops_what_was_answered_elsewhere() {
    let (mut state, _sent) = live();
    state.workflows.questions.clear();
    for id in [ASKING, QUIET] {
        state.timelines.remove(id);
    }
    for thread in &mut state.threads {
        thread.pending_runtime_request = None;
        if thread.id == ASKING {
            thread.status = "waiting".to_owned();
            thread.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
                request_id: "req-9".to_owned(),
                request_kind: None,
                created_at: None,
            }));
        }
    }
    let items = state.attention_items();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!((items[0].thread_id.as_str(), items[0].request_id.as_str()), (ASKING, "req-9"));

    let mut rt = runtime(state);
    rt.update(|s, _| s.open_modal(ActiveModal::ApprovalsInbox));
    settle(&mut rt);
    assert!(says(&rt, "Open thread") && keys(&rt, "approvals-inbox-review/").is_empty());

    // Someone answered it on another device.
    rt.update(|s, _| {
        for thread in &mut s.threads {
            thread.pending_runtime_request = None;
            thread.status = "idle".to_owned();
        }
    });
    settle(&mut rt);
    assert!(shows(&rt, "approvals-inbox-empty"));
    assert!(says(&rt, "All clear — no threads waiting on you"));
}

#[test]
fn an_answer_on_its_way_cant_be_given_twice_from_the_inbox() {
    let (mut state, _sent) = live();
    let approval = state
        .attention_items()
        .into_iter()
        .find(|i| i.kind == crate::app::AttentionKind::Approval)
        .expect("one waits");
    let key = RuntimeKey {
        thread_id: approval.thread_id.clone(),
        request_id: approval.request_id.clone(),
    };
    state.runtime_requests.sending.insert(key, "approved");
    let mut rt = runtime(state);
    rt.update(|s, _| s.open_modal(ActiveModal::ApprovalsInbox));
    settle(&mut rt);
    assert!(says(&rt, "Sending…"));
    assert!(!shows(&rt, &format!("approvals-inbox-review/{}", approval.key())));
}

#[test]
fn no_customization_touches_the_inbox() {
    use crate::custom::protect::why_protected;
    for part in ["approvals-inbox", "approvals-inbox-list", "approvals-inbox-review/a/b"] {
        assert!(why_protected(part).is_some(), "{part}");
    }

    let (state, _sent) = live();
    let mut rt = runtime(state);
    // A rule that means every button there is gets none of the inbox's.
    apply_look(
        &mut rt,
        r#"{"name":"r","rules":{"all":{"match":{"role":"button"},"set":{"opacity":0.1}}}}"#,
    );
    rt.update(|s, _| s.open_modal(ActiveModal::ApprovalsInbox));
    settle(&mut rt);
    for key in keys(&rt, "approvals-inbox-") {
        assert_eq!(info(&rt, &key).opacity, 1.0, "{key}");
    }
}

#[test]
fn the_sidebar_toggle_and_hub_nav_work_in_both_layouts() {
    let (state, _sent) = live();
    let mut rt = runtime(state);
    for (hub_btn, apply_rail) in [("nav-hub", false), ("rail-master", true)] {
        if apply_rail {
            apply_look(&mut rt, RAIL_ON_THE_LEFT);
        }
        let shown = rt.state.is_thread_list_visible();
        click(&mut rt, "sidebar-toggle");
        assert_ne!(rt.state.is_thread_list_visible(), shown, "{hub_btn}");
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        click(&mut rt, "sidebar-toggle");
        assert_eq!(rt.state.is_thread_list_visible(), shown, "{hub_btn}");

        let [x, y, _, h] = info(&rt, hub_btn).rect;
        rt.pointer_down(x + 6.0, y + h - 6.0);
        rt.pointer_up(x + 6.0, y + h - 6.0);
        settle(&mut rt);
        assert_eq!(rt.state.active_tab, WorkspaceTab::Master, "{hub_btn}");
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        rt.update(|s, _| s.switch_tab(WorkspaceTab::Chat));
        settle(&mut rt);
    }
}

// Snoozing for a time that is typed

#[test]
fn a_typed_time_is_a_while_from_now_or_a_time_to_come() {
    let now: Zoned = "2026-12-24T15:10:00+01:00[Europe/Berlin]".parse().unwrap();
    let wakes = |spec: &str| {
        parse_snooze_spec(spec, &now).map(|at| at.strftime("%Y-%m-%d %H:%M").to_string())
    };
    for (spec, at) in [
        ("30m", "2026-12-24 15:40"),
        ("2h", "2026-12-24 17:10"),
        ("1h30m", "2026-12-24 16:40"),
        ("3d", "2026-12-27 15:10"),
        ("16:30", "2026-12-24 16:30"),
        ("14:30", "2026-12-25 14:30"),
        ("tomorrow 09:00", "2026-12-25 09:00"),
        ("2026-12-25 09:00", "2026-12-25 09:00"),
    ] {
        assert_eq!(wakes(spec).as_deref(), Ok(at), "{spec}");
    }
    assert_eq!(wakes("2026-12-23 09:00"), Err(SnoozeError::Past));
    assert_eq!(wakes(""), Err(SnoozeError::Empty));
    for nonsense in ["soon", "25:00", "2026-02-30 09:00", "0m", "-5m", "h"] {
        assert!(wakes(nonsense).is_err(), "{nonsense}");
    }
}

fn snoozes(sent: &Receiver<ClientCommand>) -> Vec<(String, String)> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::ChangeThread { thread_id, change: ThreadChange::Snooze { until }, .. } => {
                Some((thread_id, until))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_thread_is_snoozed_for_what_is_typed() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    rt.update(|s, tx| {
        crate::ui::native_menus::open_thread_snooze_menu(
            s,
            QUIET.to_owned(),
            format!("thread-snooze/{QUIET}"),
            tx,
        );
    });
    settle(&mut rt);
    commands(&sent);
    super::harness::pick_popup(&mut rt, "snooze:custom");
    assert_eq!(rt.state.active_modal, ActiveModal::CustomSnooze);
    assert_eq!(rt.state.sidebar_snooze_menu_thread, None);

    // Return is for a time that makes sense.
    type_in(&mut rt, "2020-01-01 09:00");
    assert!(says(&rt, "That time has already passed"));
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::CustomSnooze);
    assert!(snoozes(&sent).is_empty());

    press(&mut rt, Key::Command('a'), Mods { cmd: true, ..Mods::default() });
    let before = epoch_secs_now();
    type_in(&mut rt, "1h30m");
    let preview = info(&rt, "snooze-until-preview").text;
    assert!(preview.as_deref().is_some_and(|p| p.starts_with("Wakes ")), "{preview:?}");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    let went = snoozes(&sent);
    assert_eq!(went.len(), 1, "{went:?}");
    assert_eq!(went[0].0, QUIET);
    assert!(went[0].1.ends_with('Z'), "UTC, as the other choices send: {}", went[0].1);
    let until = parse_iso8601_utc_ms(&went[0].1).expect("a time") / 1000;
    assert!((until - before - 5400).abs() <= 5, "{until} after {before}");

    // The next one is offered it right away in the native Snooze submenu.
    rt.update(|s, _| s.unsnooze_thread(QUIET));
    open_menu(&mut rt, QUIET);
    let menu = rt.popup_menu().expect("native thread menu");
    let snooze_sub = super::harness::popup_submenu(menu, "Snooze").expect("Snooze submenu");
    assert!(super::harness::popup_has_item(snooze_sub, "snooze:again"));
    commands(&sent);
    super::harness::pick_popup(&mut rt, "snooze:again");
    assert_eq!(snoozes(&sent).len(), 1);
}

#[test]
fn escape_and_cancel_snooze_nothing() {
    let (state, sent) = live();
    let mut rt = runtime(state);
    for by_key in [true, false] {
        rt.update(|s, _| s.open_custom_snooze(SnoozeTarget::Thread(QUIET.to_owned())));
        settle(&mut rt);
        type_in(&mut rt, "2h");
        if by_key {
            key(&mut rt, Key::Escape);
        } else {
            click(&mut rt, "snooze-until-cancel");
        }
        assert_eq!(rt.state.active_modal, ActiveModal::None);
    }
    assert!(snoozes(&sent).is_empty());
    assert_eq!(rt.state.last_custom_snooze, None);
}

#[test]
fn a_group_is_snoozed_for_what_is_typed() {
    let (mut state, sent) = live();
    let group = crate::protocol::ThreadGroup { id: "g1".to_owned(), name: "Relay".to_owned() };
    for thread in state.threads.iter_mut().filter(|t| t.id == QUIET || t.id == PINNED) {
        thread.group = Some(Box::new(group.clone()));
        thread.status = "idle".to_owned();
    }
    let mut rt = runtime(state);
    let header = keys(&rt, "group-more/").remove(0);
    rt.update(move |s, tx| {
        crate::ui::native_menus::open_group_menu(s, "g1".to_owned(), header, (120.0, 90.0), tx);
    });
    settle(&mut rt);
    let menu = rt.popup_menu().expect("native group menu");
    let snooze_sub = super::harness::popup_submenu(menu, "Snooze group").expect("Snooze group submenu");
    assert!(super::harness::popup_has_item(snooze_sub, "snooze:custom"));
    commands(&sent);
    super::harness::pick_popup(&mut rt, "snooze:custom");
    assert_eq!(rt.state.sidebar_group_menu, None, "the menu makes way for the dialog");
    assert!(says(&rt, "Relay"));
    type_in(&mut rt, "3d");
    click(&mut rt, "snooze-until-submit");
    let mut went: Vec<_> = snoozes(&sent).into_iter().map(|(id, _)| id).collect();
    went.sort();
    assert_eq!(went, [QUIET, PINNED]);
}

#[test]
fn native_thread_snooze_menu_offers_all_presets_and_custom() {
    for width in [200.0, 272.0] {
        let (mut state, _sent) = live();
        state.sidebar.set_width(width);
        let mut rt = runtime(state);
        rt.update(|s, tx| {
            crate::ui::native_menus::open_thread_snooze_menu(
                s,
                QUIET.to_owned(),
                format!("thread-snooze/{QUIET}"),
                tx,
            );
        });
        settle(&mut rt);
        let menu = rt.popup_menu().expect("native snooze menu");
        for id in ["snooze:1h", "snooze:3h", "snooze:tomorrow", "snooze:week", "snooze:custom"] {
            assert!(
                super::harness::popup_has_item(menu, id),
                "missing {id} at sidebar width {width}"
            );
        }
        rt.resolve_popup(None).unwrap();
        settle(&mut rt);
    }
}

// The issue pane

fn loads(sent: &Receiver<ClientCommand>) -> Vec<(String, bool)> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::LoadIssueDetail { issue_key, fresh, .. } => Some((issue_key, fresh)),
            _ => None,
        })
        .collect()
}

fn launches(sent: &Receiver<ClientCommand>) -> Vec<crate::client::LaunchThreadRequest> {
    commands(sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::LaunchThread(request) => Some(*request),
            _ => None,
        })
        .collect()
}

fn actor(login: &str) -> PullRequestActor {
    PullRequestActor { login: login.to_owned(), name: None }
}

fn detail_of(entry: &IssueEntry) -> IssueDetail {
    IssueDetail {
        summary: IssueEntry {
            author: Some(actor("octocat")),
            url: "https://github.com/acme/shop/issues/7".to_owned(),
            ..entry.clone()
        },
        assignees: vec![actor("hubot")],
        created_at: "2026-12-20T09:00:00Z".to_owned(),
        body: "The **cart** empties itself.".to_owned(),
        comments: vec![IssueComment {
            id: "c1".to_owned(),
            author: Some(actor("hubot")),
            body: "Seen it too.".to_owned(),
            created_at: "2026-12-21T09:00:00Z".to_owned(),
            ..IssueComment::default()
        }],
        linked_pull_requests: vec![IssueLinkedPullRequest {
            repository: "acme/shop".to_owned(),
            number: 12,
            title: "Keep the cart".to_owned(),
            state: "open".to_owned(),
            ..IssueLinkedPullRequest::default()
        }],
        ..IssueDetail::default()
    }
}

/// The first issue in the list.
fn row_key(rt: &Runtime<AppState>) -> String {
    keys(rt, "issue-row/").into_iter().next().expect("an issue is listed")
}

#[test]
fn an_issue_opens_beside_the_list() {
    let entry = issue("proj-t3code", "7", "open");
    let (mut rt, sent) = issues_page(vec![entry.clone(), issue("proj-t3code", "8", "open")]);
    assert!(says(&rt, "Choose an issue from the list."));
    let row = row_key(&rt);
    click(&mut rt, &row);
    assert_eq!(loads(&sent), [("7".to_owned(), false)]);
    assert!(shows(&rt, "issue-detail") && shows(&rt, &row), "both fit");
    assert!(says(&rt, "Issue 7"), "the title is there before the rest loads");

    let (key, detail) = (issue_key(&entry), detail_of(&entry));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::IssueDetailLoaded { key, generation: 0, detail: Box::new(detail) })
    });
    settle(&mut rt);
    for part in ["octocat", "hubot", "empties itself", "Seen it too.", "Keep the cart", "#12"] {
        assert!(says(&rt, part), "{part}");
    }
    assert!(!shows(&rt, "issue-back"), "there is nothing to go back from");

    commands(&sent);
    click(&mut rt, "issue-refresh");
    assert_eq!(loads(&sent), [("7".to_owned(), true)], "past what the server remembers");

    let mut without = detail_of(&entry);
    without.comments.clear();
    without.comments_unavailable = true;
    let key = issue_key(&entry);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::IssueDetailLoaded { key, generation: 0, detail: Box::new(without) })
    });
    settle(&mut rt);
    assert!(says(&rt, "Comments unavailable"));
}

#[test]
fn an_issue_that_doesnt_load_says_so_and_is_asked_for_again() {
    let entry = issue("proj-t3code", "7", "open");
    let (mut rt, sent) = issues_page(vec![entry.clone()]);
    let row = row_key(&rt);
    click(&mut rt, &row);
    commands(&sent);
    // An answer about another issue is not about this one.
    let other = issue_key(&issue("proj-t3code", "8", "open"));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::IssueDetailFailed {
            key: other,
            generation: 0,
            error: "Gone".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(!shows(&rt, "issue-retry"));
    let key = issue_key(&entry);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::IssueDetailFailed {
            key,
            generation: 0,
            error: "The tracker is down".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(says(&rt, "The tracker is down"));
    click(&mut rt, "issue-retry");
    assert_eq!(loads(&sent).len(), 1);
    assert!(!shows(&rt, "issue-retry"));
}

#[test]
fn an_open_issue_is_asked_for_again_after_a_lost_connection() {
    let (mut rt, sent) = issues_page(vec![issue("proj-t3code", "7", "open")]);
    let row = row_key(&rt);
    click(&mut rt, &row);
    commands(&sent);
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(false)));
    settle(&mut rt);
    let key = issue_key(&issue("proj-t3code", "7", "open"));
    rt.update(|s, _| {
        s.apply_event(ClientEvent::IssueDetailFailed {
            key,
            generation: 0,
            error: "Connection lost".to_owned(),
        });
    });
    settle(&mut rt);
    assert!(says(&rt, "Connection lost"), "it doesn't load for good");
    rt.update(|s, _| s.apply_event(ClientEvent::WsStatus(true)));
    settle(&mut rt);
    assert_eq!(loads(&sent).len(), 1);
}

#[test]
fn a_narrow_page_shows_the_issues_or_one_of_them() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::PullRequests);
    state.set_pr_issues_subtab(1);
    state.issues = vec![issue("proj-t3code", "7", "open")].into();
    let mut rt = sized(state, (700.0, 700.0));
    let row = row_key(&rt);
    assert!(shows(&rt, &row) && !shows(&rt, "issue-detail"));
    click(&mut rt, &row);
    assert!(shows(&rt, "issue-detail") && !shows(&rt, &row));
    assert!(says(&rt, "← Back to issues"));
    click(&mut rt, "issue-back");
    assert!(shows(&rt, &row) && !shows(&rt, "issue-detail"));
    key(&mut rt, Key::Enter);
    assert!(shows(&rt, "issue-detail"), "the row has the focus again");
}

#[test]
fn a_thread_starts_from_an_issue_with_or_without_leaving_it() {
    let entry = issue("proj-t3code", "7", "open");
    let (mut rt, sent) = issues_page(vec![entry]);
    let row = row_key(&rt);
    click(&mut rt, &row);
    commands(&sent);
    command_click(&mut rt, "issue-start-thread");
    let went = launches(&sent);
    assert_eq!(went.len(), 1, "⌘ runs it in the background");
    assert!(went[0].initial_prompt.as_deref().is_some_and(|p| p.contains("#7")));
    assert_eq!(rt.state.active_tab, WorkspaceTab::PullRequests);

    click(&mut rt, "issue-start-thread");
    assert!(launches(&sent).is_empty(), "sending it is up to the user");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert!(rt.state.composer.text.contains("Investigate and resolve issue #7"));
}

#[test]
fn j_and_k_go_through_the_issues() {
    let (mut rt, _sent) =
        issues_page(vec![issue("proj-t3code", "7", "open"), issue("proj-t3code", "8", "open")]);
    rt.on_key = Some(handle_key);
    let open = |rt: &Runtime<AppState>| rt.state.open_issue_entry().map(|i| i.key.clone());
    key(&mut rt, Key::Text("j".to_owned()));
    let first = open(&rt).expect("one opens");
    key(&mut rt, Key::Text("j".to_owned()));
    assert_ne!(open(&rt).as_deref(), Some(first.as_str()));
    key(&mut rt, Key::Text("k".to_owned()));
    assert_eq!(open(&rt), Some(first));
}

// Room for the page

fn dock_both(rt: &mut Runtime<AppState>, layout: &str) {
    let patch = format!(
        r#"{{"name":"docks","layout":{layout},"panels":{{"one":{{"place":"dock-left"}},"two":{{"place":"dock-right","width":420}}}}}}"#
    );
    let mut change = crate::custom::spec::Change::parse(&patch).expect("parses");
    for name in ["one", "two"] {
        change.sources.insert(
            name.to_owned(),
            r#"const ui = require("@rune/ui");
module.exports = { render() { return ui.text("Docked"); } };"#
                .to_owned(),
        );
    }
    assert!(
        rt.state.apply_ui_change(PINNED, "docks#0", &change),
        "{:?}",
        rt.state.custom.threads.failures
    );
    settle(rt);
}

/// What the page beside the thread list, the docks and the rail has, and what it was told.
fn stage(rt: &Runtime<AppState>) -> f32 {
    info(rt, "workspace-main").rect[2]
}

#[test]
fn docked_panels_leave_the_page_wide_enough_to_read() {
    for scale in ["1", "1.6"] {
        let (mut state, _sent) = live();
        state.sidebar.set_open(true);
        let mut rt = sized(state, (940.0, 620.0));
        assert!(rt.state.is_thread_list_visible());
        dock_both(&mut rt, &format!(r#"{{"textScale":{scale}}}"#));
        assert!(stage(&rt) >= 460.0, "at {scale}: {}", stage(&rt));

        // The docks narrow alike, side by side with the page and not over it.
        let (left, right) = (info(&rt, "dock-left").rect, info(&rt, "dock-right").rect);
        let content = info(&rt, "rail-content").rect;
        assert!(left[2] >= 24.0 && right[2] > left[2], "{left:?} {right:?}");
        assert!((left[0] + left[2] - content[0]).abs() < 0.5, "{left:?} {content:?}");
        assert!((content[0] + content[2] - right[0]).abs() < 0.5, "{content:?} {right:?}");
        assert!((right[0] + right[2] - 940.0).abs() < 0.5, "{right:?}");
        for (panel, dock) in [("panel/one", left), ("panel/two", right)] {
            assert!((info(&rt, panel).rect[2] - dock[2]).abs() < 0.5, "{panel} fills its dock");
        }

        // Without the thread list there is more to share.
        rt.update(|s, _| s.toggle_thread_list());
        settle(&mut rt);
        assert!(stage(&rt) >= 460.0, "at {scale} without the list: {}", stage(&rt));
        assert!(info(&rt, "dock-left").rect[2] > left[2]);
    }
}

#[test]
fn docked_panels_give_way_to_a_zoomed_page() {
    let (mut state, _sent) = live();
    state.sidebar.set_open(true);
    let mut rt = sized(state, (940.0, 620.0));
    dock_both(&mut rt, r#"{"zoom":1.75}"#);
    // The window is 537 points wide now, and the list and the page need all of it.
    assert!(!shows(&rt, "dock-left") && !shows(&rt, "dock-right"));
    rt.update(|s, _| s.toggle_thread_list());
    settle(&mut rt);
    assert!(stage(&rt) >= 460.0, "{}", stage(&rt));
}

#[test]
fn docked_panels_have_their_width_where_there_is_room() {
    let (state, _sent) = live();
    let mut rt = sized(state, (1720.0, 900.0));
    dock_both(&mut rt, r#"{"textScale":1.6}"#);
    assert_eq!(info(&rt, "dock-left").rect[2], 280.0);
    assert_eq!(info(&rt, "dock-right").rect[2], 420.0);
}

#[test]
fn an_open_right_panel_still_fits_beside_docks() {
    let (mut state, _sent) = live();
    state.open_right_panel_files();
    let mut rt = sized(state, (940.0, 620.0));
    dock_both(&mut rt, r#"{"textScale":1.6}"#);
    let sheet = info(&rt, "right-panel-overlay-sheet").rect;
    let (left, right) = (info(&rt, "dock-left").rect, info(&rt, "dock-right").rect);
    assert!(sheet[0] >= left[0] + left[2] && sheet[0] + sheet[2] <= right[0] + 0.5, "{sheet:?}");
    assert!(sheet[2] >= 420.0, "{sheet:?}");
}

#[test]
fn stale_inactive_approval_cannot_be_reviewed_from_inbox() {
    let (mut state, _sent) = live();
    // Inactive thread's shell moved to req-new, while cached timeline still holds stale req-old.
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == QUIET) {
        t.status = "waiting".into();
        t.pending_runtime_request = Some(Box::new(PendingRuntimeRequestSummary {
            request_id: "req-new".into(),
            request_kind: Some("command".into()),
            created_at: None,
        }));
    }
    state.timelines.insert(
        QUIET.into(),
        vec![
            TimelineItem::ApprovalRequest(Box::new(crate::protocol::ApprovalRequestItem {
                id: "item-old".into(),
                request_id: "req-old".into(),
                request_kind: "command".into(),
                prompt: "rm -rf /old".into(),
                reason: None,
                status: "pending".into(),
                options: None,
            })),
            TimelineItem::SecretRequest(Box::new(crate::protocol::SecretRequestItem {
                id: "sec-old".into(),
                label: "OLD_KEY".into(),
                reason: "stale".into(),
                delivery: Some("env".into()),
                placeholder: None,
                url: None,
                fields: Vec::new(),
                status: "pending".into(),
            })),
        ],
    );
    let items = state.attention_items();
    assert!(
        !items.iter().any(|i| i.thread_id == QUIET && i.request_id == "req-old"),
        "stale cached approval must not be offered when shell moved to req-new: {items:?}"
    );
    assert!(
        items.iter().any(|i| i.thread_id == QUIET && i.request_id == "req-new" && i.kind == crate::app::AttentionKind::Unloaded),
        "new request must surface as Unloaded (Open thread): {items:?}"
    );

    // Once the shell stops waiting, cached secrets on an inactive thread also clear from inbox.
    if let Some(t) = state.threads.iter_mut().find(|t| t.id == QUIET) {
        t.status = "idle".into();
        t.pending_runtime_request = None;
    }
    let items = state.attention_items();
    assert!(
        !items.iter().any(|i| i.thread_id == QUIET && i.request_id == "sec-old"),
        "cached secret must not linger after inactive shell stops waiting: {items:?}"
    );
}

#[test]
fn custom_snooze_clears_across_servers_and_snooze_dst_fallback_picks_second_occurrence() {
    let (mut state, _sent) = live();
    state.open_custom_snooze(SnoozeTarget::Thread(QUIET.into()));
    assert!(state.custom_snooze.is_some());
    assert!(crate::custom::protect::is_protected("snooze-until-submit"));

    state.disconnect_from_server();
    assert!(state.custom_snooze.is_none(), "disconnect must clear custom snooze");

    // DST fallback in America/New_York on 2026-11-01: 01:00..02:00 happens twice (EDT -04, EST -05).
    // At 01:10 EST (-05), "01:30" is 20 minutes away on the SAME date, not tomorrow.
    let ny = jiff::tz::TimeZone::get("America/New_York").expect("New_York tz");
    let now = jiff::civil::date(2026, 11, 1)
        .at(1, 10, 0, 0)
        .to_zoned(ny.clone())
        .unwrap();
    // Pick the second (EST, -05) 01:10 by advancing 1 hour from the first (EDT, -04) 01:10.
    let second_1_10 = ny
        .to_ambiguous_zoned(jiff::civil::date(2026, 11, 1).at(1, 10, 0, 0))
        .later()
        .unwrap();
    assert_eq!(now.date(), second_1_10.date());
    let wake = parse_snooze_spec("01:30", &second_1_10).expect("second 01:30 is valid");
    assert_eq!(wake.date(), jiff::civil::date(2026, 11, 1));
    assert_eq!((wake.hour(), wake.minute()), (1, 30));
    assert!(wake > second_1_10);
}

#[test]
fn moving_and_undoing_keyless_pinned_threads_persists_order_keys() {
    let (mut state, sent) = live();
    // Put two keyless pinned threads at the top so moving + undoing tests keyless pin undo persistence.
    for (idx, id) in [PINNED, QUIET].iter().enumerate() {
        if let Some(t) = state.threads.iter_mut().find(|t| t.id == *id) {
            t.pinned_at = Some(format!("2026-12-20T0{idx}:00:00Z").into());
            t.pin_order_key = None;
        }
    }
    let mut rt = sized(state, (1360.0, 860.0));
    // Move keyless pinned thread down and undo -> Undo must send ReorderPinnedThread commands!
    commands(&sent);
    rt.update(|s, _| {
        assert!(s.move_thread(QUIET, false) || s.move_thread(PINNED, false));
    });
    let move_cmds = commands(&sent);
    assert!(move_cmds.iter().any(|c| matches!(c, ClientCommand::ReorderPinnedThread { .. })));
    rt.update(|s, _| {
        assert!(s.undo_sidebar_group_change());
    });
    let undo_cmds = commands(&sent);
    assert!(
        undo_cmds.iter().any(|c| matches!(c, ClientCommand::ReorderPinnedThread { .. })),
        "undo of previously keyless pins must send ReorderPinnedThread: {undo_cmds:?}"
    );
}

#[test]
fn issue_detail_isolates_hosts_projects_races_offline_reconnect_and_narrow_pr_cmd_f() {
    let (mut state, sent) = live();
    let mut gh_a = issue("proj-t3code", "7", "open");
    gh_a.host = "github.com".into();
    let mut ghe = issue("proj-t3code", "7", "open");
    ghe.host = "git.corp.internal".into();
    let mut gh_b = issue("proj-billing", "7", "open");
    gh_b.host = "github.com".into();
    state.issues = vec![gh_a.clone(), ghe.clone()].into();
    state.switch_tab(WorkspaceTab::PullRequests);
    state.set_pr_issues_subtab(1);
    let shown = crate::ui::prs_issues_view::shown_issues(&state);
    assert_eq!(shown.len(), 2, "distinct hosts with same scope/key must both appear");

    // Project A and Project B produce distinct detail cache keys.
    assert_ne!(issue_key(&gh_a), issue_key(&gh_b));

    // A -> B -> A race: late failure from generation 1 must not clobber generation 3 success.
    state.open_issue(&gh_a);
    let cmds1 = commands(&sent);
    let gen1 = cmds1
        .iter()
        .find_map(|c| match c {
            ClientCommand::LoadIssueDetail { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("gen 1 sent");
    state.open_issue(&ghe);
    commands(&sent);
    state.open_issue(&gh_a);
    let cmds3 = commands(&sent);
    let gen3 = cmds3
        .iter()
        .find_map(|c| match c {
            ClientCommand::LoadIssueDetail { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("gen 3 sent");
    assert!(gen3 > gen1);
    state.apply_event(ClientEvent::IssueDetailLoaded {
        key: issue_key(&gh_a),
        generation: gen3,
        detail: Box::new(detail_of(&gh_a)),
    });
    state.apply_event(ClientEvent::IssueDetailFailed {
        key: issue_key(&gh_a),
        generation: gen1,
        error: "stale timeout".into(),
    });
    assert!(state.issue_view.as_ref().unwrap().error.is_none());
    assert!(state.open_issue_detail().is_some());

    // Opening an issue while offline must load once the socket reconnects.
    state.connection = ConnectionState::Offline {
        label: "offline".into(),
        detail: "down".into(),
    };
    state.open_issue(&gh_b);
    assert!(commands(&sent).is_empty());
    state.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".into(),
        ws_live: true,
    };
    state.resume_open_issue();
    assert!(
        commands(&sent).iter().any(|c| matches!(c, ClientCommand::LoadIssueDetail { project_id, .. } if project_id == "proj-billing")),
        "offline-opened issue must reload on reconnect"
    );

    // Enterprise PR link must not match a github.com PR with same repo/number.
    state.pull_requests.push(crate::protocol::PullRequestEntry {
        project_id: "proj-t3code".into(),
        host: "github.com".into(),
        repository: "acme/shop".into(),
        number: 99,
        title: "Public PR".into(),
        url: "https://github.com/acme/shop/pull/99".into(),
        ..Default::default()
    });
    let mut rt = sized(state, (700.0, 820.0));
    let ent_pr = IssueLinkedPullRequest {
        repository: "acme/shop".into(),
        number: 99,
        title: "Enterprise PR".into(),
        state: "open".into(),
        is_draft: false,
        closes_issue: false,
        url: "https://git.corp.internal/acme/shop/pull/99".into(),
    };
    rt.update(|s, tx| s.open_issue_pull_request(&ent_pr, tx));
    settle(&mut rt);
    let view = rt.state.active_pr_view.as_ref().expect("PR opened");
    assert_eq!(view.host.as_deref(), Some("git.corp.internal"));
    assert_eq!(view.key, "git.corp.internal/acme/shop#99");

    // Narrow PR detail -> Cmd+F closes detail and keeps focus in pr-search-input (not PR row).
    rt.update(|s, _| {
        s.pr_page_detail_open = true;
    });
    settle(&mut rt);
    let mut ev = KeyEvent::from(Key::Command('f'));
    ev.mods.cmd = true;
    rt.key(ev);
    settle(&mut rt);
    assert!(rt.state.pr_search_query.focused, "narrow PR Cmd+F must keep focus in pr-search-input");
}

#[test]
fn working_shelf_new_group_dialog_creates_and_assigns_group() {
    let (mut state, sent) = live();
    state.working_shelf_enabled = true;
    state.working_shelf_open = true;
    {
        let t = state.thread_by_id_mut(QUIET).expect("quiet thread");
        t.pinned_at = None;
        t.settled_at = None;
        t.snoozed_until = None;
        t.group = None;
        t.status = "running".to_owned();
    }
    let mut rt = runtime(state);
    assert!(
        rt.state.partition_lab_threads().working.iter().any(|t| t.id == QUIET),
        "thread must be in Working shelf"
    );

    open_menu(&mut rt, QUIET);
    let menu = rt.popup_menu().expect("native thread menu");
    let group_sub =
        super::harness::popup_submenu(menu, "Add to group").expect("Add to group submenu");
    assert!(super::harness::popup_has_item(group_sub, "group:new"));
    commands(&sent);
    super::harness::pick_popup(&mut rt, "group:new");

    assert_eq!(rt.state.active_modal, ActiveModal::NewGroup);
    assert!(rt.state.new_group_dialog.is_some());
    assert!(
        commands(&sent).is_empty(),
        "opening New group dialog must not create a stray group before submit"
    );

    // Empty Enter keeps the dialog open and sends nothing.
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::NewGroup);
    assert!(commands(&sent).is_empty());

    // Typing a group name and pressing Enter creates and assigns the group.
    type_in(&mut rt, "  Perf Sprint  ");
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    assert!(rt.state.new_group_dialog.is_none());

    let group_cmds: Vec<_> = commands(&sent)
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::SetThreadGroup { thread_id, group } => Some((thread_id, group)),
            _ => None,
        })
        .collect();
    assert_eq!(group_cmds.len(), 1, "{group_cmds:?}");
    assert_eq!(group_cmds[0].0, QUIET);
    let created = group_cmds[0].1.as_ref().expect("created group");
    assert_eq!(created.name, "Perf Sprint");
    assert_eq!(
        rt.state.thread_by_id(QUIET).and_then(|t| t.group.as_ref()).map(|g| g.name.as_str()),
        Some("Perf Sprint")
    );
    assert!(
        rt.state.notice_banner.as_deref().is_some_and(|n| n.contains("Perf Sprint")),
        "toast should confirm the new group: {:?}",
        rt.state.notice_banner
    );
    assert!(says(&rt, "Perf Sprint"), "Working shelf card should display the new group context");
}

#[test]
fn new_group_dialog_cancel_existing_match_validation_and_disconnect() {
    let (mut state, sent) = live();
    let existing_group = crate::protocol::ThreadGroup {
        id: "grp-existing-relay".to_owned(),
        name: "Relay".to_owned(),
    };
    state.thread_by_id_mut(PINNED).unwrap().group = Some(Box::new(existing_group.clone()));
    state.thread_by_id_mut(QUIET).unwrap().group = None;
    state.thread_by_id_mut(QUIET).unwrap().status = "running".to_owned();
    state.working_shelf_enabled = true;
    state.working_shelf_open = true;

    let mut rt = runtime(state);

    // 1. Escape and Cancel must close cleanly without sending SetThreadGroup.
    for by_key in [true, false] {
        commands(&sent);
        rt.update(|s, _| s.open_new_group_dialog(QUIET.to_owned()));
        settle(&mut rt);
        assert_eq!(rt.state.active_modal, ActiveModal::NewGroup);
        type_in(&mut rt, "Aborted Group");
        if by_key {
            key(&mut rt, Key::Escape);
        } else {
            click(&mut rt, "new-group-cancel");
        }
        assert_eq!(rt.state.active_modal, ActiveModal::None);
        assert!(rt.state.new_group_dialog.is_none());
        assert!(commands(&sent).is_empty(), "cancel/escape must send no commands");
        assert!(rt.state.thread_by_id(QUIET).unwrap().group.is_none());
    }

    // 2. Typing > 80 chars shows warning and blocks submit.
    rt.update(|s, _| s.open_new_group_dialog(QUIET.to_owned()));
    settle(&mut rt);
    type_in(&mut rt, &"x".repeat(81));
    assert!(says(&rt, "80 characters or fewer"));
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::NewGroup);
    assert!(commands(&sent).is_empty());

    // 3. Typing an existing group's name (case-insensitively) joins it rather than duplicating.
    press(&mut rt, Key::Command('a'), Mods { cmd: true, ..Mods::default() });
    type_in(&mut rt, "relay");
    assert!(says(&rt, "Matches existing group"));
    click(&mut rt, "new-group-submit");
    assert_eq!(rt.state.active_modal, ActiveModal::None);
    let assigned = rt.state.thread_by_id(QUIET).unwrap().group.as_deref().cloned();
    assert_eq!(assigned.as_ref().map(|g| g.id.as_str()), Some("grp-existing-relay"));
    assert_eq!(assigned.as_ref().map(|g| g.name.as_str()), Some("Relay"));

    // 4. Typing the thread's own current group name reports AlreadyMember and blocks submit.
    commands(&sent);
    rt.update(|s, _| s.open_new_group_dialog(QUIET.to_owned()));
    settle(&mut rt);
    type_in(&mut rt, "Relay");
    assert!(says(&rt, "Already in"));
    key(&mut rt, Key::Enter);
    assert_eq!(rt.state.active_modal, ActiveModal::NewGroup);
    assert!(commands(&sent).is_empty());

    // 5. Protected keys and server disconnect cleanup.
    assert!(crate::custom::protect::is_protected("new-group-submit"));
    assert!(crate::custom::protect::is_protected("new-group-input"));
    rt.update(|s, _| s.disconnect_from_server());
    assert!(rt.state.new_group_dialog.is_none());
    assert_ne!(rt.state.active_modal, ActiveModal::NewGroup);

    // 6. Works in Classic sidebar and Settled shelf too (neither has inline group headers).
    let (mut classic, classic_sent) = live();
    classic.boring_sidebar_enabled = true;
    classic.thread_by_id_mut(QUIET).unwrap().group = None;
    classic.set_thread_settled(QUIET, true);
    let mut crt = runtime(classic);
    commands(&classic_sent);
    crt.update(|s, _| s.open_new_group_dialog(QUIET.to_owned()));
    settle(&mut crt);
    type_in(&mut crt, "Settled Classic Group");
    key(&mut crt, Key::Enter);
    assert_eq!(crt.state.active_modal, ActiveModal::None);
    assert_eq!(
        crt.state.thread_by_id(QUIET).and_then(|t| t.group.as_ref()).map(|g| g.name.as_str()),
        Some("Settled Classic Group")
    );
}

#[test]
fn prompt_history_is_per_thread_recalls_loaded_turns_and_skips_automations() {
    let mut state = AppState::new_with_fixtures();
    // Prepare two distinct threads with clean timelines.
    state.timelines.insert(
        QUIET.to_owned(),
        vec![
            TimelineItem::UserMessage {
                id: "q-u1".to_owned(),
                message_id: "q-u1".to_owned(),
                text: "Loaded prompt from quiet thread".to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-29T00:00:00Z".to_owned(),
                automation: None,
            },
            TimelineItem::UserMessage {
                id: "q-auto".to_owned(),
                message_id: "q-auto".to_owned(),
                text: "Scheduled cron body".to_owned(),
                attachments: Vec::new(),
                timestamp: "2026-12-29T00:01:00Z".to_owned(),
                automation: Some(Box::new(crate::protocol::AutomationPrompt {
                    scheduled_task_id: Some("task-nightly".to_owned()),
                })),
            },
        ],
    );
    state.timelines.insert(PINNED.to_owned(), Vec::new());

    // 1. Send prompts in QUIET; verify Up recalls loaded + sent without duplicates and skips automation.
    state.select_thread(QUIET.to_owned());
    state.composer = crate::composer_md::new_edit("Fresh prompt on quiet");
    assert!(state.submit_composer());
    assert_eq!(
        state.active_thread_prompt_history(),
        vec![
            "Loaded prompt from quiet thread".to_owned(),
            "Fresh prompt on quiet".to_owned(),
        ]
    );
    assert!(state.prompt_history_step(-1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "Fresh prompt on quiet");
    assert!(state.prompt_history_step(-1));
    assert_eq!(
        crate::composer_md::to_markdown(&state.composer),
        "Loaded prompt from quiet thread"
    );

    // 2. Switch to PINNED (which has no messages): Up must NOT recall QUIET's prompts!
    state.select_thread(PINNED.to_owned());
    assert!(state.prompt_history_cursor.is_none());
    assert!(state.active_thread_prompt_history().is_empty());
    assert!(!state.prompt_history_step(-1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "");

    // 3. Send a prompt in PINNED; verify PINNED only sees PINNED's prompt and QUIET is unaffected.
    state.composer = crate::composer_md::new_edit("Pinned-only prompt");
    assert!(state.submit_composer());
    assert!(state.prompt_history_step(-1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "Pinned-only prompt");
    // Pressing Up again stays on Pinned-only prompt (never crosses into QUIET).
    assert!(state.prompt_history_step(-1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "Pinned-only prompt");
    assert!(state.prompt_history_step(1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "");

    // 4. Switching back to QUIET still recalls QUIET's own history only.
    state.select_thread(QUIET.to_owned());
    assert!(state.prompt_history_step(-1));
    assert_eq!(crate::composer_md::to_markdown(&state.composer), "Fresh prompt on quiet");
}

// Hub events on the Automations page

#[test]
fn a_test_push_lands_in_hub_and_can_be_resolved() {
    let (mut state, sent) = live();
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = sized(state, (1200.0, 1600.0));
    assert!(shows(&rt, "hub-source/github") && !shows(&rt, "hub-tester"));
    click(&mut rt, "hub-test-toggle");
    assert!(says(&rt, "r3 hub push --key test:alert"));
    commands(&sent);
    let needs = rt.state.hub_needs_count();
    click(&mut rt, "hub-test-run");
    assert_eq!(rt.state.hub_needs_count(), needs + 1);
    assert!(says(&rt, "under Needs you") && shows(&rt, "hub-source/monitor"));
    assert!(commands(&sent).iter().all(|c| !matches!(c, ClientCommand::SendMessage { .. })));

    click(&mut rt, "hub-test-preset/resolve");
    assert!(says(&rt, "r3 hub resolve test:alert"));
    click(&mut rt, "hub-test-run");
    assert_eq!(rt.state.hub_needs_count(), needs);

    for (preset, source) in [("deploy", "deploys"), ("pr-check", "github")] {
        click(&mut rt, &format!("hub-test-preset/{preset}"));
        click(&mut rt, "hub-test-run");
        assert!(rt.state.hub_sources().iter().any(|(name, _)| name == source), "{preset}");
    }

    // What isn't an event can't run, and says why.
    rt.update(|s, _| s.hub_tester.json = rune::TextEdit::new("{ \"title\": "));
    settle(&mut rt);
    assert!(shows(&rt, "hub-test-problem") && !shows(&rt, "hub-test-command"));
    let count = rt.state.master_feed.custom_events.len();
    rt.click("hub-test-run");
    assert_eq!(rt.state.master_feed.custom_events.len(), count);
    assert!(rt.duplicate_keys().is_empty());
}

#[test]
fn a_rule_for_a_source_is_stronger_than_the_level_of_its_events() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = sized(state, (1200.0, 1600.0));
    click(&mut rt, "hub-test-toggle");
    click(&mut rt, "hub-source-route/github/off");
    click(&mut rt, "hub-test-preset/pr-check");
    let count = rt.state.master_feed.custom_events.len();
    click(&mut rt, "hub-test-run");
    assert_eq!(rt.state.master_feed.custom_events.len(), count);
    assert!(says(&rt, "events from this source are off"));

    click(&mut rt, "hub-source-route/github/receipt");
    click(&mut rt, "hub-test-run");
    assert!(says(&rt, "quiet receipts"));
    assert!(rt.state.master_feed.custom_events.last().unwrap().is_receipt());

    click(&mut rt, "hub-source-route/github/as-sent");
    assert_eq!(rt.state.hub_source_route("github"), None);
    click(&mut rt, "hub-github-open");
    assert_eq!(rt.state.active_tab, WorkspaceTab::Chat);
    assert_eq!(
        rt.state.active_thread().map(|t| t.title.as_str()),
        Some("Set up GitHub → Hub")
    );
}

#[test]
fn the_guide_to_hub_events_can_be_copied() {
    let (mut state, _sent) = live();
    state.switch_tab(WorkspaceTab::Automations);
    let mut rt = sized(state, (1200.0, 1600.0));
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    click(&mut rt, "hub-guide-toggle");
    assert!(shows(&rt, "hub-guide-text"));
    click(&mut rt, "hub-guide-copy");
    let copied = clipboard.content().unwrap().text().to_owned();
    assert!(copied.contains("r3 hub push") && copied.contains("```r3-hub"));
}

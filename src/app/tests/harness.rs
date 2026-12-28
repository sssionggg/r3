#![forbid(unsafe_code)]

//! Shared headless runtime, input, query, and entity-builder helpers for `src/app/tests`.

use std::sync::mpsc::Receiver;

use rune::{ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

use crate::app::{AppState, ConnectionState, handle_key};
use crate::client::{ClientCommand, ServerBridge};
use crate::protocol::{
    PullRequestDetail, PullRequestEntry, ThreadLineage, ThreadPullRequestLink, ThreadShell,
    TimelineItem,
};
use crate::ui::view;

/// Standard 60 Hz frame delta used by headless test runtimes.
pub(super) const TICK: f64 = 1.0 / 60.0;

// ---------------------------------------------------------------------------
// Connection, state & scene fixtures
// ---------------------------------------------------------------------------

/// Standard live `ConnectionState::Connected` pointing at `http://127.0.0.1:3773`.
pub(super) fn connected_state() -> ConnectionState {
    ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        ws_live: true,
    }
}

/// Fixture `AppState` marked connected (`ws_live: true`) with `draft_threads` cleared,
/// without attaching a recording `ServerBridge` (so disk persistence stays off).
pub(super) fn connected() -> AppState {
    let mut state = AppState::new_with_fixtures();
    state.connection = connected_state();
    state.draft_threads.clear();
    state
}

/// Connected fixture `AppState` paired with a recording `ServerBridge` command receiver.
/// Leaves thread statuses, worktree paths, and initial selection as provided by fixtures.
pub(super) fn live() -> (AppState, Receiver<ClientCommand>) {
    let mut state = connected();
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    (state, sent)
}

/// Runs the named demo scene setup from `crate::SCENES` against an existing `AppState`.
pub(super) fn apply_scene(state: &mut AppState, name: &str) {
    let (_, setup) = crate::SCENES
        .iter()
        .find(|(n, _)| *n == name)
        .unwrap_or_else(|| panic!("unknown scene: {name}"));
    setup(state);
}

/// Creates an empty `AppState::new(false)` and applies the named demo scene from `crate::SCENES`.
pub(super) fn scene(name: &str) -> AppState {
    let mut state = AppState::new(false);
    apply_scene(&mut state, name);
    state
}

// ---------------------------------------------------------------------------
// Runtime construction & frame stepping
// ---------------------------------------------------------------------------

/// Bare headless runtime at `w × h` (dark, 1× scale) with a single initial `frame(0.0)`.
/// Does NOT wire `crate::poll` or `handle_key` — use for static layout checks or tests
/// where polling would emit background RPCs / consume async state.
pub(super) fn mount_sized(state: AppState, w: f32, h: f32) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, (w, h), Env::new(true, 1.0));
    rt.step_headless(0.0);
    rt
}

/// Bare headless runtime at the default `1360 × 860` desktop size (no `poll` / `on_key`,
/// single `frame(0.0)`).
pub(super) fn mount(state: AppState) -> Runtime<AppState> {
    mount_sized(state, 1360.0, 860.0)
}

/// Interactive headless runtime at `w × h` (dark, 1× scale) with `crate::poll` and
/// `handle_key` wired, settled for 20 frames.
pub(super) fn sized(state: AppState, w: f32, h: f32) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, (w, h), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    rt
}

/// Interactive headless runtime at the default `1360 × 860` desktop size with
/// `crate::poll` and `handle_key` wired, settled for 20 frames.
pub(super) fn runtime(state: AppState) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    rt
}

/// Flushes any direct `rt.state` mutations and steps up to `frames` ticks at 60 Hz (`TICK`),
/// stopping early once the runtime reaches a quiet steady state.
pub(super) fn settle_frames(rt: &mut Runtime<AppState>, frames: usize) {
    rt.update(|_, _| {});
    for _ in 0..frames {
        if !rt.step_headless(TICK) {
            break;
        }
    }
}

/// Flushes any direct `rt.state` mutations and steps 20 frames at 60 Hz (~333 ms).
pub(super) fn settle(rt: &mut Runtime<AppState>) {
    settle_frames(rt, 20);
}

// ---------------------------------------------------------------------------
// Input, composer & command-channel helpers
// ---------------------------------------------------------------------------

/// Asserts `key` is mounted on screen, clicks it via `rt.click(key)`, and settles 20 frames.
pub(super) fn click(rt: &mut Runtime<AppState>, key: &str) {
    assert!(rt.find(key).is_some(), "{key} is on screen");
    rt.click(key);
    settle(rt);
}

/// Asserts `key` is mounted on screen, secondary-clicks its center, and settles 20 frames.
pub(super) fn right_click(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is on screen"));
    rt.secondary_down(x, y);
    rt.secondary_up(x, y);
    settle(rt);
}

/// Picks item `id` from the open native `PopupMenu` and settles 20 frames.
pub(super) fn pick_popup(rt: &mut Runtime<AppState>, id: &str) {
    assert!(
        rt.popup_menu().is_some(),
        "expected native popup menu to be open before picking {id:?}"
    );
    rt.resolve_popup(Some(id))
        .unwrap_or_else(|err| panic!("failed to pick {id:?} from popup menu: {err}"));
    settle(rt);
}

/// Dismisses the open native `PopupMenu` without picking an item and settles 20 frames.
#[allow(dead_code)]
pub(super) fn dismiss_popup(rt: &mut Runtime<AppState>) {
    assert!(
        rt.popup_menu().is_some(),
        "expected native popup menu to be open before dismissing"
    );
    rt.resolve_popup(None)
        .unwrap_or_else(|err| panic!("failed to dismiss popup menu: {err}"));
    settle(rt);
}

/// Recursively checks whether a native `PopupMenu` (or any of its submenus) contains an item `id`.
pub(super) fn popup_has_item(menu: &rune::PopupMenu, id: &str) -> bool {
    menu.entries().iter().any(|entry| match entry {
        rune::PopupEntry::Item(item) => item.id() == id,
        rune::PopupEntry::Submenu { menu, .. } => popup_has_item(menu, id),
        _ => false,
    })
}

/// Finds a direct submenu with matching `title` inside a native `PopupMenu`.
pub(super) fn popup_submenu<'a>(
    menu: &'a rune::PopupMenu,
    title: &str,
) -> Option<&'a rune::PopupMenu> {
    menu.entries().iter().find_map(|entry| match entry {
        rune::PopupEntry::Submenu {
            title: sub_title,
            menu,
            ..
        } if sub_title == title => Some(menu),
        _ => None,
    })
}

/// Returns direct item IDs inside a native `PopupMenu` in display order (skipping separators/submenus).
pub(super) fn popup_direct_item_ids(menu: &rune::PopupMenu) -> Vec<&str> {
    menu.entries()
        .iter()
        .filter_map(|entry| match entry {
            rune::PopupEntry::Item(item) => Some(item.id()),
            _ => None,
        })
        .collect()
}

/// Sends a raw pointer down + up at the center of `rect` (`[x, y, w, h]`) without settling.
pub(super) fn click_rect(rt: &mut Runtime<AppState>, rect: [f32; 4]) {
    let cx = rect[0] + rect[2] * 0.5;
    let cy = rect[1] + rect[3] * 0.5;
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
}

/// Constructs a `KeyEvent` with the given `cmd`, `shift`, and `alt` modifiers.
pub(super) fn key_ev(key: Key, cmd: bool, shift: bool, alt: bool) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            cmd,
            shift,
            alt,
            ..Mods::default()
        },
    }
}

/// Sends an unmodified `Key` event and settles 20 frames.
pub(super) fn press(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent::from(key));
    settle(rt);
}

/// Sends `⌘<ch>` (plus `⇧` when `shift` is true) and settles 20 frames.
pub(super) fn command(rt: &mut Runtime<AppState>, ch: char, shift: bool) {
    rt.key(key_ev(Key::Command(ch), true, shift, false));
    settle(rt);
}

/// Replaces the main composer contents with rich markdown (caret at end).
pub(super) fn write(state: &mut AppState, markdown: &str) {
    state.composer = crate::composer_md::new_rich_edit(markdown);
}

/// Discards all `ClientCommand`s currently buffered in `sent`.
pub(super) fn forget(sent: &Receiver<ClientCommand>) {
    for _ in sent.try_iter() {}
}

/// Drains and returns all `ClientCommand`s currently buffered in `sent`.
pub(super) fn commands(sent: &Receiver<ClientCommand>) -> Vec<ClientCommand> {
    sent.try_iter().collect()
}

// ---------------------------------------------------------------------------
// Element & text queries
// ---------------------------------------------------------------------------

/// Bounding box `(x, y, width, height)` of the element with `key`, if mounted.
pub(super) fn rect_of(rt: &Runtime<AppState>, key: &str) -> Option<(f32, f32, f32, f32)> {
    let [x, y, w, h] = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))?
        .rect;
    Some((x, y, w, h))
}

/// Returns the non-exiting `ElementInfo` for `key`, panicking if it is not on screen.
pub(super) fn info(rt: &Runtime<AppState>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("{key} is on screen"))
}

/// Whether a non-exiting element with `key` is currently mounted.
pub(super) fn shows(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// Whether any non-exiting element's text equals `wanted` exactly.
pub(super) fn shows_text(rt: &Runtime<AppState>, wanted: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref() == Some(wanted))
}

/// Whether any non-exiting element's text contains `words` as a substring.
pub(super) fn says(rt: &Runtime<AppState>, words: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
}

/// Collects the text of every non-exiting element currently mounted in `rt`.
pub(super) fn visible_texts(rt: &Runtime<AppState>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

// ---------------------------------------------------------------------------
// Entity builders
// ---------------------------------------------------------------------------

/// Builds an idle `ThreadShell` with `id`, `project_id`, and `title`, leaving timestamps
/// and optional metadata defaulted for concise struct-update overrides.
pub(super) fn test_thread(id: &str, project_id: &str, title: &str) -> ThreadShell {
    ThreadShell {
        id: id.to_owned(),
        project_id: project_id.to_owned(),
        title: title.to_owned(),
        status: "idle".to_owned(),
        ..ThreadShell::default()
    }
}

/// Builds a `ThreadLineage` linking a child thread to `parent_id` with `relationship`
/// (e.g. `"side_chat"`, `"subagent"`, `"fork"`). Sets `side_chat: Some(true)` when
/// `relationship` is `"side_chat"` or `"side-chat"`.
pub(super) fn test_lineage(parent_id: &str, relationship: &str) -> ThreadLineage {
    ThreadLineage {
        parent_thread_id: Some(parent_id.to_owned()),
        relationship_to_parent: Some(relationship.to_owned()),
        root_thread_id: Some(parent_id.to_owned()),
        side_chat: matches!(relationship, "side_chat" | "side-chat").then_some(true),
        workflow_step: None,
    }
}

/// Builds an open GitHub `PullRequestEntry` (`host = "github.com"`,
/// `url = "https://github.com/{repository}/pull/{number}"`, `state = "open"`).
pub(super) fn test_pr(
    project_id: &str,
    repository: &str,
    number: u64,
    title: &str,
) -> PullRequestEntry {
    PullRequestEntry {
        host: "github.com".to_owned(),
        project_id: project_id.to_owned(),
        repository: repository.to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/{repository}/pull/{number}"),
        state: "open".to_owned(),
        ..PullRequestEntry::default()
    }
}

/// Builds a GitHub `ThreadPullRequestLink` (`host = "github.com"`, `source = "created"`,
/// `url = "https://github.com/{repository}/pull/{number}"`, `linked_at = "2026-12-21T00:00:00Z"`,
/// `snapshot = None`).
pub(super) fn test_pr_link(repository: &str, number: u64) -> ThreadPullRequestLink {
    ThreadPullRequestLink {
        host: "github.com".to_owned(),
        repository: repository.to_owned(),
        number,
        url: format!("https://github.com/{repository}/pull/{number}"),
        source: "created".to_owned(),
        linked_at: "2026-12-21T00:00:00Z".to_owned(),
        snapshot: None,
    }
}

/// Builds an open GitHub `PullRequestDetail` (`url = "https://github.com/{repository}/pull/{number}"`,
/// `state = "open"`).
pub(super) fn test_pr_detail(
    repository: &str,
    number: u64,
    title: &str,
) -> PullRequestDetail {
    PullRequestDetail {
        repository: repository.to_owned(),
        number,
        title: title.to_owned(),
        url: format!("https://github.com/{repository}/pull/{number}"),
        state: "open".to_owned(),
        ..PullRequestDetail::default()
    }
}

/// Builds a `TimelineItem::UserMessage` with `id == message_id`, empty `attachments`,
/// and `timestamp = "now"`.
pub(super) fn user_msg(id: &str, text: &str) -> TimelineItem {
    TimelineItem::UserMessage {
        id: id.to_owned(),
        message_id: id.to_owned(),
        text: text.to_owned(),
        attachments: Vec::new(),
        timestamp: "now".to_owned(),
        automation: None,
    }
}

/// Builds a non-streaming `TimelineItem::AssistantMessage` with `id == message_id`
/// and `timestamp = "now"`.
pub(super) fn assistant_msg(id: &str, text: &str) -> TimelineItem {
    TimelineItem::AssistantMessage {
        id: id.to_owned(),
        message_id: id.to_owned(),
        text: text.to_owned(),
        streaming: false,
        timestamp: "now".to_owned(),
        meta: None,
    }
}

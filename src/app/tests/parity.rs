#![forbid(unsafe_code)]

use super::harness::command;
use super::*;
use crate::client::{ClientCommand, ComposerKind};
use crate::composer_md::{new_edit, to_markdown};
use crate::ui::popout::{popout_thread_view, popout_window_key};
use rune::{ClipboardContent, ClipboardImage};
use std::path::PathBuf;

const MAIN: &str = "thr-rune-port";
const OTHER: &str = "thr-relay-reconnect";

fn settle(rt: &mut Runtime<AppState>) {
    for _ in 0..18 {
        if !rt.step_headless(1.0 / 60.0) {
            break;
        }
    }
}

fn workspace(state: AppState) -> Runtime<AppState> {
    let mut rt = Runtime::new(state, view, (1360.0, 860.0), Env::new(true, 1.0));
    rt.poll = Some(crate::poll);
    rt.on_key = Some(handle_key);
    settle(&mut rt);
    rt
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    assert!(rt.find(key).is_some(), "missing {key}");
    rt.click(key);
    settle(rt);
}

fn enter(rt: &mut Runtime<AppState>, shift: bool) {
    let mut event = KeyEvent::from(Key::Enter);
    event.mods.shift = shift;
    rt.key(event);
    settle(rt);
}

fn user(i: usize) -> TimelineItem {
    TimelineItem::UserMessage {
        id: format!("prompt-{i}"),
        message_id: format!("message-{i}"),
        text: format!("Question {i}"),
        attachments: vec![],
        timestamp: "now".into(),
        automation: None,
    }
}

#[test]
fn hovering_only_changes_the_memo_of_the_containing_turn() {
    use crate::ui::timeline::hash_turn_items;
    let mut state = AppState::new_with_fixtures();
    state.hovered_timeline_item = None;
    let a = [user(0)];
    let b = [
        user(1),
        TimelineItem::AssistantMessage {
            id: "answer".into(),
            message_id: "response".into(),
            text: "Hi".into(),
            timestamp: "now".into(),
            streaming: false,
            meta: None,
        },
    ];
    let before = hash_turn_items(&state, MAIN, &a);
    let other = hash_turn_items(&state, MAIN, &b);
    state.hovered_timeline_item = Some("answer".into());
    assert_eq!(hash_turn_items(&state, MAIN, &a), before);
    assert_ne!(hash_turn_items(&state, MAIN, &b), other);
}

#[test]
fn popout_keeps_rich_text_and_files_and_only_mounts_nearby_turns() {
    let mut state = AppState::new_with_fixtures();
    state
        .timelines
        .insert(OTHER.into(), (0..160).map(user).collect::<Vec<_>>());
    state.composer = new_edit("Main draft");
    let mut rt = Runtime::new(
        state,
        popout_thread_view,
        (840.0, 690.0),
        Env::new(true, 1.0),
    );
    rt.set_window_key(Some(&popout_window_key(OTHER)));
    settle(&mut rt);
    assert!(rt.find(&format!("popout-turns/{OTHER}")).is_some());
    assert!(rt.find("turn/prompt-159").is_some());
    assert!(rt.find("turn/prompt-0").is_none());
    assert!(rt.state.minimap_visible_turns.is_empty());
    let input = format!("popout-input/{OTHER}");
    click(&mut rt, &input);
    rt.paste("**Bold**");
    enter(&mut rt, true);
    rt.paste("next line");
    let image = ClipboardImage::from_rgba(1, 1, &[255; 4]).unwrap();
    rt.paste_content(ClipboardContent::new("").with_image(image));
    rt.paste_content(ClipboardContent::new("").with_files([PathBuf::from("Cargo.toml")]));
    settle(&mut rt);
    let draft = &rt.state.popout_composers[OTHER];
    assert!(draft.is_plain());
    assert_eq!(draft.text, "**Bold**\nnext line");
    assert_eq!(to_markdown(draft), "**Bold**\nnext line");
    assert_eq!(rt.state.popout_attachments(OTHER).len(), 2);
    assert!(rt.state.composer_attachments.is_empty());
    assert!(rt.state.popout_attachments(MAIN).is_empty());

    rt.update(|s, tx| s.handle_popout_closed(tx));
    let mut rt = Runtime::new(
        rt.state,
        popout_thread_view,
        (840.0, 690.0),
        Env::new(true, 1.0),
    );
    rt.set_window_key(Some(&popout_window_key(OTHER)));
    settle(&mut rt);
    click(&mut rt, &input);
    enter(&mut rt, false);
    let TimelineItem::UserMessage {
        text, attachments, ..
    } = rt.state.timelines[OTHER].last().unwrap()
    else {
        panic!("missing reply")
    };
    assert_eq!(text, "**Bold**\nnext line");
    assert_eq!(attachments.len(), 2);
    assert!(rt.state.popout_attachments(OTHER).is_empty());
    assert!(rt.state.popout_composers[OTHER].text.is_empty());
    assert_eq!(to_markdown(&rt.state.composer), "Main draft");
}

#[test]
fn a_popout_upload_counts_as_unsaved_and_returns_on_failed_delivery() {
    let mut s = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    s.bridge = Some(bridge);
    s.connection = ConnectionState::Connected {
        base_url: "http://localhost".into(),
        ws_live: true,
    };
    assert!(s.unsaved_work_items(false).is_empty());
    let mut tx = rune::Tx::default();
    s.pop_out_thread(OTHER, &mut tx);
    s.attach_paths_to(Some(OTHER), &[PathBuf::from("Cargo.toml")]);
    let local_id = s.popout_attachments(OTHER)[0].local_id.clone();
    assert!(!s.unsaved_work_items(false).is_empty());
    assert!(!s.unsaved_work_items(true).is_empty());
    assert!(!s.can_send_popout(OTHER));
    s.apply_event(ClientEvent::AttachmentUploadReady {
        local_id,
        attachment_id: "uploaded".into(),
    });
    assert!(s.can_send_popout(OTHER));
    *s.popout_composer_mut(OTHER) = new_edit("**old**\ntext");
    s.send_popout_message(OTHER);
    let (thread_id, message_id, draft) = sent
        .try_iter()
        .find_map(|cmd| match cmd {
            ClientCommand::SendMessage {
                thread_id,
                message_id,
                draft,
                ..
            } => Some((thread_id, message_id, draft)),
            _ => None,
        })
        .unwrap();
    assert_eq!(thread_id, OTHER);
    assert!(matches!(draft.composer, ComposerKind::Popout));
    assert_eq!(draft.attachments[0].id, "uploaded");
    *s.popout_composer_mut(OTHER) = new_edit("**new**");
    s.apply_event(ClientEvent::MessageDispatchFailed {
        thread_id,
        message_id,
        draft,
        error: "Not sent".into(),
    });
    assert_eq!(
        to_markdown(&s.popout_composers[OTHER]),
        "**old**\ntext\n\n**new**"
    );
    assert_eq!(
        s.popout_attachments(OTHER)[0].to_summary().unwrap().id,
        "uploaded"
    );
}

fn patch(path: &str, body: &str) -> String {
    let lines = body.lines().count();
    let added: String = body.lines().map(|l| format!("+{l}\n")).collect();
    format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{added}"
    )
}

#[test]
fn changing_diff_scope_isolates_late_successes_and_failures() {
    let mut s = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    s.bridge = Some(bridge);
    s.connection = ConnectionState::Connected {
        base_url: "http://localhost".into(),
        ws_live: true,
    };
    s.timelines.insert(
        MAIN.into(),
        [2, 1, 1, 0]
            .map(|turn_count| TimelineItem::Checkpoint {
                id: format!("item-{turn_count}"),
                checkpoint_id: format!("cp-{turn_count}"),
                scope_id: "repo".into(),
                turn_count,
                files_count: 1,
            })
            .to_vec(),
    );
    assert_eq!(s.checkpoint_turns(), [1, 2]);
    s.open_right_panel_diff();
    let mut rt = workspace(s);
    let loads = || {
        sent.try_iter()
            .filter_map(|cmd| match cmd {
                ClientCommand::LoadThreadDiff {
                    thread_id, scope, last_turn, ..
                } => {
                    assert_eq!((thread_id.as_str(), last_turn), (MAIN, 2));
                    Some(scope)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(loads(), [DiffScope::All]);
    click(&mut rt, "diff-turn/2");
    assert_eq!(loads(), [DiffScope::Turn(2)]);
    let all = patch("workspace.rs", "all");
    let second = patch("turn.rs", "change");
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadDiffLoaded {
            thread_id: MAIN.into(),
            diff: all.clone(),
        });
        assert!(matches!(s.diff_load, DiffLoad::Loading { .. }));
        assert!(s.diff_state.files().is_empty());
        s.apply_event(ClientEvent::ScopedDiffFinished {
            thread_id: MAIN.into(),
            scope: DiffScope::Turn(2),
            result: Ok(second.clone()),
        });
    });
    settle(&mut rt);
    assert_eq!(rt.state.diff_state.files()[0].path(), "turn.rs");
    click(&mut rt, "diff-find");
    rt.paste("missing");
    settle(&mut rt);
    assert_eq!(rt.state.diff_find.count_label(), "No matches");
    click(&mut rt, "diff-turn/1");
    assert!(!rt.state.diff_find.open);
    assert_eq!(loads(), [DiffScope::Turn(1)]);
    click(&mut rt, "diff-all");
    assert_eq!(loads(), [DiffScope::All]);
    assert_eq!(rt.state.diff_state.files()[0].path(), "workspace.rs");
    for result in [Ok(patch("first.rs", "one")), Err("late".into())] {
        rt.state.apply_event(ClientEvent::ScopedDiffFinished {
            thread_id: MAIN.into(),
            scope: DiffScope::Turn(1),
            result,
        });
        assert!(matches!(rt.state.diff_load, DiffLoad::Loading { .. }));
        assert_eq!(rt.state.thread_diffs[MAIN], all);
        assert_eq!(rt.state.scoped_diffs[&DiffScope::Turn(2)], second);
        assert_eq!(rt.state.diff_state.files()[0].path(), "workspace.rs");
    }
    rt.state.select_diff_scope(DiffScope::Turn(2));
    rt.state.select_thread(OTHER.into());
    assert!(rt.state.diff_scope == DiffScope::All);
    assert!(rt.state.scoped_diffs.is_empty());
}

#[test]
fn an_offline_checkpoint_shows_only_its_recorded_changes() {
    let mut s = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    s.bridge = Some(bridge);
    s.connection = ConnectionState::Connected {
        base_url: "http://localhost".into(),
        ws_live: true,
    };
    let mut items = Vec::new();
    for turn in 1..=2 {
        items.push(user(turn));
        items.push(TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
            id: format!("file-{turn}"),
            file_name: format!("{turn}.rs"),
            additions: 1,
            deletions: 0,
            diff_str: None,
            old_str: None,
            new_str: Some("added".into()),
            diff_from: None,
            started_at: None,
            updated_at: None,
        })));
        items.push(TimelineItem::Checkpoint {
            id: format!("item-{turn}"),
            checkpoint_id: format!("cp-{turn}"),
            scope_id: "repo".into(),
            turn_count: turn as u32,
            files_count: 1,
        });
    }
    s.timelines.insert(MAIN.into(), items);
    s.select_diff_scope(DiffScope::Turn(1));
    assert!(matches!(s.diff_load, DiffLoad::Loading { .. }));
    s.apply_event(ClientEvent::WsStatus(false));
    assert_eq!(s.diff_load, DiffLoad::Settled);
    assert_eq!(s.diff_state.files().len(), 1);
    assert_eq!(s.diff_state.files()[0].path(), "1.rs");
    s.select_diff_scope(DiffScope::Turn(2));
    assert_eq!(s.diff_state.files().len(), 1);
    assert_eq!(s.diff_state.files()[0].path(), "2.rs");
    assert_eq!(
        sent.try_iter()
            .filter(|cmd| matches!(cmd, ClientCommand::LoadThreadDiff { .. }))
            .count(),
        1
    );
}

#[test]
fn find_in_file_and_editor_counts_and_scrolls_without_changing_the_file() {
    let mut s = AppState::new_with_fixtures();
    let body = format!("start Target\n{}second target\n", "line\n".repeat(100));
    s.demo_file_contents.insert("find.rs".into(), body.clone());
    s.open_right_panel_files();
    s.open_workspace_file("find.rs".into());
    let mut rt = workspace(s);
    for editor in [false, true] {
        if editor {
            click(&mut rt, "file-edit");
        }
        click(&mut rt, "files-find");
        rt.paste("target");
        settle(&mut rt);
        assert_eq!(rt.state.files_find.count_label(), "1/2");
        enter(&mut rt, false);
        assert_eq!(rt.state.files_find.count_label(), "2/2");
        assert!(rt.scroll_offset_f64("file-code-scroll").unwrap().1 > 500.0);
        enter(&mut rt, true);
        assert_eq!(rt.state.files_find.count_label(), "1/2");
        assert!(rt.scroll_offset_f64("file-code-scroll").unwrap().1 < 2.0);
        rt.key(KeyEvent::from(Key::Escape));
        settle(&mut rt);
        assert!(!rt.state.files_find.open);
        assert_eq!(&*rt.state.selected_file_contents, body);
        assert!(!rt.state.file_has_changes());
    }
    click(&mut rt, "files-find");
    rt.paste("missing");
    settle(&mut rt);
    assert_eq!(rt.state.files_find.count_label(), "No matches");
    rt.state.open_workspace_file("next.rs".into());
    assert!(!rt.state.files_find.open);
}

#[test]
fn find_in_diff_unfolds_and_jumps_between_files_and_wraps() {
    let mut s = AppState::new_with_fixtures();
    let body = format!("{}needle\n{}", "plain\n".repeat(70), "plain\n".repeat(70));
    s.thread_diffs
        .insert(MAIN.into(), patch("a.rs", &body) + &patch("b.rs", &body));
    s.rebuild_diff_state();
    s.diff_state.set_collapsed(1, true);
    s.open_right_panel_diff();
    let mut rt = workspace(s);
    click(&mut rt, "diff-find");
    rt.paste("needle");
    settle(&mut rt);
    assert_eq!(rt.state.diff_find.count_label(), "1/2");
    enter(&mut rt, true);
    assert_eq!(rt.state.diff_find.count_label(), "2/2");
    assert_eq!(rt.state.diff_state.visible_file(), 1);
    assert!(!rt.state.diff_state.collapsed(1));
    click(&mut rt, "diff-find-next");
    assert_eq!(rt.state.diff_find.count_label(), "1/2");
    assert_eq!(rt.state.diff_state.visible_file(), 0);
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.diff_find.open);
}

#[test]
fn cmd_f_and_cmd_g_route_to_files_and_diff_find() {
    let mut s = AppState::new_with_fixtures();
    let body = format!("alpha needle\n{}beta needle\n", "plain\n".repeat(40));
    s.demo_file_contents.insert("find.rs".into(), body.clone());
    s.thread_diffs.insert(MAIN.into(), patch("a.rs", &body));
    s.rebuild_diff_state();
    s.open_right_panel_files();
    s.open_workspace_file("find.rs".into());
    let mut rt = workspace(s);

    // Clicking inside the file code area -> Cmd+F opens in-file Find, Cmd+G steps, Esc closes.
    rt.click("file-code-area");
    settle(&mut rt);
    let cmd = |ch: char, shift: bool| KeyEvent {
        key: Key::Command(ch),
        mods: rune::Mods { cmd: true, shift, ..Default::default() },
    };
    rt.key(cmd('f', false));
    settle(&mut rt);
    assert!(rt.state.files_find.open && rt.state.files_find.query.focused);
    rt.paste("needle");
    settle(&mut rt);
    assert_eq!(rt.state.files_find.count_label(), "1/2");
    rt.key(cmd('g', false));
    settle(&mut rt);
    assert_eq!(rt.state.files_find.count_label(), "2/2");
    rt.key(cmd('g', true));
    settle(&mut rt);
    assert_eq!(rt.state.files_find.count_label(), "1/2");
    // Cmd+G from the chat composer must NOT advance an unfocused in-file Find.
    rt.update(|_, tx| tx.focus("composer-input", false));
    settle(&mut rt);
    rt.key(cmd('g', false));
    settle(&mut rt);
    assert_eq!(rt.state.files_find.count_label(), "1/2");
    rt.click("file-code-area");
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.files_find.open);

    // Clicking inside diff content -> Cmd+F opens Diff Find, Cmd+G steps, Esc closes.
    rt.update(|s, _| s.open_right_panel_diff());
    settle(&mut rt);
    rt.click("diff-workspace");
    settle(&mut rt);
    rt.key(cmd('f', false));
    settle(&mut rt);
    assert!(rt.state.diff_find.open && rt.state.diff_find.query.focused);
    rt.paste("needle");
    settle(&mut rt);
    assert_eq!(rt.state.diff_find.count_label(), "1/2");
    rt.key(cmd('g', false));
    settle(&mut rt);
    assert_eq!(rt.state.diff_find.count_label(), "2/2");
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.diff_find.open);
}

#[test]
fn wire_checkpoints_map_app_run_ordinal_and_skip_stale_entries() {
    let mut proj: crate::protocol::ThreadProjection = serde_json::from_value(serde_json::json!({
        "thread": {
            "id": MAIN,
            "projectId": "proj-t3code",
            "title": "Checkpoints",
            "updatedAt": "2026-12-24T00:00:00Z"
        },
        "checkpoints": [
            { "id": "cp-1", "appRunOrdinal": 1, "status": "ready", "files": [] },
            { "id": "cp-base", "appRunOrdinal": null, "status": "ready", "files": [] },
            { "id": "cp-2", "appRunOrdinal": 2, "status": "ready", "files": [] },
            { "id": "cp-stale", "appRunOrdinal": 3, "status": "stale", "files": [] },
            { "id": "cp-4", "appRunOrdinal": 4, "status": "ready", "files": [] }
        ],
        "visibleTurnItems": [
            { "item": { "id": "it-c1", "type": "checkpoint", "checkpointId": "cp-1", "files": [] } },
            { "item": { "id": "it-cb", "type": "checkpoint", "checkpointId": "cp-base", "files": [] } },
            { "item": { "id": "it-c2", "type": "checkpoint", "checkpointId": "cp-2", "files": [] } },
            { "item": { "id": "it-cs", "type": "checkpoint", "checkpointId": "cp-stale", "files": [] } },
            { "item": { "id": "it-c4", "type": "checkpoint", "checkpointId": "cp-4", "files": [] } }
        ]
    }))
    .expect("wire projection parses");
    proj.restore_deduped_bodies();
    let items: Vec<TimelineItem> = proj
        .visible_turn_items
        .iter()
        .filter_map(|row| TimelineItem::from_turn_item_value(&row.item, &proj.messages))
        .collect();
    let mut s = AppState::new_with_fixtures();
    s.timelines.insert(MAIN.into(), items);
    assert_eq!(s.checkpoint_turns(), vec![1, 2, 4]);

    // Live checkpoint.captured updates a checkpoint's ordinal in place.
    s.apply_event(ClientEvent::ThreadCheckpointCaptured {
        thread_id: MAIN.into(),
        checkpoint_id: "cp-stale".into(),
        turn_count: 5,
    });
    assert_eq!(s.checkpoint_turns(), vec![1, 2, 4, 5]);
}

#[test]
fn diff_refresh_preserves_find_and_esc_does_not_stop_agent() {
    let mut s = AppState::new_with_fixtures();
    let (bridge, sent) = ServerBridge::recording();
    s.bridge = Some(bridge);
    s.connection = ConnectionState::Connected {
        base_url: "http://127.0.0.1:3773".into(),
        ws_live: true,
    };
    if let Some(t) = s.threads.iter_mut().find(|t| t.id == MAIN) {
        t.status = "running".into();
        t.active_run_id = Some("run-1".into());
    }
    s.thread_diffs.insert(MAIN.into(), patch("a.rs", "alpha needle\n"));
    s.rebuild_diff_state();
    s.open_right_panel_diff();
    let mut rt = workspace(s);
    click(&mut rt, "diff-find");
    rt.paste("needle");
    settle(&mut rt);
    assert_eq!(rt.state.diff_find.count_label(), "1/1");

    // Live diff refresh must keep Diff Find open and recompute matches instead of leaking keys.
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadDiffLoaded {
            thread_id: MAIN.into(),
            diff: patch("a.rs", "alpha needle\nbeta needle\n"),
        });
    });
    settle(&mut rt);
    assert!(rt.state.diff_find.open);
    assert_eq!(rt.state.diff_find.count_label(), "1/2");

    // Blurring focus and pressing Esc closes Diff Find without stopping the running agent.
    rt.update(|_, tx| tx.blur());
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.diff_find.open);
    assert!(
        !sent.try_iter().any(|c| matches!(c, ClientCommand::StopThread(_))),
        "Esc while Diff Find is open must close Find, never stop the running agent"
    );
}

#[test]
fn closed_popout_failed_delivery_returns_to_main_and_delete_clears_popout_drafts() {
    let mut s = AppState::new_with_fixtures();
    s.select_thread(MAIN.into());
    let draft = crate::client::MessageDraft {
        text: "Recover me".into(),
        composer: ComposerKind::Popout,
        attachments: vec![],
        context_threads: vec![],
        fresh_context: false,
    };
    // Pop-out window is NOT open -> failed delivery must return text to Main composer.
    s.give_back_message(MAIN, draft, "Lost connection".into());
    assert!(
        s.composer.text.contains("Recover me"),
        "closed pop-out failure must land in main composer, got {:?}",
        s.composer.text
    );

    // Deleting a thread must also purge pop-out attachments so unsaved_work_items clears.
    let mut s2 = AppState::new_with_fixtures();
    s2.draft_threads.insert(OTHER.into());
    s2.popout_attachments_mut(OTHER).push(ComposerAttachment {
        local_id: "att-pop".into(),
        kind: "file".into(),
        name: "note.txt".into(),
        mime_type: "text/plain".into(),
        size_bytes: 4,
        preview: None,
        raw_bytes: None,
        status: ComposerAttachmentStatus::Uploading,
    });
    assert!(!s2.unsaved_work_items(true).is_empty());
    s2.delete_thread_by_id(OTHER);
    assert!(s2.unsaved_work_items(true).is_empty());
}

#[test]
fn composer_markdown_typing_html_code_paste_unfocused_paste_and_selection_wrap_end_to_end() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(MAIN.into());
    let mut rt = workspace(state);
    click(&mut rt, "composer-input");

    let type_str = |rt: &mut Runtime<AppState>, text: &str| {
        for ch in text.chars() {
            rt.key(KeyEvent::from(Key::Text(ch.to_string())));
        }
        settle(rt);
    };

    // 1. Exact user scenario: type `` ` ``, paste rich HTML `<code>...</code>` (as copied from
    //    docs or an r3 message), type `` `? `` and continue typing — raw Markdown stays verbatim.
    type_str(&mut rt, "can we build a service that replicate `");
    rt.paste_content(
        ClipboardContent::new("getRecentPrioritizationFees")
            .with_html("<p><code>getRecentPrioritizationFees</code></p>"),
    );
    settle(&mut rt);
    type_str(&mut rt, "`? that will save 500-950 RPS?");
    assert!(rt.state.composer.is_plain());
    assert_eq!(
        to_markdown(&rt.state.composer),
        "can we build a service that replicate `getRecentPrioritizationFees`? that will save 500-950 RPS?"
    );

    // 2. Selection wrapping with `` ` `` wraps in raw backticks and keeps inner text selected.
    rt.update(|s, _| {
        s.composer = new_edit("hello world");
        s.composer.focused = true;
        s.composer.set_selection(6, 11);
    });
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Text("`".to_owned())));
    settle(&mut rt);
    assert_eq!(rt.state.composer.text, "hello `world`");
    assert_eq!(to_markdown(&rt.state.composer), "hello `world`");
    assert_eq!(rt.state.composer.selected(), "world");

    // 3. Unfocused root paste inserts plain text verbatim without WYSIWYG HTML conversion.
    rt.update(|s, tx| {
        s.composer = new_edit("");
        s.composer.focused = false;
        tx.blur();
    });
    settle(&mut rt);
    rt.paste_content(
        ClipboardContent::new("`getRecentPrioritizationFees`")
            .with_html("<code>getRecentPrioritizationFees</code>"),
    );
    settle(&mut rt);
    type_str(&mut rt, "?");
    assert!(rt.state.composer.is_plain());
    assert_eq!(
        to_markdown(&rt.state.composer),
        "`getRecentPrioritizationFees`?"
    );

    // 4. Typing raw Markdown delimiters (`~~a~~`, fenced blocks, headings) never strips them.
    rt.update(|s, _| {
        s.composer = new_edit("");
        s.composer.focused = true;
    });
    settle(&mut rt);
    type_str(&mut rt, "```rust");
    enter(&mut rt, false);
    type_str(&mut rt, "let x = 1;");
    enter(&mut rt, false);
    type_str(&mut rt, "```");
    enter(&mut rt, true);
    type_str(&mut rt, "~~a~~ this is nice");
    assert_eq!(
        rt.state.composer.text,
        "```rust\nlet x = 1;\n```\n~~a~~ this is nice"
    );
    assert!(rt.state.composer.is_plain());
}

#[test]
fn side_chat_and_popout_composers_preserve_raw_markdown_with_shortcuts_and_undo() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(MAIN.into());
    state.start_side_chat_from_composer(None);
    let side_tid = state.active_right_panel_thread_id().unwrap().to_owned();
    let mut rt = workspace(state);

    let side_input = format!("side-chat-input/{side_tid}");
    click(&mut rt, &side_input);
    rt.update(|s, _| {
        let ed = s.side_chat_composer_mut(&side_tid);
        *ed = new_edit("alpha beta");
        ed.focused = true;
        ed.set_selection(0, 5);
    });
    settle(&mut rt);

    // ⌘B, ⌘I, ⇧⌘X, ⌘E all wrap/unwrap raw Markdown on the side-chat composer and stay plain.
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.side_chat_composers[&side_tid].text, "**alpha** beta");
    assert!(rt.state.side_chat_composers[&side_tid].is_plain());
    command(&mut rt, 'i', false);
    assert_eq!(
        rt.state.side_chat_composers[&side_tid].text,
        "***alpha*** beta"
    );
    command(&mut rt, 'x', true);
    assert_eq!(
        rt.state.side_chat_composers[&side_tid].text,
        "***~~alpha~~*** beta"
    );
    // ⌘Z undoes the ⇧⌘X wrap atomically and ⇧⌘Z redoes it.
    command(&mut rt, 'z', false);
    assert_eq!(
        rt.state.side_chat_composers[&side_tid].text,
        "***alpha*** beta"
    );
    command(&mut rt, 'z', true);
    assert_eq!(
        rt.state.side_chat_composers[&side_tid].text,
        "***~~alpha~~*** beta"
    );
    command(&mut rt, 'e', false);
    assert_eq!(
        rt.state.side_chat_composers[&side_tid].text,
        "***~~`alpha`~~*** beta"
    );

    // Popout composer also wraps raw Markdown on formatting shortcuts, supports ⌘↩ send, and
    // puts `*` outside `` `check` `` (`*`check`*`) instead of literal asterisks inside code.
    let mut pop_state = AppState::new_with_fixtures();
    pop_state.select_thread(MAIN.into());
    *pop_state.popout_composer_mut(OTHER) = new_edit("check ~~old~~");
    let mut pop_rt = Runtime::new(
        pop_state,
        popout_thread_view,
        (840.0, 690.0),
        Env::new(true, 1.0),
    );
    pop_rt.set_window_key(Some(&popout_window_key(OTHER)));
    settle(&mut pop_rt);
    let pop_input = format!("popout-input/{OTHER}");
    click(&mut pop_rt, &pop_input);
    pop_rt.update(|s, _| {
        let ed = s.popout_composer_mut(OTHER);
        ed.set_selection(0, 5);
        ed.focused = true;
    });
    settle(&mut pop_rt);
    command(&mut pop_rt, 'e', false);
    assert_eq!(pop_rt.state.popout_composers[OTHER].text, "`check` ~~old~~");
    assert!(pop_rt.state.popout_composers[OTHER].is_plain());
    command(&mut pop_rt, 'i', false);
    assert_eq!(
        pop_rt.state.popout_composers[OTHER].text,
        "*`check`* ~~old~~"
    );
    command(&mut pop_rt, 'z', false);
    assert_eq!(pop_rt.state.popout_composers[OTHER].text, "`check` ~~old~~");

    // Enter with a selection inside an unclosed fence replaces with `\n` instead of sending, and
    // Tab inside a fence inserts `\t` without blurring the popout composer.
    pop_rt.update(|s, _| {
        let ed = s.popout_composer_mut(OTHER);
        *ed = new_edit("```rust\nlet x = 1;\n");
        let s_pos = ed.text.find("x = 1").unwrap();
        ed.set_selection(s_pos, s_pos + 5);
        ed.focused = true;
    });
    settle(&mut pop_rt);
    enter(&mut pop_rt, false);
    assert_eq!(pop_rt.state.popout_composers[OTHER].text, "```rust\nlet \n;\n");
    pop_rt.key(KeyEvent::from(Key::Tab));
    settle(&mut pop_rt);
    assert!(pop_rt.state.popout_composers[OTHER].focused);
    assert_eq!(
        pop_rt.state.popout_composers[OTHER].text,
        "```rust\nlet \n\t;\n"
    );
}

#[test]
fn main_composer_fenced_triggers_history_shortcuts_tab_and_html_only_paste() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(MAIN.into());
    let mut rt = workspace(state);
    click(&mut rt, "composer-input");

    // 1. Inside a fenced code block, `#` / `$` / `@` must NOT open the trigger menu or hijack Enter.
    rt.update(|s, _| {
        s.composer = new_edit("```rust\n#");
        s.composer.focused = true;
    });
    settle(&mut rt);
    assert!(rt.state.detect_composer_trigger().is_none());
    enter(&mut rt, false);
    assert_eq!(rt.state.composer.text, "```rust\n#\n");

    // 2. Selecting a trigger token (`$foo`) suppresses the menu so ⌘E wraps instead of stalling.
    rt.update(|s, _| {
        s.composer = new_edit("$foo");
        s.composer.set_selection(0, 4);
        s.composer.focused = true;
    });
    settle(&mut rt);
    assert!(rt.state.detect_composer_trigger().is_none());
    command(&mut rt, 'e', false);
    assert_eq!(rt.state.composer.text, "`$foo`");

    // 3. Recalling a prompt from history, editing it with ⌘B, then pressing Down must NOT wipe it.
    rt.update(|s, _| {
        s.prompt_history.push("keep this prompt".to_owned());
        s.composer = new_edit("");
        s.composer.focused = true;
    });
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Up));
    settle(&mut rt);
    assert_eq!(rt.state.composer.text, "keep this prompt");
    rt.update(|s, _| {
        s.composer.set_selection(0, 4);
    });
    settle(&mut rt);
    command(&mut rt, 'b', false);
    assert_eq!(rt.state.composer.text, "**keep** this prompt");
    assert!(rt.state.prompt_history_cursor.is_none());
    rt.key(KeyEvent::from(Key::Down));
    settle(&mut rt);
    assert_eq!(rt.state.composer.text, "**keep** this prompt");

    // 4. HTML-only clipboard paste extracts plain text instead of silently disappearing.
    rt.update(|s, _| {
        s.composer = new_edit("hi ");
        s.composer.focused = true;
    });
    settle(&mut rt);
    rt.paste_content(ClipboardContent::new("").with_html("<p>from <b>html</b></p>"));
    settle(&mut rt);
    assert!(rt.state.composer.is_plain());
    assert_eq!(rt.state.composer.text, "hi from html");

    // 5. Tab on a list line indents by 2 spaces while keeping focus in the composer.
    rt.update(|s, _| {
        s.composer = new_edit("- item");
        s.composer.focused = true;
    });
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Tab));
    settle(&mut rt);
    assert!(rt.state.composer.focused);
    assert_eq!(rt.state.composer.text, "  - item");
}

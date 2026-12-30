#![forbid(unsafe_code)]

//! What the user wrote survives a failed send, a queued edit, and a file that changed on disk.

use super::harness::{connected, mount, runtime, shows_text, user_msg, write};
use super::*;
use crate::client::{ComposerKind, FileSave, FileSaveFailure, MessageDraft, QueueChange};
use crate::composer_md::to_markdown;
use crate::protocol::{QueuedRunItem, file_content_revision};

const THREAD: &str = "thr-rune-port";
const OTHER: &str = "thr-relay-reconnect";

fn live() -> AppState {
    let mut state = connected();
    state.select_thread(THREAD.to_owned());
    state
}

fn attachment(id: &str, status: ComposerAttachmentStatus) -> ComposerAttachment {
    ComposerAttachment {
        local_id: id.to_owned(),
        kind: "file".to_owned(),
        name: format!("{id}.txt"),
        mime_type: "text/plain".to_owned(),
        size_bytes: 4,
        status,
        preview: None,
        raw_bytes: None,
    }
}

fn sent(text: &str) -> MessageDraft {
    MessageDraft::text_only(ComposerKind::Main, text.to_owned())
}

fn send_fails(state: &mut AppState, thread_id: &str, message_id: &str, draft: MessageDraft) {
    state.apply_event(ClientEvent::MessageDispatchFailed {
        thread_id: thread_id.to_owned(),
        message_id: message_id.to_owned(),
        draft: Box::new(draft),
        error: "Couldn’t reach the server, so your message wasn’t sent.".to_owned(),
    });
}

fn attachment_ids(attachments: &[ComposerAttachment]) -> Vec<String> {
    attachments.iter().filter_map(ComposerAttachment::to_summary).map(|a| a.id).collect()
}

fn queue(state: &mut AppState, text: &str) {
    state.queued_runs.insert(
        THREAD.to_owned(),
        vec![QueuedRunItem {
            run_id: "run-q".to_owned(),
            message_id: "msg-q".to_owned(),
            text: text.to_owned(),
            attachments: attachment("queued", ComposerAttachmentStatus::Ready("att-q".to_owned()))
                .to_summary()
                .into_iter()
                .collect(),
            created_at: now_iso8601_utc(),
        }],
    );
}

#[test]
fn a_message_that_was_not_sent_returns_whole_above_the_next_draft() {
    let mut state = live();
    write(&mut state, "Fix the **parser**");
    state.composer_attachments =
        vec![attachment("log", ComposerAttachmentStatus::Ready("att-log".to_owned()))];
    state.composer_context_threads = vec![("env".into(), "child".into(), "Review".into())];
    state.arm_fresh_session();
    assert!(state.submit_composer());
    let Some(TimelineItem::UserMessage { message_id, attachments, .. }) =
        state.active_timeline().last().cloned()
    else {
        panic!("the message shows at once");
    };
    assert!(!state.is_fresh_session_armed() && state.composer_attachments.is_empty());

    write(&mut state, "And another thing");
    let draft = MessageDraft {
        attachments,
        context_threads: vec![("env".into(), "child".into(), "Review".into())],
        fresh_context: true,
        ..sent("Fix the **parser**")
    };
    send_fails(&mut state, THREAD, &message_id, draft);

    assert_eq!(to_markdown(&state.composer), "Fix the **parser**\n\nAnd another thing");
    assert_eq!(attachment_ids(&state.composer_attachments), ["att-log"]);
    assert_eq!(state.composer_context_threads.len(), 1);
    assert!(state.is_fresh_session_armed(), "/clear still applies to it");
    assert!(
        !state.active_timeline().iter().any(|it| it.id() == format!("local-{message_id}")),
        "a message that was not sent does not stay in the chat"
    );
    assert_eq!(
        state.error_banner.as_deref(),
        Some("Couldn’t reach the server, so your message wasn’t sent.")
    );
}

#[test]
fn a_message_returns_to_its_own_thread_when_another_is_open() {
    let mut state = live();
    write(&mut state, "Still writing this");
    send_fails(&mut state, OTHER, "msg-1", sent("Second"));
    send_fails(&mut state, OTHER, "msg-0", sent("First"));
    assert_eq!(to_markdown(&state.composer), "Still writing this");
    let title = state.thread_by_id(OTHER).unwrap().title.clone();
    assert!(state.error_banner.as_deref().unwrap().contains(&title), "it says where the text is");

    let draft = ComposerContent { markdown: "Draft".to_owned(), ..ComposerContent::default() };
    state.composer_drafts.insert(OTHER.to_owned(), draft);
    state.select_thread(OTHER.to_owned());
    assert_eq!(to_markdown(&state.composer), "First\n\nSecond\n\nDraft");
    state.select_thread(THREAD.to_owned());
    assert_eq!(to_markdown(&state.composer), "Still writing this");
}

#[test]
fn a_message_the_server_already_has_does_not_return() {
    let mut state = live();
    state
        .timelines
        .entry(THREAD.to_owned())
        .or_default()
        .push(user_msg("msg-9", "Delivered"));
    send_fails(&mut state, THREAD, "msg-9", sent("Delivered"));
    assert_eq!(to_markdown(&state.composer), "");
    assert_eq!(state.error_banner, None);
}

#[test]
fn a_queued_message_that_was_not_sent_leaves_the_queue() {
    let mut state = live();
    state.active_thread_mut().unwrap().status = "running".into();
    write(&mut state, "Then run the tests");
    assert!(state.queue_composer_message());
    let message_id = state.active_queued_runs()[0].message_id.clone();
    send_fails(&mut state, THREAD, &message_id, sent("Then run the tests"));
    assert!(state.active_queued_runs().is_empty());
    assert_eq!(to_markdown(&state.composer), "Then run the tests");
}

#[test]
fn side_chat_text_returns_to_where_it_was_typed() {
    let mut state = live();
    let draft = MessageDraft::text_only(ComposerKind::SideChat, "Why?".to_owned());
    send_fails(&mut state, "side-1", "msg-1", draft);
    assert_eq!(to_markdown(state.side_chat_composer_mut("side-1")), "Why?");
    assert_eq!(to_markdown(&state.composer), "");

    state.side_chat_fork_pending = true;
    state.apply_event(ClientEvent::SideChatFailed {
        source_thread_id: THREAD.to_owned(),
        prompt: Some("Why this approach?".to_owned()),
        error: "No".to_owned(),
    });
    assert!(!state.side_chat_fork_pending);
    assert_eq!(to_markdown(&state.composer), "/side Why this approach?");
}

#[test]
fn editing_a_queued_message_keeps_the_draft() {
    let mut state = live();
    queue(&mut state, "Run the tests");
    write(&mut state, "My long draft");
    state.composer_attachments = vec![attachment("shot", ComposerAttachmentStatus::Uploading)];
    state.composer_context_threads = vec![("env".into(), "child".into(), "Review".into())];

    state.begin_edit_queued_run("run-q");
    assert_eq!(to_markdown(&state.composer), "Run the tests");
    assert_eq!(attachment_ids(&state.composer_attachments), ["att-q"], "its own attachments");
    // The draft's upload finishes while it is out of sight.
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id: "shot".to_owned(),
        attachment_id: "att-shot".to_owned(),
    });
    state.cancel_edit_queued_run();
    assert_eq!(to_markdown(&state.composer), "My long draft");
    assert_eq!(attachment_ids(&state.composer_attachments), ["att-shot"]);
    assert_eq!(state.composer_context_threads.len(), 1);

    state.begin_edit_queued_run("run-q");
    write(&mut state, "Run the slow tests");
    assert!(state.submit_composer());
    let entry = &state.active_queued_runs()[0];
    assert_eq!(entry.text, "Run the slow tests");
    assert_eq!(entry.attachments.len(), 1, "editing the text keeps the attachments");
    assert_eq!(to_markdown(&state.composer), "My long draft");

    state.begin_edit_queued_run("run-q");
    state.cancel_queued_run("run-q");
    assert!(state.editing_queued_run.is_none());
    assert_eq!(to_markdown(&state.composer), "My long draft");
}

#[test]
fn leaving_the_thread_during_a_queued_edit_keeps_what_the_user_wrote() {
    let mut state = live();
    queue(&mut state, "Run the tests");
    write(&mut state, "My long draft");
    state.begin_edit_queued_run("run-q");
    write(&mut state, "Changed");
    state.select_thread(OTHER.to_owned());
    assert!(state.composer_attachments.is_empty(), "the queued message keeps its attachments");
    state.select_thread(THREAD.to_owned());
    assert_eq!(to_markdown(&state.composer), "My long draft");

    // Without a draft, a changed edit becomes one, and an unchanged one is dropped.
    write(&mut state, "");
    state.begin_edit_queued_run("run-q");
    write(&mut state, "Changed");
    state.select_thread(OTHER.to_owned());
    state.select_thread(THREAD.to_owned());
    assert_eq!(to_markdown(&state.composer), "Changed");
    write(&mut state, "");
    state.begin_edit_queued_run("run-q");
    state.select_thread(OTHER.to_owned());
    state.select_thread(THREAD.to_owned());
    assert_eq!(to_markdown(&state.composer), "");
}

#[test]
fn a_queued_edit_that_fails_restores_the_queue_and_returns_the_text() {
    let mut state = live();
    queue(&mut state, "Run the tests");
    let previous = state.active_queued_runs()[0].clone();
    state.begin_edit_queued_run("run-q");
    write(&mut state, "Run the slow tests");
    assert!(state.submit_composer());
    state.apply_event(ClientEvent::QueuedRunEditFailed {
        thread_id: THREAD.to_owned(),
        previous: Box::new(previous),
        draft: Box::new(sent("Run the slow tests")),
        error: "No".to_owned(),
    });
    assert_eq!(state.active_queued_runs()[0].text, "Run the tests");
    assert_eq!(to_markdown(&state.composer), "Run the slow tests");

    // The message can start running while it is edited.
    write(&mut state, "Draft");
    state.begin_edit_queued_run("run-q");
    write(&mut state, "Too late");
    state.queued_runs.clear();
    assert!(!state.submit_composer());
    assert_eq!(to_markdown(&state.composer), "Too late\n\nDraft");
    assert!(state.error_banner.as_deref().unwrap().contains("already left the queue"));
}

#[test]
fn a_queued_message_returns_to_its_place_when_a_change_fails() {
    let mut state = live();
    let run = |id: &str, time: &str| QueuedRunItem {
        run_id: id.to_owned(),
        text: id.to_owned(),
        created_at: format!("2026-12-22T10:0{time}:00.000Z"),
        ..Default::default()
    };
    let runs = vec![run("run-1", "1"), run("run-2", "2"), run("run-3", "3")];
    state.queued_runs.insert(THREAD.to_owned(), runs.clone());
    state.cancel_queued_run("run-2");
    assert_eq!(state.active_queued_runs().len(), 2);
    let failed = |change: QueueChange| ClientEvent::QueueChangeFailed {
        thread_id: THREAD.to_owned(),
        change: Box::new(change),
        error: "No".to_owned(),
    };
    state.apply_event(failed(QueueChange::Cancel(runs[1].clone())));
    assert_eq!(state.active_queued_runs(), runs);
    assert_eq!(state.error_banner.as_deref(), Some("No"));

    // The server's own list can show it again first.
    state.apply_event(failed(QueueChange::Start(runs[1].clone())));
    assert_eq!(state.active_queued_runs(), runs);
}

#[test]
fn a_message_on_its_way_to_the_queue_is_left_alone() {
    let mut state = live();
    queue(&mut state, "Run the tests");
    state.queued_runs.get_mut(THREAD).unwrap()[0].run_id = "pending-msg-q".to_owned();
    write(&mut state, "Draft");
    state.cancel_queued_run("pending-msg-q");
    state.start_queued_run("pending-msg-q");
    state.begin_edit_queued_run("pending-msg-q");
    assert_eq!(state.active_queued_runs().len(), 1);
    assert!(state.editing_queued_run.is_none());
    assert_eq!(to_markdown(&state.composer), "Draft");
    assert!(state.notice_banner.as_deref().unwrap().contains("still being sent"));
}

#[test]
fn asking_about_a_quote_in_a_side_chat_keeps_the_draft() {
    let mut state = live();
    write(&mut state, "Draft");
    state.ask_quote_in_side_chat("an invariant");
    assert!(state.side_chat_fork_pending);
    assert_eq!(to_markdown(&state.composer), "Draft");
}

const PATH: &str = "src/lib.rs";

fn load_file(state: &mut AppState, contents: &str) {
    let cwd = state.selected_file_cwd.clone().unwrap();
    state.apply_event(ClientEvent::ProjectFileLoaded {
        cwd,
        relative_path: PATH.to_owned(),
        contents: contents.to_owned(),
        truncated: false,
        read_only: false,
    });
}

/// A live session with `PATH` open and changed to "mine".
fn editing_a_file() -> Runtime<AppState> {
    let mut state = live();
    state.open_right_panel_files();
    state.open_workspace_file(PATH.to_owned());
    load_file(&mut state, "old\n");
    state.start_editing_file();
    state.file_editor.text = "mine\n".to_owned();
    mount(state)
}

fn save_of(state: &AppState, contents: &str) -> FileSave {
    FileSave {
        cwd: state.selected_file_cwd.clone().unwrap(),
        relative_path: PATH.to_owned(),
        contents: std::sync::Arc::from(contents),
        replaces: Some(state.file_edit.replaces.clone()),
    }
}

#[test]
fn a_file_stays_open_until_its_save_is_confirmed() {
    let mut rt = editing_a_file();
    let save = save_of(&rt.state, "mine\n");
    rt.click("file-save");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.file_editing && rt.state.file_edit.saving);
    assert_eq!(rt.state.selected_file_contents.as_ref(), "old\n", "not saved yet");
    assert!(shows_text(&rt, "Saving…"));

    rt.update(|s, _| {
        s.apply_event(ClientEvent::ProjectFileSaveFailed {
            save: save.clone(),
            failure: FileSaveFailure::Other("Disk full".to_owned()),
        })
    });
    rt.frame(2.0 / 60.0);
    assert!(rt.state.file_editing && !rt.state.file_edit.saving);
    assert_eq!(rt.state.file_editor.text, "mine\n");
    assert_eq!(rt.state.error_banner.as_deref(), Some("Disk full"));
    // That write may have landed, so the next one may replace either text.
    assert_eq!(
        rt.state.file_edit.replaces,
        [file_content_revision("old\n"), file_content_revision("mine\n")]
    );

    rt.click("file-save");
    rt.update(|s, _| {
        s.file_editor.text = "mine, and more\n".to_owned();
        s.apply_event(ClientEvent::ProjectFileSaved(save));
    });
    assert!(rt.state.file_editing, "text typed since the save is not saved");
    assert_eq!(rt.state.file_edit.replaces, [file_content_revision("mine\n")]);
    let save = save_of(&rt.state, "mine, and more\n");
    rt.update(|s, _| {
        s.save_editing_file();
        s.apply_event(ClientEvent::ProjectFileSaved(save));
    });
    assert!(!rt.state.file_editing);
    assert_eq!(rt.state.selected_file_contents.as_ref(), "mine, and more\n");
}

#[test]
fn a_file_that_changed_on_disk_asks_which_text_to_keep() {
    let conflict = || {
        let mut rt = editing_a_file();
        let save = save_of(&rt.state, "mine\n");
        rt.click("file-save");
        rt.update(|s, _| {
            s.apply_event(ClientEvent::ProjectFileSaveFailed {
                save,
                failure: FileSaveFailure::ChangedOnDisk,
            })
        });
        rt.frame(2.0 / 60.0);
        assert!(rt.find("file-changed-on-disk").is_some());
        assert_eq!(rt.state.file_editor.text, "mine\n");
        rt
    };
    let mut rt = conflict();
    rt.click("file-overwrite");
    rt.frame(3.0 / 60.0);
    assert!(rt.state.file_edit.saving);
    assert!(rt.find("file-changed-on-disk").is_none());

    let mut rt = conflict();
    rt.click("file-use-disk");
    rt.frame(3.0 / 60.0);
    assert!(!rt.state.file_editing);
    assert!(rt.find("file-changed-on-disk").is_none());
}

#[test]
fn an_unsaved_file_edit_waits_until_the_file_is_opened_again() {
    let mut rt = editing_a_file();
    let open = |s: &mut AppState, contents: &str| {
        s.open_workspace_file("README.md".to_owned());
        assert!(!s.file_editing);
        s.open_workspace_file(PATH.to_owned());
        load_file(s, contents);
    };
    rt.update(|s, _| open(s, "old\n"));
    assert!(rt.state.file_editing && rt.state.file_dirty);
    assert_eq!(rt.state.file_editor.text, "mine\n");
    assert!(!rt.state.file_edit.changed_on_disk);

    rt.update(|s, _| open(s, "an agent's\n"));
    assert_eq!(rt.state.file_editor.text, "mine\n");
    assert!(rt.state.file_edit.changed_on_disk, "it asks before a save is even tried");

    rt.update(|s, _| open(s, "mine\n"));
    assert!(!rt.state.file_editing, "nothing is left to save");
    assert!(rt.state.unsaved_files.is_empty());

    // A failure for a file that is not open says which one.
    rt.update(|s, _| {
        s.start_editing_file();
        s.file_editor.text = "again\n".to_owned();
        let save = save_of(s, "again\n");
        s.save_editing_file();
        s.open_workspace_file("README.md".to_owned());
        s.apply_event(ClientEvent::ProjectFileSaveFailed {
            save,
            failure: FileSaveFailure::ChangedOnDisk,
        });
    });
    assert!(rt.state.error_banner.as_deref().unwrap().starts_with(PATH));
    assert_eq!(rt.state.unsaved_files.values().next().unwrap().text, "again\n");
}

#[test]
fn a_second_load_of_the_open_file_keeps_the_edit() {
    let mut rt = editing_a_file();
    rt.update(|s, _| load_file(s, "old\n"));
    assert!(rt.state.file_editing && rt.state.file_dirty);
    assert_eq!(rt.state.file_editor.text, "mine\n");
    assert!(!rt.state.file_edit.changed_on_disk);

    rt.update(|s, _| load_file(s, "an agent's\n"));
    assert_eq!(rt.state.file_editor.text, "mine\n");
    assert!(rt.state.file_edit.changed_on_disk);
}

fn citation() -> crate::protocol::AssistantCitation {
    crate::protocol::AssistantCitation {
        environment_id: "env".into(),
        thread_id: THREAD.into(),
        message_id: "m1".into(),
        text: "excerpt".into(),
        start: 0,
        end: 7,
        prefix: String::new(),
        suffix: String::new(),
        comment: None,
    }
}

#[test]
fn stashes_swap_the_entire_draft_and_follow_uploads() {
    let mut state = live();
    write(&mut state, "A **draft**");
    state.composer_attachments.push(attachment("log", ComposerAttachmentStatus::Uploading));
    state.composer_citations.push(citation());
    state.composer_context_threads.push(("env".into(), OTHER.into(), "Review".into()));
    state.composer_fanout_models.push(ModelSelection::new("codex", "gpt-5.4"));
    state.select_thread(OTHER.into());
    state.select_thread(THREAD.into());
    assert!(state.stash_current_composer_draft());
    assert!(state.composer_is_empty());
    assert!(!state.composer_citation_drafts.contains_key(THREAD));
    let id = state.composer_stashes[0].id.clone();
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id: "log".into(),
        attachment_id: "uploaded".into(),
    });
    state.composer_attachments.push(attachment("second", ComposerAttachmentStatus::Uploading));
    assert!(state.restore_composer_stash(&id));
    assert_eq!(to_markdown(&state.composer), "A **draft**");
    assert_eq!(attachment_ids(&state.composer_attachments), ["uploaded"]);
    assert_eq!(state.composer_citations, [citation()]);
    assert_eq!(state.composer_context_threads[0].1, OTHER);
    assert_eq!(state.composer_fanout_models.len(), 1);
    let id = state.composer_stashes[0].id.clone();
    assert!(state.restore_composer_stash(&id));
    assert_eq!(state.composer_attachments[0].local_id, "second");
    assert!(state.composer_citations.is_empty());
    assert!(state.composer_context_threads.is_empty());
    assert!(state.composer_fanout_models.is_empty());
    assert!(state.composer.text.is_empty());
}

#[test]
fn deleting_an_unsent_draft_asks_about_text_uploads_citations_and_queued_messages() {
    let mut state = live();
    state.draft_threads.insert(THREAD.into());
    state.timelines.remove(THREAD);
    let ask = |s: &mut AppState| {
        let target = DeleteTarget::Thread(THREAD.into());
        s.ask_delete(target.clone(), &mut rune::Tx::default());
        assert_eq!(s.pending_delete, Some(target));
        s.cancel_delete();
        assert!(s.thread_by_id(THREAD).is_some());
    };
    write(&mut state, "Draft");
    ask(&mut state);
    state.select_thread(OTHER.into());
    ask(&mut state);
    state.select_thread(THREAD.into());
    write(&mut state, "");
    state.composer_attachments.push(attachment("log", ComposerAttachmentStatus::Uploading));
    ask(&mut state);
    state.composer_attachments.clear();
    state.composer_citations.push(citation());
    ask(&mut state);
    state.composer_citations.clear();
    queue(&mut state, "Next step");
    ask(&mut state);
    let mut tx = rune::Tx::default();
    state.ask_delete(DeleteTarget::Thread(THREAD.into()), &mut tx);
    state.confirm_delete(&mut tx);
    assert!(!state.queued_runs.contains_key(THREAD));
    assert!(state.thread_by_id(THREAD).is_none());
}

#[test]
fn closing_a_popout_preserves_its_own_draft_without_overwriting_the_main_composer() {
    let mut state = live();
    write(&mut state, "Main draft");
    *state.popout_composer_mut(THREAD) = rune::TextEdit::new("Popout draft");
    state.popout_composer_mut(THREAD).focused = true;
    let mut rt = runtime(state);
    rt.set_window_key(Some(&crate::ui::popout::popout_window_key(THREAD)));
    rt.update(|s, tx| s.handle_popout_closed(tx));
    assert!(!rt.state.popout_composers[THREAD].focused);
    assert_eq!(&*rt.state.popout_composers[THREAD].text, "Popout draft");
    assert_eq!(to_markdown(&rt.state.composer), "Main draft");
}

#[test]
fn disconnect_prompts_for_each_kind_of_unsaved_work() {
    let cases: [fn(&mut AppState); 9] = [
        |s| write(s, "draft"),
        |s| {
            write(s, "draft");
            s.select_thread(OTHER.into());
        },
        |s| *s.side_chat_composer_mut("side") = crate::composer_md::new_edit("reply"),
        |s| s.composer_attachments.push(attachment("log", ComposerAttachmentStatus::Uploading)),
        |s| s.composer_citations.push(citation()),
        |s| s.pr_reply = rune::TextEdit::new("reply"),
        |s| {
            s.pr_reply_drafts.insert(("pr".into(), "id".into()), rune::TextEdit::new("reply"));
        },
        |s| {
            write(s, "draft");
            assert!(s.stash_current_composer_draft());
        },
        |s| *s.popout_composer_mut(OTHER) = rune::TextEdit::new("reply"),
    ];
    for (i, prepare) in cases.into_iter().enumerate() {
        let mut state = live();
        prepare(&mut state);
        state.run_palette_action(PaletteAction::Disconnect);
        assert!(state.connection.is_live(), "case {i}");
        assert!(state.disconnect_prompt().is_some());
        state.confirm_disconnect();
        assert!(!state.connection.is_live());
        assert!(state.composer_is_empty());
        assert!(state.popout_composers.is_empty());
        assert!(state.composer_stashes.is_empty());
        assert!(state.pr_reply_drafts.is_empty());
    }
    let mut state = live();
    state.disconnect_from_server();
    assert!(matches!(state.connection, ConnectionState::Disconnected));
}

#[test]
fn disconnect_and_switch_default_to_cancel_and_same_server_reconnect_skips_the_prompt() {
    let mut rt = editing_a_file();
    rt.on_key = Some(handle_key);
    rt.update(|s, _| {
        s.connect_tab = ConnectModalTab::Direct;
        s.open_modal(ActiveModal::Connect);
    });
    let settle = |rt: &mut Runtime<AppState>| {
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
    };
    settle(&mut rt);
    rt.click("connect-disconnect");
    settle(&mut rt);
    assert!(rt.state.has_blocking_modal());
    assert!(shows_text(&rt, "Discard & disconnect"));
    assert!(rt.state.disconnect_prompt().unwrap().1.contains("1 unsaved file"));
    rt.key(KeyEvent::from(Key::Enter));
    settle(&mut rt);
    assert!(rt.state.disconnect_prompt().is_none());
    assert!(rt.state.connection.is_live());
    assert_eq!(rt.state.unsaved_file_count(), 1);
    rt.update(|s, _| {
        s.server_url = rune::TextEdit::new("https://next.example");
        s.connect_to_server();
    });
    settle(&mut rt);
    assert!(shows_text(&rt, "Discard & switch"));
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(rt.state.disconnect_prompt().is_none());
    assert_eq!(rt.state.unsaved_file_count(), 1);
    rt.update(|s, _| s.connect_to_server());
    settle(&mut rt);
    rt.click("confirm-disconnect-btn");
    settle(&mut rt);
    assert!(rt.state.is_connecting());
    assert_eq!(rt.state.connect_request.as_ref().unwrap().destination(), "https://next.example");

    let mut state = live();
    write(&mut state, "keep");
    state.server_url = rune::TextEdit::new("http://127.0.0.1:3773/");
    state.connect_to_server();
    assert!(state.is_connecting());
    assert!(state.disconnect_prompt().is_none());
    assert_eq!(to_markdown(&state.composer), "keep");
}

#[test]
fn citation_dictation_keeps_its_destination_until_final_and_ignores_obsolete_sessions() {
    use crate::speech::SpeechEvent;
    let mut state = live();
    let mut tx = rune::Tx::default();
    write(&mut state, "main");
    state.composer_citations.push(citation());
    assert!(state.open_citation_editor_for_chip(0, [0.0; 4], &mut tx));
    state.begin_dictation(1);
    state.speech.push_test_event(SpeechEvent::Partial("one".into()));
    state.poll_speech();
    state.toggle_speech_dictation();
    assert!(state.dictating_citation());
    state.speech.push_test_event(SpeechEvent::Final("one two".into()));
    state.poll_speech();
    assert_eq!(&*state.citation_comment_input.text, "one two");
    assert_eq!(to_markdown(&state.composer), "main");
    state.begin_dictation(2);
    state.toggle_speech_dictation();
    assert!(state.save_citation_editor(&mut tx));
    assert_eq!(state.composer_citations[0].comment.as_deref(), Some("one two"));
    state.speech.push_session_event(2, SpeechEvent::Final("late".into()));
    state.poll_speech();
    assert!(state.open_citation_editor_for_chip(0, [0.0; 4], &mut tx));
    state.begin_dictation(3);
    state.cancel_citation_editor(&mut tx);
    state.begin_dictation(4);
    state.speech.push_session_event(3, SpeechEvent::Partial("lost".into()));
    state.speech.push_session_event(3, SpeechEvent::Stopped);
    state.speech.push_session_event(4, SpeechEvent::Final("new".into()));
    state.poll_speech();
    assert_eq!(to_markdown(&state.composer), "main new");
}

#[test]
fn annotation_retries_failed_bakes_and_accepts_only_the_replacement_upload() {
    let mut state = live();
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    let png = rune_codecs::png::encode_rgba8(8, 8, &[255; 256]).unwrap();
    state.attach_pasted_png(&png);
    let original = state.composer_attachments[0].local_id.clone();
    assert!(!state.open_image_annotation(&original));
    let mut rt = runtime(state);
    assert!(rt.find(&format!("att-annotate/{original}")).is_none());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::AttachmentUploadReady {
            local_id: original.clone(),
            attachment_id: "source".into(),
        })
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&format!("att-annotate/{original}")).is_some());
    let state = &mut rt.state;
    assert!(state.open_image_annotation(&original));
    let session = state.annotating_image.as_mut().unwrap();
    session.strokes.push(crate::ui::annotate::AnnotationStroke {
        tool: crate::ui::annotate::AnnotationTool::Pen,
        rgba: [0, 0, 0, 255],
        width_norm: 0.1,
        points: vec![[0.0, 0.0], [0.9, 0.9]],
    });
    // An invalid pixel count fails encoding, after the stroke was painted.
    session.base_rgba.push(0);
    assert!(!state.save_image_annotation());
    let session = state.annotating_image.as_mut().unwrap();
    assert_eq!(session.strokes.len(), 1);
    session.base_rgba.pop();
    state.clear_error_banner();
    assert!(state.save_image_annotation());
    let replacement = state.composer_attachments[0].local_id.clone();
    assert_ne!(original, replacement);
    assert!(
        sent.try_iter().any(|cmd| matches!(cmd, crate::client::ClientCommand::UploadAttachment {
        local_id, .. } if local_id == replacement))
    );
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id: original.clone(),
        attachment_id: "late".into(),
    });
    state.apply_event(ClientEvent::AttachmentUploadFailed {
        local_id: original,
        error: "late".into(),
    });
    assert!(state.error_banner.is_none());
    assert!(!state.attachment_previews.contains_key("late"));
    assert!(state.has_uploading_attachments());
    assert_ne!(state.notice_banner.as_deref(), Some("Saved annotated screenshot"));
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id: replacement,
        attachment_id: "edited".into(),
    });
    assert_eq!(state.notice_banner.as_deref(), Some("Saved annotated screenshot"));
    assert_eq!(attachment_ids(&state.composer_attachments), ["edited"]);
}

#[test]
fn environment_identity_distinguishes_a_reconnect_from_a_switch_at_the_same_address() {
    let mut state = live();
    write(&mut state, "keep until connected");
    let url = "http://127.0.0.1:3773";
    let connected = |id: &str| ClientEvent::Connected {
        base_url: url.into(),
        descriptor: Box::new(EnvironmentDescriptor {
            environment_id: id.into(),
            ..Default::default()
        }),
        bearer_token: String::new(),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    };
    let current = state.environment.environment_id.clone();
    state.apply_event(connected(&current));
    assert_eq!(to_markdown(&state.composer), "keep until connected");
    state.connect_saved_environment(SavedEnvironment {
        id: "new-env".into(),
        label: "New".into(),
        base_url: url.into(),
        bearer_token: String::new(),
        managed_local: false,
        paired_over_https: false,
    });
    assert!(state.disconnect_prompt().unwrap().0);
    assert!(!state.is_connecting());
    state.confirm_disconnect();
    assert!(state.is_connecting());
    assert_eq!(to_markdown(&state.composer), "keep until connected");
    state.apply_event(connected("new-env"));
    assert!(state.composer_is_empty());
}

#[test]
fn attachment_upload_waits_while_reconnecting_and_failed_chips_show_reason_and_retry() {
    let mut state = live();
    let (bridge, sent) = ServerBridge::recording();
    state.bridge = Some(bridge);
    let png = rune_codecs::png::encode_rgba8(8, 8, &[255; 256]).unwrap();

    // 1. Pasting while the WebSocket is temporarily reconnecting queues the attachment as Waiting
    //    instead of failing immediately against a closed socket, and uploads automatically on WsStatus(true).
    state.apply_event(ClientEvent::WsStatus(false));
    state.attach_pasted_png(&png);
    let img_id = state.composer_attachments[0].local_id.clone();
    assert_eq!(state.composer_attachments[0].status, ComposerAttachmentStatus::Waiting);
    assert!(sent.try_iter().next().is_none(), "must not dispatch upload while ws_live == false");
    assert!(!state.can_send_composer());

    state.apply_event(ClientEvent::WsStatus(true));
    assert_eq!(state.composer_attachments[0].status, ComposerAttachmentStatus::Uploading);
    let uploaded_on_reconnect = sent.try_iter().any(|cmd| {
        matches!(cmd, crate::client::ClientCommand::UploadAttachment { local_id, .. } if local_id == img_id)
    });
    assert!(uploaded_on_reconnect, "WsStatus(true) must start queued Waiting uploads");

    // 2. When an upload fails, sending is blocked (never silently dropping the attachment),
    //    the chip exposes a Retry button whose hover tooltip shows the exact failure reason,
    //    and clicking Retry re-uploads and recovers cleanly.
    write(&mut state, "check this screenshot");
    state.apply_event(ClientEvent::AttachmentUploadFailed {
        local_id: img_id.clone(),
        error: "Network error: Connection reset by peer".into(),
    });
    assert!(!state.can_send_composer(), "failed attachment must block send");
    assert!(!state.submit_composer(), "submit must refuse to drop a failed attachment");
    assert!(
        state
            .error_banner
            .as_deref()
            .is_some_and(|e| e.contains("Connection reset by peer")),
        "submit must surface the failure reason: {:?}",
        state.error_banner
    );

    let mut rt = runtime(state);
    let retry_key = format!("att-retry/{img_id}");
    let (rx, ry) = rt.find(&retry_key).expect("failed thumbnail must render clickable Retry bar");
    rt.pointer_move(rx, ry);
    rt.frame(0.2);
    rt.frame(0.2);
    let tip = rt
        .state
        .active_tooltip
        .as_ref()
        .expect("hovering Retry bar must show failure reason tooltip");
    assert_eq!(tip.anchor_key, retry_key);
    assert!(
        tip.action.contains("Connection reset by peer"),
        "tooltip must include failure reason: {}",
        tip.action
    );

    rt.click(&retry_key);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.composer_attachments[0].status, ComposerAttachmentStatus::Uploading);
    assert!(rt.state.active_tooltip.is_none(), "clicking Retry must clear failure tooltip");
    assert!(
        sent.try_iter().any(|cmd| {
            matches!(cmd, crate::client::ClientCommand::UploadAttachment { local_id, .. } if local_id == img_id)
        }),
        "clicking Retry must dispatch UploadAttachment"
    );

    rt.update(|s, _| {
        s.apply_event(ClientEvent::AttachmentUploadReady {
            local_id: img_id.clone(),
            attachment_id: "srv-img-1".into(),
        });
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&retry_key).is_none());
    assert!(rt.state.can_send_composer());

    // 3. Reconnecting retries retryable failed uploads (including Master composer) and leaves
    //    permanent client rejections (HTTP 413) alone.
    let state = &mut rt.state;
    state.attach_pasted_png_to_master(&png);
    let master_id = state.master.attachments[0].local_id.clone();
    let _ = sent.try_iter().count();
    state.apply_event(ClientEvent::AttachmentUploadFailed {
        local_id: master_id.clone(),
        error: "The connection dropped before the attachment upload could start.".into(),
    });
    assert!(!state.can_send_master());

    let tmp_file = std::env::temp_dir().join(format!("r3-upload-retry-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&tmp_file, b"hello attachment").unwrap();
    state.attach_files_from_paths(std::slice::from_ref(&tmp_file));
    let _ = std::fs::remove_file(&tmp_file);
    let file_id = state.composer_attachments.last().unwrap().local_id.clone();
    let _ = sent.try_iter().count();
    state.apply_event(ClientEvent::AttachmentUploadFailed {
        local_id: file_id.clone(),
        error: "HTTP 413: Payload Too Large".into(),
    });

    state.apply_event(ClientEvent::WsStatus(false));
    state.apply_event(ClientEvent::WsStatus(true));
    let retried: Vec<String> = sent
        .try_iter()
        .filter_map(|cmd| match cmd {
            crate::client::ClientCommand::UploadAttachment { local_id, .. } => Some(local_id),
            _ => None,
        })
        .collect();
    assert!(retried.contains(&master_id), "transient Master upload failure must auto-retry on reconnect");
    assert!(!retried.contains(&file_id), "permanent HTTP 413 failure must not auto-retry on reconnect");

    // Manual retry of the non-image file still has raw_bytes in memory and frees them once Ready.
    assert!(state.retry_attachment_upload(&file_id));
    assert!(state.composer_attachments.iter().any(|a| a.local_id == file_id && a.raw_bytes.is_some()));
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id: file_id.clone(),
        attachment_id: "srv-file-1".into(),
    });
    assert!(
        state
            .composer_attachments
            .iter()
            .any(|a| a.local_id == file_id && a.raw_bytes.is_none()),
        "non-image raw_bytes must be released once uploaded"
    );
}

#![forbid(unsafe_code)]

//! The message box keeps to its own thread, and the timeline shows where the reader is.

use std::sync::mpsc::Receiver;

use super::harness::{
    self, assistant_msg, forget, key_ev, rect_of, settle_frames, shows_text, user_msg, write,
};
use super::*;
use crate::client::ClientCommand;
use crate::composer_md::to_markdown;
use crate::protocol::{ProjectEntry, ServerProviderSlashCommand};
use crate::speech::SpeechEvent;

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";

fn live() -> (AppState, Receiver<ClientCommand>) {
    let (mut state, sent) = harness::live();
    state.select_thread(B.to_owned());
    state.select_thread(A.to_owned());
    forget(&sent);
    (state, sent)
}

fn runtime(state: AppState) -> Runtime<AppState> {
    let mut rt = harness::runtime(state);
    settle_frames(&mut rt, 70);
    rt
}

fn settle(rt: &mut Runtime<AppState>) {
    settle_frames(rt, 90);
}

fn click(rt: &mut Runtime<AppState>, key: &str) {
    harness::click(rt, key);
    settle_frames(rt, 70);
}

fn labels(state: &AppState) -> Vec<String> {
    let (_, items) = state.composer_menu_items().expect("a menu");
    items.into_iter().map(|i| i.label).collect()
}

/// Picks the menu row with this id.
fn pick(state: &mut AppState, id: &str) {
    let (_, items) = state.composer_menu_items().expect("a menu");
    let idx = items.iter().position(|i| i.id == id).unwrap_or_else(|| panic!("{id} is listed"));
    assert!(state.composer_menu_accept(idx));
}

fn file(path: &str) -> ProjectEntry {
    ProjectEntry { path: path.to_owned(), kind: crate::protocol::ProjectEntryKind::File, ignored: None }
}

/// The texts sent to the server as messages, with how each one was sent.
fn messages(sent: &Receiver<ClientCommand>) -> Vec<String> {
    sent.try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::SendMessage { draft, .. } => Some(draft.text),
            _ => None,
        })
        .collect()
}

// Mentions

#[test]
fn a_mention_finds_files_far_down_the_list() {
    let (mut state, sent) = live();
    let cwd = state.active_workspace_cwd().unwrap();
    let asked = |sent: &Receiver<ClientCommand>| {
        sent.try_iter()
            .filter(|cmd| {
                matches!(cmd, ClientCommand::ListProjectEntries { directory_path: None, .. })
            })
            .count()
    };
    state.file_entries.clear();
    state.file_entries_cwd = None;
    state.composer_drafts.clear();
    let mut rt = runtime(state);
    rt.update(|_, tx| tx.focus("composer-input", false));
    settle(&mut rt);
    forget(&sent);
    for ch in ["@", "n", "e"] {
        rt.key(KeyEvent::from(Key::Text(ch.to_owned())));
        settle(&mut rt);
    }
    assert_eq!(asked(&sent), 1, "typing @ asks for the files once");
    assert!(shows_text(&rt, "Loading files…"));

    let mut state = std::mem::replace(&mut rt.state, AppState::new(false));
    let mut entries: Vec<ProjectEntry> =
        (0..200).map(|i| file(&format!("nested/generated/file_{i}.txt"))).collect();
    entries.push(file("deep/down/Needle.rs"));
    state.apply_event(ClientEvent::ProjectEntriesLoaded {
        cwd,
        directory_path: None,
        entries: entries.clone(),
    });
    write(&mut state, "See @needle");
    assert_eq!(labels(&state), ["@deep/down/Needle.rs"]);
    write(&mut state, "See @ne");
    assert_eq!(
        labels(&state)[..2],
        ["@deep/down/Needle.rs", "@nested/generated/file_0.txt"],
        "a file by that name comes before those in a folder by that name"
    );
    write(&mut state, "See @down/ne");
    assert_eq!(labels(&state), ["@deep/down/Needle.rs"]);

    // Another workspace has other files.
    let elsewhere = state.threads.iter_mut().find(|t| t.id == B).unwrap();
    elsewhere.worktree_path = Some("/work/b".into());
    state.select_thread(B.to_owned());
    write(&mut state, "See @needle");
    assert!(labels(&state).is_empty());
}

#[test]
fn picking_from_the_menu_leaves_the_rest_of_the_message_alone() {
    let (mut state, _sent) = live();
    state.file_entries = vec![file("src/lib.rs")];
    state.file_entries_cwd = state.active_workspace_cwd();
    let before = "**Bold** and [a link](https://example.com)\n\n- one\n- two @lib";
    write(&mut state, before);
    let trigger = state.detect_composer_trigger().unwrap();
    assert_eq!(trigger.query, "lib");
    pick(&mut state, "path/src/lib.rs");
    assert_eq!(
        to_markdown(&state.composer),
        "**Bold** and [a link](https://example.com)\n\n- one\n- two @src/lib.rs "
    );
    assert_eq!(state.composer.focus, state.composer.text.len());

    // A command at the start goes away by itself.
    write(&mut state, "/pla\n\n**Keep** this");
    state.composer.set_selection(4, 4);
    pick(&mut state, "builtin/plan");
    assert_eq!(to_markdown(&state.composer).trim(), "**Keep** this");
    assert_eq!(state.active_thread().unwrap().interaction_mode, "plan");
}

// Commands

fn offer(state: &mut AppState, name: &str) {
    let label = state.active_thread().unwrap().model_selection.provider_label().to_owned();
    let provider = state
        .providers
        .iter_mut()
        .find(|p| p.instance_id == label || p.driver == label)
        .expect("the thread's provider");
    provider
        .slash_commands
        .push(ServerProviderSlashCommand { name: name.to_owned(), ..Default::default() });
}

#[test]
fn a_command_the_agent_has_goes_to_the_agent() {
    let (mut state, sent) = live();
    write(&mut state, "/usage");
    assert!(!state.submit_composer(), "without one of the agent's, it is the app's");
    assert_eq!(state.active_tab, WorkspaceTab::Usage);
    assert_eq!(to_markdown(&state.composer), "");
    state.active_tab = WorkspaceTab::Chat;

    offer(&mut state, "usage");
    offer(&mut state, "clear");
    offer(&mut state, "btw");
    forget(&sent);
    for typed in ["/usage", "/clear", "/btw what is this?"] {
        write(&mut state, typed);
        assert!(state.submit_composer());
        assert_eq!(messages(&sent), [typed]);
    }
    assert_eq!(state.active_tab, WorkspaceTab::Chat);
    assert!(!state.is_fresh_session_armed());

    // The menu offers both, and the one picked is the one that runs.
    write(&mut state, "/clear");
    assert_eq!(labels(&state).iter().filter(|l| *l == "/clear").count(), 2);
    pick(&mut state, "builtin/clear");
    assert!(state.is_fresh_session_armed());
    state.disarm_fresh_session();
    write(&mut state, "/clear");
    pick(&mut state, "prov-cmd/clear");
    assert!(state.submit_composer());
    assert_eq!(messages(&sent), ["/clear"]);
    write(&mut state, "/bt");
    pick(&mut state, "builtin/btw");
    state.composer.insert("why?");
    assert!(!state.submit_composer());
    assert!(messages(&sent).is_empty());
    assert!(state.side_chat_fork_pending);
}

// Threads

#[test]
fn everything_in_the_message_box_stays_with_its_thread() {
    let (mut state, _sent) = live();
    write(&mut state, "For a");
    state.attach_pasted_png(&[1, 2, 3]);
    state.composer_context_threads = vec![("env".into(), "child".into(), "Review".into())];
    state.toggle_fanout_model(ModelSelection::new("codex", "gpt-5.4"));
    let models = state.composer_fanout_models.len();
    assert!(models > 0);

    state.select_thread(B.to_owned());
    assert!(state.composer.text.is_empty());
    assert!(state.composer_attachments.is_empty());
    assert!(state.composer_context_threads.is_empty());
    assert!(state.composer_fanout_models.is_empty());
    let local_id = state.composer_drafts[A].attachments[0].local_id.clone();
    state.apply_event(ClientEvent::AttachmentUploadReady {
        local_id,
        attachment_id: "att-1".to_owned(),
    });

    state.select_thread(A.to_owned());
    assert_eq!(to_markdown(&state.composer), "For a");
    assert!(state.has_ready_attachments(), "the upload finished meanwhile");
    assert_eq!(state.composer_context_threads.len(), 1);
    assert_eq!(state.composer_fanout_models.len(), models);

    state.disconnect_from_server();
    assert!(state.disconnect_prompt().is_some());
    state.confirm_disconnect();
    assert!(state.composer_attachments.is_empty(), "the next server does not have the file");
}

#[test]
fn a_recalled_prompt_does_not_replace_the_draft_of_a_thread_left() {
    let (mut state, _sent) = live();
    state.record_prompt_history("Sent before");
    write(&mut state, "My draft");
    state.composer.set_selection(0, 0);
    assert!(state.prompt_history_step(-1));
    assert_eq!(to_markdown(&state.composer), "Sent before");
    state.select_thread(B.to_owned());
    assert_eq!(state.prompt_history_cursor, None);
    state.select_thread(A.to_owned());
    assert_eq!(to_markdown(&state.composer), "My draft");
}

#[test]
fn compare_takes_four_models_and_sends_the_linked_threads() {
    let (mut state, sent) = live();
    for model in ["one", "two", "three", "four", "five"] {
        state.toggle_fanout_model(ModelSelection::new("codex", model));
    }
    assert_eq!(state.composer_fanout_models.len(), 4);
    assert!(!state.can_compare_more_models());
    write(&mut state, "Compare this");
    state.composer_context_threads = vec![("env".into(), "child".into(), "Review".into())];
    assert!(state.submit_composer());
    let launched: Vec<_> = sent
        .try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LaunchThread(launch) => Some(launch.context_threads.len()),
            _ => None,
        })
        .collect();
    assert_eq!(launched, [1, 1, 1, 1]);
    assert!(state.composer_context_threads.is_empty());
    assert!(state.in_flight_launches.values().all(|l| l.draft.context_threads.len() == 1));
    assert!(state.notice_banner_expires_at.is_some(), "the notice goes away");
}

#[test]
fn a_file_over_the_limit_is_not_read() {
    let (mut state, _sent) = live();
    let path = std::env::temp_dir().join(format!("r3-test-{}.bin", uuid::Uuid::new_v4()));
    let file = std::fs::File::create(&path).unwrap();
    // Sparse: the size is there without the bytes.
    file.set_len(64 * 1024 * 1024 * 1024).unwrap();
    state.attach_files_from_paths(std::slice::from_ref(&path));
    std::fs::remove_file(&path).unwrap();
    assert!(state.error_banner.as_deref().unwrap().contains("exceeds the"));
    assert!(state.composer_attachments.is_empty());
}

#[test]
fn the_model_picker_closes_the_stash_menu() {
    let (mut state, _sent) = live();
    write(&mut state, "Later");
    assert!(state.stash_current_composer_draft());
    assert!(state.notice_banner_expires_at.is_some());
    state.toggle_composer_stash_menu();
    state.toggle_model_picker();
    assert!(state.model_picker_open && !state.composer_stash_menu_open);
}

// Dictation

/// Starts dictation the way the microphone button does, without a microphone.
fn dictate(state: &mut AppState) {
    state.begin_dictation(1);
    hear(state, SpeechEvent::Started);
}

fn hear(state: &mut AppState, event: SpeechEvent) {
    state.speech.push_test_event(event);
    state.poll_speech();
}

fn hear_words(state: &mut AppState, words: &str) {
    hear(state, SpeechEvent::Partial(words.to_owned()));
}

#[test]
fn dictation_leaves_what_the_user_types_meanwhile() {
    let (mut state, _sent) = live();
    write(&mut state, "**Note:** the plan");
    dictate(&mut state);
    hear_words(&mut state, "add");
    hear_words(&mut state, "add unit tests");
    assert_eq!(to_markdown(&state.composer), "**Note:** the plan add unit tests");

    // Before the dictated words, and after them.
    state.composer.set_selection(0, 0);
    state.composer.insert("Hi. ");
    hear_words(&mut state, "add unit tests for");
    assert!(state.composer.text.ends_with("the plan add unit tests for"));
    assert_eq!(state.composer.focus, 4, "the caret stays where the user typed");
    let end = state.composer.text.len();
    state.composer.set_selection(end, end);
    state.composer.insert(" (please)");
    hear_words(&mut state, "add unit tests for the parser");
    assert!(state.composer.text.ends_with("add unit tests for the parser (please)"));

    // Words the user has changed are not dictated over.
    let at = state.composer.text.find("unit").unwrap();
    state.composer.set_selection(at, at + 4);
    state.composer.insert("some");
    hear(&mut state, SpeechEvent::Final("add unit tests for the parser today".to_owned()));
    assert!(state.composer.text.contains("add some tests for the parser (please) today"));
    assert!(!state.speech_listening);
}

#[test]
fn dictation_ends_when_the_message_goes() {
    let late = || SpeechEvent::Final("fix the parser now".to_owned());
    let start = || {
        let (mut state, sent) = live();
        write(&mut state, "");
        dictate(&mut state);
        hear_words(&mut state, "fix the parser");
        (state, sent)
    };

    let (mut state, sent) = start();
    assert!(state.submit_composer());
    assert_eq!(messages(&sent), ["fix the parser"]);
    assert!(!state.speech_listening);
    hear(&mut state, late());
    hear(&mut state, SpeechEvent::Stopped);
    assert_eq!(state.composer.text, "", "the message sent does not come back");

    let (mut state, _sent) = start();
    assert!(state.queue_composer_message());
    hear(&mut state, late());
    assert_eq!(state.composer.text, "");

    let (mut state, _sent) = start();
    assert!(state.stash_current_composer_draft());
    hear(&mut state, late());
    assert_eq!(state.composer.text, "");

    let (mut state, _sent) = start();
    state.select_thread(B.to_owned());
    write(&mut state, "Draft of b");
    assert!(!state.speech_listening);
    hear(&mut state, late());
    assert_eq!(to_markdown(&state.composer), "Draft of b");
    state.select_thread(A.to_owned());
    assert_eq!(to_markdown(&state.composer), "fix the parser");

    // The next dictation works, whatever the last one still had to say.
    dictate(&mut state);
    hear_words(&mut state, "as well");
    assert_eq!(to_markdown(&state.composer), "fix the parser as well");

    // Stopping it with its own button keeps the last words.
    state.toggle_speech_dictation();
    assert!(!state.speech_listening);
    hear(&mut state, SpeechEvent::Final("as well today".to_owned()));
    assert_eq!(to_markdown(&state.composer), "fix the parser as well today");
}

// Timeline

fn long_conversation(turns: usize) -> Vec<TimelineItem> {
    (0..turns)
        .flat_map(|i| {
            [
                user_msg(&format!("u-{i}"), &format!("Question {i}")),
                assistant_msg(&format!("a-{i}"), &format!("Answer {i}\n\n").repeat(12)),
            ]
        })
        .collect()
}

fn turn_at(rt: &Runtime<AppState>) -> usize {
    rt.state.minimap_position().current
}

#[test]
fn next_and_previous_go_one_turn_at_a_time() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(A.to_owned());
    state.timelines.insert(A.to_owned(), long_conversation(12));
    let mut rt = runtime(state);
    click(&mut rt, "minimap-tick/3");
    for expected in [4, 5, 6] {
        // As if the reader had stopped here for a while.
        rt.state.minimap_jumped_at = None;
        assert_eq!(turn_at(&rt), expected - 1);
        click(&mut rt, "minimap-next");
        assert_eq!(turn_at(&rt), expected);
    }
    for expected in [5, 4] {
        rt.state.minimap_jumped_at = None;
        click(&mut rt, "minimap-prev");
        assert_eq!(turn_at(&rt), expected);
    }

    // The last turns share the end of the conversation, where neither can reach the top.
    for _ in 0..12 {
        rt.state.minimap_jumped_at = None;
        if rt.state.minimap_position().has_next {
            let at = turn_at(&rt);
            click(&mut rt, "minimap-next");
            assert_eq!(turn_at(&rt), at + 1, "no turn is skipped, and none is a dead end");
        }
    }
    assert_eq!(turn_at(&rt), 11);
    for expected in [10, 9, 8] {
        rt.state.minimap_jumped_at = None;
        click(&mut rt, "minimap-prev");
        assert_eq!(turn_at(&rt), expected);
    }
}

#[test]
fn a_copied_mark_goes_away_after_a_while() {
    let mut state = AppState::new_with_fixtures();
    state.mark_message_copied("msg".to_owned());
    assert!(!state.poll_copied());
    assert_eq!(state.copied_message_id.as_deref(), Some("msg"));
    state.copied_expires_at = Some(Instant::now());
    assert!(state.poll_copied());
    assert_eq!(state.copied_message_id, None);
    state.mark_code_block_copied("block".to_owned());
    state.copied_expires_at = Some(Instant::now());
    assert!(state.poll_copied());
    assert_eq!(state.copied_code_block, None);
}

#[test]
fn one_escape_closes_find_and_it_reaches_what_comes_before_the_first_message() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(A.to_owned());
    let mut items = vec![assistant_msg("lead", "A needle in an earlier reply")];
    items.extend(long_conversation(8));
    state.timelines.insert(A.to_owned(), items);
    let mut rt = runtime(state);
    assert!(rt.find("item/lead").is_none(), "far above the end");
    rt.update(|s, tx| {
        s.open_thread_find();
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    for ch in "needle".chars() {
        rt.key(KeyEvent::from(Key::Text(ch.to_string())));
    }
    settle(&mut rt);
    assert_eq!(rt.state.thread_find_query.text, "needle");
    assert!(rt.find("item/lead").is_some());
    rt.key(KeyEvent::from(Key::Escape));
    settle(&mut rt);
    assert!(!rt.state.thread_find_open);
}

#[test]
fn a_run_in_progress_shows_even_before_its_message_has_loaded() {
    let mut state = AppState::new_with_fixtures();
    state.select_thread(A.to_owned());
    state.active_thread_mut().unwrap().status = "running".to_owned();
    state.timelines.insert(A.to_owned(), vec![assistant_msg("lead", "Still going")]);
    let mut rt = runtime(state);
    assert!(rt.find("timeline-orphan-lead").is_some());
    assert!(rt.find("active-work-block").is_some());
    rt.update(|s, _| s.active_thread_mut().unwrap().status = "idle".to_owned());
    settle(&mut rt);
    assert!(rt.find("active-work-block").is_none());
}

// Annotations

#[test]
fn a_mark_lands_where_it_is_drawn_on_a_wide_image() {
    let mut state = AppState::new_with_fixtures();
    let (w, h) = (400u32, 40u32);
    let png = rune_codecs::png::encode_rgba8(w, h, &vec![255; (w * h * 4) as usize]).unwrap();
    let preview = state.image_cache.load_scaled(png.clone(), 128.0, 1.0);
    state.composer_attachments = vec![ComposerAttachment {
        local_id: "wide".to_owned(),
        kind: "image".to_owned(),
        name: "wide.png".to_owned(),
        mime_type: "image/png".to_owned(),
        size_bytes: png.len() as u64,
        preview: Some(preview),
        raw_bytes: Some(std::sync::Arc::from(png)),
        status: ComposerAttachmentStatus::Ready("srv-wide".to_owned()),
    }];
    assert!(state.open_image_annotation("wide"));
    let mut rt = runtime(state);
    let (x, y, width, height) = rect_of(&rt, "annotate-canvas").unwrap();
    let (cx, cy) = (x + width * 0.5, y + height * 0.5);
    let strokes = |rt: &Runtime<AppState>| rt.state.annotating_image.as_ref().unwrap().strokes.clone();

    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt);
    assert!(strokes(&rt).is_empty(), "a click is no mark");

    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + width * 0.25, cy);
    rt.pointer_up(cx + width * 0.25, cy);
    settle(&mut rt);
    let drawn = strokes(&rt);
    assert_eq!(drawn.len(), 1);
    let (from, to) = (drawn[0].points[0], *drawn[0].points.last().unwrap());
    let near = |a: f32, b: f32| (a - b).abs() < 0.02;
    assert!(near(from[0], 0.5) && near(from[1], 0.5), "{from:?}");
    assert!(near(to[0], 0.75) && near(to[1], 0.5), "{to:?}");
}

#[test]
fn find_in_the_thread_needs_a_thread() {
    let (mut state, _sent) = live();
    let find = key_ev(Key::Command('f'), true, false, false);
    state.start_new_draft_thread();
    assert!(state.is_active_thread_draft_hero());
    let mut rt = runtime(state);
    rt.key(find.clone());
    settle(&mut rt);
    assert!(!rt.state.thread_find_open);
    rt.update(|s, _| s.select_thread(A.to_owned()));
    settle(&mut rt);
    rt.key(find);
    settle(&mut rt);
    assert!(rt.state.thread_find_open);
}

// Thread title generation

fn take_launches(sent: &Receiver<ClientCommand>) -> Vec<crate::client::LaunchThreadRequest> {
    sent.try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::LaunchThread(req) => Some(*req),
            _ => None,
        })
        .collect()
}

#[test]
fn draft_first_message_requests_server_title_generation_and_recovers_on_failure() {
    let (mut state, sent) = live();
    state.start_new_draft_thread();
    let draft_id = state.selected_thread.clone().expect("draft selected");
    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, "New thread");

    write(&mut state, "Investigate why\nnew thread titles stay truncated");
    assert!(state.submit_composer());

    let expected_seed = "Investigate why new thread titles stay truncated";
    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, expected_seed);
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(launches[0].generate_title, "untitled draft must ask the server to generate a title");
    assert!(!launches[0].reuse_existing_thread);
    assert_eq!(launches[0].title, expected_seed);

    // If launch fails, the draft restores `"New thread"` so retrying still requests generation.
    state.apply_event(ClientEvent::ThreadLaunchFailed {
        thread_id: Some(draft_id.clone()),
        error: "worktree setup failed".to_owned(),
    });
    assert!(state.draft_threads.contains(&draft_id));
    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, "New thread");

    write(&mut state, "Retry with a different prompt");
    assert!(state.submit_composer());
    let retried = take_launches(&sent);
    assert_eq!(retried.len(), 1);
    assert!(retried[0].generate_title, "retried draft must still request server title generation");
    assert_eq!(retried[0].title, "Retry with a different prompt");
}

#[test]
fn explicit_titles_skip_server_title_generation() {
    let (mut state, sent) = live();
    let project = state.projects[0].clone();
    let model = state.preferred_new_thread_model(&project);

    // 1. Draft created with an explicit title keeps it on first send.
    let draft_id = state
        .create_or_launch_thread(
            project.clone(),
            "Auth token refresh".to_owned(),
            model.clone(),
            "full-access".to_owned(),
            false,
            None,
            None,
            None,
            None,
        )
        .expect("draft created");
    forget(&sent);
    write(&mut state, "Check why refresh fails after sleep");
    assert!(state.submit_composer());
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(!launches[0].generate_title);
    assert_eq!(launches[0].title, "Auth token refresh");
    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, "Auth token refresh");

    // 2. Modal launch with explicit title + initial prompt preserves the explicit title.
    let _explicit_id = state
        .create_or_launch_thread(
            project.clone(),
            "Release checklist".to_owned(),
            model.clone(),
            "full-access".to_owned(),
            false,
            None,
            Some(super::super::customize::Words::User("Run all checks".to_owned())),
            None,
            None,
        )
        .expect("explicit launch");
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(!launches[0].generate_title);
    assert_eq!(launches[0].title, "Release checklist");

    // 3. Modal launch without explicit title requests generation with a single-line seed.
    let _untitled_id = state
        .create_or_launch_thread(
            project,
            String::new(),
            model,
            "full-access".to_owned(),
            false,
            None,
            Some(super::super::customize::Words::User("Fix\nmultiline prompt".to_owned())),
            None,
            None,
        )
        .expect("untitled launch");
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(launches[0].generate_title);
    assert_eq!(launches[0].title, "Fix multiline prompt");
}

#[test]
fn attachment_only_draft_uses_attachment_seed_and_requests_title_generation() {
    let (mut state, sent) = live();
    state.start_new_draft_thread();
    let draft_id = state.selected_thread.clone().expect("draft selected");
    state.composer_attachments = vec![ComposerAttachment {
        local_id: "shot-1".to_owned(),
        kind: "image".to_owned(),
        name: "screenshot.png".to_owned(),
        mime_type: "image/png".to_owned(),
        size_bytes: 128,
        preview: None,
        raw_bytes: None,
        status: ComposerAttachmentStatus::Ready("srv-shot-1".to_owned()),
    }];
    assert!(state.submit_composer());

    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, "Attached image");
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(launches[0].generate_title);
    assert_eq!(launches[0].title, "Attached image");
}

#[test]
fn forked_threads_send_title_seeds_for_server_generation() {
    let (mut state, sent) = live();

    // Fork with pending worktree launches via `LaunchThread` with `reuse_existing_thread`.
    state.apply_event(ClientEvent::ThreadForked {
        source_thread_id: A.to_owned(),
        target_thread_id: "fork-wt".to_owned(),
        select_after: true,
        for_pr: None,
        worktree_on_first_send: true,
        prefill: None,
    });
    forget(&sent);
    write(&mut state, "Try an alternate layout");
    assert!(state.submit_composer());
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(launches[0].reuse_existing_thread);
    assert!(launches[0].generate_title);
    assert_eq!(launches[0].title, "Try an alternate layout");

    // Plain fork sends via `SendMessage` with `title_seed`.
    state.apply_event(ClientEvent::ThreadForked {
        source_thread_id: A.to_owned(),
        target_thread_id: "fork-plain".to_owned(),
        select_after: true,
        for_pr: None,
        worktree_on_first_send: false,
        prefill: None,
    });
    forget(&sent);
    write(&mut state, "Explore caching options");
    assert!(state.submit_composer());
    let seeds: Vec<Option<String>> = sent
        .try_iter()
        .filter_map(|cmd| match cmd {
            ClientCommand::SendMessage { title_seed, .. } => Some(title_seed),
            _ => None,
        })
        .collect();
    assert_eq!(seeds, vec![Some("Explore caching options".to_owned())]);
}

#[test]
fn long_prompt_seed_truncates_on_word_boundary_without_trailing_space() {
    let (mut state, sent) = live();
    state.start_new_draft_thread();
    let draft_id = state.selected_thread.clone().expect("draft selected");

    write(
        &mut state,
        "how to speed up CI? it is so slow? or, it is just spending time waiting?",
    );
    assert!(state.submit_composer());

    let expected = "how to speed up CI? it is so slow? or, it is just spending…";
    assert_eq!(state.thread_by_id(&draft_id).unwrap().title, expected);
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(launches[0].generate_title);
    assert_eq!(launches[0].title, expected);
    assert!(!launches[0].title.ends_with(char::is_whitespace));
}

#[test]
fn multi_model_fanout_requests_server_title_generation() {
    let (mut state, sent) = live();
    state.toggle_fanout_model(ModelSelection::new("claude-code", "claude-sonnet-4-6"));
    state.toggle_fanout_model(ModelSelection::new("codex", "gpt-5.4"));
    write(
        &mut state,
        "how to speed up CI? it is so slow? or, it is just spending time waiting?",
    );
    assert!(state.submit_composer());

    let expected = "how to speed up CI? it is so slow? or, it is just spending…";
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 2);
    for launch in launches {
        assert!(launch.generate_title, "fanout threads must request server title generation");
        assert_eq!(launch.title, expected);
    }
}

#[test]
fn popout_send_on_local_draft_launches_thread_with_title_generation() {
    let (mut state, sent) = live();
    state.start_new_draft_thread();
    let draft_id = state.selected_thread.clone().expect("draft selected");
    forget(&sent);

    *state.popout_composer_mut(&draft_id) =
        crate::composer_md::new_edit("Launch this draft from a popout window");
    state.send_popout_message(&draft_id);

    assert!(!state.draft_threads.contains(&draft_id));
    assert_eq!(
        state.thread_by_id(&draft_id).unwrap().title,
        "Launch this draft from a popout window"
    );
    let launches = take_launches(&sent);
    assert_eq!(launches.len(), 1);
    assert!(!launches[0].reuse_existing_thread);
    assert!(launches[0].generate_title);
    assert_eq!(launches[0].title, "Launch this draft from a popout window");
    assert_eq!(launches[0].thread_id.as_deref(), Some(draft_id.as_str()));
}

#[test]
fn regenerate_thread_title_tracks_progress_outcomes_and_memo_updates() {
    let (mut state, sent) = live();
    state.select_thread(A.to_owned());

    // Draft threads cannot regenerate titles.
    state.start_new_draft_thread();
    let draft_id = state.selected_thread.clone().expect("draft");
    forget(&sent);
    assert!(!state.can_regenerate_thread_title(state.thread_by_id(&draft_id).unwrap()));
    state.regenerate_thread_title(&draft_id);
    assert!(sent.try_iter().next().is_none());

    // Switch back to live thread A and trigger regeneration.
    state.select_thread(A.to_owned());
    forget(&sent);
    assert!(
        state
            .palette_items()
            .iter()
            .any(|item| matches!(item.action, PaletteAction::RegenerateThreadTitle))
    );
    state.regenerate_thread_title(A);

    let req_1 = sent
        .try_iter()
        .find_map(|cmd| match cmd {
            ClientCommand::RegenerateThreadTitle {
                command_id,
                thread_id,
            } => Some((command_id, thread_id)),
            _ => None,
        })
        .expect("RegenerateThreadTitle dispatched");
    assert_eq!(req_1.1, A);
    assert!(state.thread_by_id(A).unwrap().is_regenerating_title());
    assert!(!state.can_regenerate_thread_title(state.thread_by_id(A).unwrap()));
    assert!(
        !state
            .palette_items()
            .iter()
            .any(|item| matches!(item.action, PaletteAction::RegenerateThreadTitle))
    );

    // Duplicate call while regenerating is a no-op.
    state.regenerate_thread_title(A);
    assert!(sent.try_iter().next().is_none());

    // Server finishes with a renamed title.
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: A.to_owned(),
        patch: serde_json::json!({
            "title": "Speed up macOS CI",
            "titleRegeneration": null,
            "lastTitleRegeneration": {
                "requestId": req_1.0,
                "status": "renamed",
                "completedAt": "2026-12-25T06:30:00Z"
            }
        }),
    });
    assert_eq!(state.thread_by_id(A).unwrap().title, "Speed up macOS CI");
    assert!(!state.thread_by_id(A).unwrap().is_regenerating_title());
    assert!(state.error_banner.is_none());

    // Second regeneration returning `unchanged` shows an informational notice.
    state.regenerate_thread_title(A);
    let req_2 = sent
        .try_iter()
        .find_map(|cmd| match cmd {
            ClientCommand::RegenerateThreadTitle { command_id, .. } => Some(command_id),
            _ => None,
        })
        .expect("second RegenerateThreadTitle");
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: A.to_owned(),
        patch: serde_json::json!({
            "titleRegeneration": null,
            "lastTitleRegeneration": {
                "requestId": req_2,
                "status": "unchanged",
                "completedAt": "2026-12-25T06:31:00Z"
            }
        }),
    });
    assert!(
        state
            .notice_banner
            .as_deref()
            .is_some_and(|n| n.contains("Title kept"))
    );

    // Third regeneration returning `failed` surfaces the server error message.
    state.regenerate_thread_title(A);
    let req_3 = sent
        .try_iter()
        .find_map(|cmd| match cmd {
            ClientCommand::RegenerateThreadTitle { command_id, .. } => Some(command_id),
            _ => None,
        })
        .expect("third RegenerateThreadTitle");
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: A.to_owned(),
        patch: serde_json::json!({
            "titleRegeneration": null,
            "lastTitleRegeneration": {
                "requestId": req_3,
                "status": "failed",
                "message": "Title generator timed out",
                "completedAt": "2026-12-25T06:32:00Z"
            }
        }),
    });
    assert_eq!(state.error_banner.as_deref(), Some("Title generator timed out"));

    // Transport/RPC rejection clears optimistic regenerating state.
    state.regenerate_thread_title(A);
    let req_4 = sent
        .try_iter()
        .find_map(|cmd| match cmd {
            ClientCommand::RegenerateThreadTitle { command_id, .. } => Some(command_id),
            _ => None,
        })
        .expect("fourth RegenerateThreadTitle");
    assert!(state.thread_by_id(A).unwrap().is_regenerating_title());
    state.apply_event(ClientEvent::ThreadTitleRegenerationFailed {
        thread_id: A.to_owned(),
        command_id: req_4,
        error: "Server rejected command".to_owned(),
    });
    assert!(!state.thread_by_id(A).unwrap().is_regenerating_title());
    assert_eq!(state.error_banner.as_deref(), Some("Server rejected command"));

    // Verify rendering transitions cleanly under RUNE_VERIFY_MEMO=1 (sidebar + toolbar + inspector).
    let mut rt = runtime(state);
    rt.update(|s, _| {
        s.open_right_panel_details();
    });
    settle(&mut rt);
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: A.to_owned(),
            patch: serde_json::json!({
                "titleRegeneration": {
                    "requestId": "req-live",
                    "startedAt": "2026-12-25T06:33:00Z"
                }
            }),
        });
    });
    settle(&mut rt);
    assert!(rt.state.thread_by_id(A).unwrap().is_regenerating_title());
    rt.update(|s, _| {
        s.apply_event(ClientEvent::ThreadPatched {
            thread_id: A.to_owned(),
            patch: serde_json::json!({
                "title": "CI caching and build speed",
                "titleRegeneration": null
            }),
        });
    });
    settle(&mut rt);
    assert!(!rt.state.thread_by_id(A).unwrap().is_regenerating_title());
}

#[test]
fn lazy_diffs_and_media_hold_scroll_steady_while_scrolling_and_paused() {
    use rune::{GesturePhase, WheelEvent};

    // 1. Lazy FileChange diffs above viewport in the same turn stay rock-solid across
    //    trackpad pan, trackpad momentum, notched mouse wheel, and paused rest.
    let make_fc_thread = || -> Vec<TimelineItem> {
        let mut items = Vec::new();
        for i in 0..6 {
            items.push(user_msg(&format!("u-{i}"), &format!("Turn {i}")));
            items.push(assistant_msg(&format!("a-{i}"), &"Short reply.\n\n".repeat(4)));
        }
        items.push(user_msg("u-fc", "Apply refactors across 3 files and explain"));
        for k in 0..3 {
            items.push(TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
                id: format!("fc-{k}"),
                file_name: format!("src/mod_{k}.rs"),
                additions: 24,
                deletions: 6,
                diff_str: None,
                old_str: None,
                new_str: None,
                diff_from: Some(A.to_owned()),
                started_at: None,
                updated_at: None,
            })));
        }
        items.push(assistant_msg(
            "a-fc",
            &"Detailed post-edit explanation paragraph that the reader is viewing.\n\n".repeat(30),
        ));
        for i in 7..12 {
            items.push(user_msg(&format!("u-{i}"), &format!("Later turn {i}")));
            items.push(assistant_msg(&format!("a-{i}"), &"Later reply.\n\n".repeat(6)));
        }
        items
    };
    let fake_diff = (0..26)
        .map(|l| format!("+pub fn refactored_line_{l}() -> usize {{ {l} }}"))
        .collect::<Vec<_>>()
        .join("\n");

    #[derive(Clone, Copy, Debug)]
    enum ScrollKind {
        TrackpadPan,
        TrackpadMomentum,
        NotchedWheel,
        Paused,
    }
    for kind in [
        ScrollKind::TrackpadPan,
        ScrollKind::TrackpadMomentum,
        ScrollKind::NotchedWheel,
        ScrollKind::Paused,
    ] {
        let (mut state, _) = live();
        state.close_right_panel();
        state.timelines.insert(A.to_owned(), make_fc_thread());
        state.expanded_work_groups.insert("wg-fc-0".to_owned());
        let mut rt = runtime(state);
        let sk = rt.state.active_timeline_scroll_key();
        let vp = rect_of(&rt, &sk).expect("scroll viewport");
        let (cx, cy) = (vp.0 + vp.2 * 0.5, vp.1 + vp.3 * 0.5);

        rt.update(|_, tx| tx.scroll_key_to("item/a-fc", 4.0));
        settle(&mut rt);

        let expected_dy = match kind {
            ScrollKind::TrackpadPan => {
                rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Began).precise(true));
                rt.step_headless(1.0 / 60.0);
                12.0
            }
            ScrollKind::TrackpadMomentum => {
                rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Began).precise(true));
                rt.step_headless(1.0 / 60.0);
                rt.wheel_event(WheelEvent::new(0.0, 0.0).at(cx, cy).phase(GesturePhase::Ended).precise(true));
                rt.step_headless(1.0 / 60.0);
                rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Moved).momentum(true).precise(true));
                rt.step_headless(1.0 / 60.0);
                12.0
            }
            ScrollKind::NotchedWheel => {
                rt.wheel_event(WheelEvent::new(0.0, 40.0).at(cx, cy).precise(false).notch(true));
                rt.step_headless(1.0 / 60.0);
                0.0
            }
            ScrollKind::Paused => 0.0,
        };
        let y_pre = rect_of(&rt, "item/a-fc").expect("a-fc visible before diff load").1;
        let off_pre = rt.scroll_offset_f64(&sk).map(|(_, y)| y).unwrap_or(0.0);

        match kind {
            ScrollKind::TrackpadPan => {
                rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Moved).precise(true));
            }
            ScrollKind::TrackpadMomentum => {
                rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Moved).momentum(true).precise(true));
            }
            ScrollKind::NotchedWheel | ScrollKind::Paused => {}
        }
        let diff_c = fake_diff.clone();
        rt.update(move |s, _| {
            for k in 0..3 {
                let detail = crate::protocol::TurnItemDetail::from_wire(&serde_json::json!({
                    "item": {
                        "id": format!("fc-{k}"),
                        "diffStr": format!("@@ -1,3 +1,26 @@\n{diff_c}")
                    }
                }))
                .map(Box::new);
                s.apply_event(ClientEvent::TurnItemLoaded {
                    item_id: format!("fc-{k}"),
                    result: Ok(detail),
                });
            }
        });
        rt.step_headless(1.0 / 60.0);
        let y_post = rect_of(&rt, "item/a-fc").expect("a-fc visible after diff load").1;
        let off_post = rt.scroll_offset_f64(&sk).map(|(_, y)| y).unwrap_or(0.0);
        let actual_dy = y_post - y_pre;
        let expected_from_scroll = if matches!(kind, ScrollKind::NotchedWheel) {
            (off_pre - off_post) as f32
        } else {
            expected_dy
        };
        assert!(
            (actual_dy - expected_from_scroll).abs() < 2.0,
            "{kind:?}: lazy FileChange load shifted item/a-fc by {actual_dy:+.1}pt (expected {expected_from_scroll:+.1}pt)"
        );
    }

    // 2. Previous turn peeking into the top of the viewport while PAUSED must not trigger a
    //    `scroll_anchor` vs `GrowTrack` upward jump when its diffs load.
    {
        let mut items = Vec::new();
        for i in 0..5 {
            items.push(user_msg(&format!("u-{i}"), &format!("Turn {i}")));
            items.push(assistant_msg(&format!("a-{i}"), &"Short reply.\n\n".repeat(4)));
        }
        items.push(user_msg("u-5", "Turn 5 with 3 FileChanges"));
        for k in 0..3 {
            items.push(TimelineItem::FileChange(Box::new(crate::protocol::FileChangeItem {
                id: format!("fc5-{k}"),
                file_name: format!("src/prev_{k}.rs"),
                additions: 24,
                deletions: 6,
                diff_str: None,
                old_str: None,
                new_str: None,
                diff_from: Some(A.to_owned()),
                started_at: None,
                updated_at: None,
            })));
        }
        items.push(user_msg("u-6", "Turn 6 reader is viewing"));
        items.push(assistant_msg("a-6", &"Turn 6 body being read.\n\n".repeat(25)));
        for i in 7..15 {
            items.push(user_msg(&format!("u-{i}"), &format!("Later turn {i}")));
            items.push(assistant_msg(&format!("a-{i}"), &"Later turn body.\n\n".repeat(12)));
        }
        let (mut state, _) = live();
        state.close_right_panel();
        state.timelines.insert(A.to_owned(), items);
        state.expanded_work_groups.insert("wg-fc5-0".to_owned());
        let mut rt = runtime(state);
        rt.update(|_, tx| tx.scroll_key_to("turn/u-6", 20.0));
        settle(&mut rt);
        let y_pre = rect_of(&rt, "turn/u-6").expect("turn/u-6 visible").1;
        let diff_c = fake_diff.clone();
        rt.update(move |s, _| {
            for k in 0..3 {
                let detail = crate::protocol::TurnItemDetail::from_wire(&serde_json::json!({
                    "item": {
                        "id": format!("fc5-{k}"),
                        "diffStr": format!("@@ -1,3 +1,26 @@\n{diff_c}")
                    }
                }))
                .map(Box::new);
                s.apply_event(ClientEvent::TurnItemLoaded {
                    item_id: format!("fc5-{k}"),
                    result: Ok(detail),
                });
            }
        });
        for f in 0..10 {
            rt.step_headless(1.0 / 60.0);
            let y_now = rect_of(&rt, "turn/u-6").expect("turn/u-6 stays visible").1;
            assert!(
                (y_now - y_pre).abs() < 2.0,
                "paused peeking-turn load frame {f} jumped turn/u-6 from {y_pre:.1} to {y_now:.1}"
            );
        }
    }

    // 3. UserMessage image attachment preview arrival while scrolling must not jump (`0.0 pt`),
    //    and HtmlArtifact reserves its wire height immediately before native mount.
    {
        let (mut state, _) = live();
        state.close_right_panel();
        let mut items = Vec::new();
        for i in 0..5 {
            items.push(user_msg(&format!("u-{i}"), &format!("Earlier turn {i}")));
            items.push(assistant_msg(&format!("a-{i}"), &"Reply.\n\n".repeat(6)));
        }
        items.push(TimelineItem::UserMessage {
            id: "u-img".to_owned(),
            message_id: "u-img".to_owned(),
            text: "Inspect these 3 screenshots".to_owned(),
            attachments: (0..3)
                .map(|k| crate::protocol::ChatAttachmentSummary {
                    id: format!("att-{k}"),
                    kind: "image".to_owned(),
                    name: format!("shot_{k}.png"),
                    mime_type: "image/png".to_owned(),
                    size_bytes: 1024,
                })
                .collect(),
            timestamp: "now".to_owned(),
            automation: None,
        });
        items.push(TimelineItem::HtmlArtifact {
            id: "html-1".to_owned(),
            attachment_id: "att-html-1".to_owned(),
            title: "Latency Chart".to_owned(),
            height: 360.0,
        });
        items.push(assistant_msg(
            "a-img",
            &"Detailed analysis that the reader is scrolling through.\n\n".repeat(25),
        ));
        state.timelines.insert(A.to_owned(), items);
        let mut rt = runtime(state);
        let sk = rt.state.active_timeline_scroll_key();
        let vp = rect_of(&rt, &sk).expect("vp");
        let (cx, cy) = (vp.0 + vp.2 * 0.5, vp.1 + vp.3 * 0.5);

        rt.update(|_, tx| tx.scroll_key_to("item/html-1", 40.0));
        settle(&mut rt);
        let html_h = rect_of(&rt, "item/html-1").expect("html artifact mounted").3;
        assert!(
            html_h >= 360.0,
            "HtmlArtifact must reserve wire height before native mount, got {html_h}"
        );

        rt.update(|_, tx| tx.scroll_key_to("item/a-img", 4.0));
        settle(&mut rt);
        rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Began).precise(true));
        rt.step_headless(1.0 / 60.0);
        let y_pre = rect_of(&rt, "item/a-img").expect("a-img pre").1;

        rt.wheel_event(WheelEvent::new(0.0, 12.0).at(cx, cy).phase(GesturePhase::Moved).precise(true));
        rt.update(|s, _| {
            let img = s.image_cache.rgba(64, 64, vec![255u8; 64 * 64 * 4]);
            let _ = img.wait();
            for k in 0..3 {
                s.attachment_previews.insert(format!("att-{k}"), img.clone());
            }
        });
        rt.step_headless(1.0 / 60.0);
        let y_post = rect_of(&rt, "item/a-img").expect("a-img post").1;
        assert!(
            ((y_post - y_pre) - 12.0).abs() < 1.5,
            "UserMessage image preview decode jumped item/a-img from {y_pre:.1} to {y_post:.1} (expected +12.0)"
        );
    }
}

#[test]
fn thread_scroll_restores_exact_turn_after_rest_evicts_virtual_heights() {
    let (mut state, _) = live();
    state.close_right_panel();
    // Skewed heights: turns 0..14 very tall, turns 15..39 short.
    let mut items = Vec::new();
    for i in 0..40 {
        items.push(user_msg(&format!("u-{i}"), &format!("Turn #{i}")));
        let paras = if i < 15 { 40 } else { 2 };
        items.push(assistant_msg(&format!("a-{i}"), &"Detailed log output paragraph.\n\n".repeat(paras)));
    }
    state.timelines.insert(A.to_owned(), items);
    let mut rt = runtime(state);

    // Measure turns 0..12 and settle on Turn 12.
    for idx in (0..=12).rev() {
        let k = format!("turn/u-{idx}");
        rt.update(move |_, tx| tx.scroll_key_to(&k, 80.0));
        settle(&mut rt);
    }
    rt.update(|_, tx| tx.scroll_key_to("turn/u-12", 80.0));
    settle(&mut rt);
    let y12_before = rect_of(&rt, "turn/u-12").expect("turn/u-12 visible before switch").1;
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(A)
            .is_some_and(|s| !s.anchors.is_empty()),
        "settled scrolled-up thread must capture ScrollAnchor chain"
    );

    // Switch away to B, evict all parked virtual heights via `rt.rest()`, and return to A.
    rt.update(|s, _| s.select_thread(B.to_owned()));
    settle(&mut rt);
    rt.rest();
    rt.update(|s, _| s.select_thread(A.to_owned()));
    settle(&mut rt);

    let y12_after = rect_of(&rt, "turn/u-12")
        .expect("turn/u-12 must be restored on screen after rt.rest()")
        .1;
    assert!(
        (y12_after - y12_before).abs() < 4.0,
        "turn/u-12 drifted after rest + thread switch: {y12_before:.1} -> {y12_after:.1} (vis={:?})",
        rt.state.minimap_visible_turns
    );
}

#[test]
fn earlier_history_prepend_keeps_tall_and_deep_orphan_reading_position() {
    // Case 1: OrphanLead > 16 items with reader scrolled deep down to orphan #14.
    {
        let (mut state, _) = live();
        state.close_right_panel();
        let mut init = Vec::new();
        for o in 0..18 {
            init.push(assistant_msg(&format!("orphan-{o}"), &"Orphan message block.\n\n".repeat(6)));
        }
        for i in 10..15 {
            init.push(user_msg(&format!("u-{i}"), &format!("Turn {i}")));
            init.push(assistant_msg(&format!("a-{i}"), &"Turn reply.\n\n".repeat(8)));
        }
        state.timelines.insert(A.to_owned(), init);
        state.thread_history.insert(
            A.to_owned(),
            ThreadHistoryState {
                has_more: true,
                cursor: Some("cur-1".to_owned()),
                loading: false,
                error: None,
                loaded_earlier_pages: 0,
            },
        );
        let mut rt = runtime(state);
        rt.update(|_, tx| tx.scroll_key_to("timeline-orphan-lead", 0.0));
        settle(&mut rt);
        rt.update(|_, tx| tx.scroll_key_to("item/orphan-14", 120.0));
        settle(&mut rt);
        let y_before = rect_of(&rt, "item/orphan-14").expect("orphan-14 visible").1;

        let mut earlier = Vec::new();
        for i in 0..10 {
            earlier.push(user_msg(&format!("u-{i}"), &format!("Earlier {i}")));
            earlier.push(assistant_msg(&format!("a-{i}"), &"Earlier.\n\n".repeat(10)));
        }
        rt.update(move |s, tx| {
            s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
                thread_id: A.to_owned(),
                items: earlier,
                run_ids: HashMap::new(),
                next_cursor: None,
                has_more_history: false,
            });
            s.apply_pending_layout_effects(tx);
        });
        settle(&mut rt);
        let y_after = rect_of(&rt, "item/orphan-14")
            .expect("orphan-14 must remain visible after adoption")
            .1;
        assert!(
            (y_after - y_before).abs() < 4.0,
            "deep orphan reading position jumped on history prepend: {y_before:.1} -> {y_after:.1}"
        );
    }

    // Case 2: OrphanLead <= 16 very tall items (pushing `turn/u-10` past overscan) at offset 0.
    {
        let (mut state, _) = live();
        state.close_right_panel();
        let mut init = Vec::new();
        for o in 0..10 {
            init.push(assistant_msg(
                &format!("orphan-tall-{o}"),
                &"Very tall orphan paragraph block.\n\n".repeat(20),
            ));
        }
        for i in 10..15 {
            init.push(user_msg(&format!("u-{i}"), &format!("Turn {i}")));
            init.push(assistant_msg(&format!("a-{i}"), &"Turn reply.\n\n".repeat(8)));
        }
        state.timelines.insert(A.to_owned(), init);
        state.thread_history.insert(
            A.to_owned(),
            ThreadHistoryState {
                has_more: true,
                cursor: Some("cur-1".to_owned()),
                loading: false,
                error: None,
                loaded_earlier_pages: 0,
            },
        );
        let mut rt = runtime(state);
        let sk = rt.state.active_timeline_scroll_key();
        rt.update(move |_, tx| tx.scroll_to_instant(&sk, 0.0, 0.0));
        settle(&mut rt);
        assert!(
            rect_of(&rt, "turn/u-10").is_none(),
            "test setup: turn/u-10 must be outside overscan"
        );
        let y_before = rect_of(&rt, "item/orphan-tall-0").expect("orphan-tall-0 visible").1;

        let mut earlier = Vec::new();
        for i in 0..10 {
            earlier.push(user_msg(&format!("u-{i}"), &format!("Earlier {i}")));
            earlier.push(assistant_msg(&format!("a-{i}"), &"Earlier.\n\n".repeat(12)));
        }
        rt.update(move |s, tx| {
            s.apply_event(ClientEvent::ThreadHistoryPageLoaded {
                thread_id: A.to_owned(),
                items: earlier,
                run_ids: HashMap::new(),
                next_cursor: None,
                has_more_history: false,
            });
            s.apply_pending_layout_effects(tx);
        });
        settle(&mut rt);
        let y_after = rect_of(&rt, "item/orphan-tall-0")
            .expect("orphan-tall-0 must stay visible instead of teleporting to turn/u-0")
            .1;
        assert!(
            (y_after - y_before).abs() < 4.0,
            "tall orphan prefix jumped on history prepend: {y_before:.1} -> {y_after:.1}"
        );
        assert!(
            rect_of(&rt, "turn/u-0").is_none(),
            "must not teleport to top turn/u-0"
        );
    }
}

#[test]
fn toggling_right_panel_deep_inside_tall_turn_keeps_visible_paragraph_anchored() {
    use rune::{GesturePhase, WheelEvent};

    let (mut state, _) = live();
    state.close_right_panel();
    let mut items = Vec::new();
    for i in 0..10 {
        items.push(user_msg(&format!("u-{i}"), &format!("Turn {i}")));
        let paras = if i == 5 { 65 } else { 8 };
        let body = (0..paras)
            .map(|p| {
                format!(
                    "Turn {i} paragraph {p}: Long prose sentence that wraps onto multiple extra lines whenever the chat column gets narrower after toggling the right inspector panel open."
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        items.push(assistant_msg(&format!("a-{i}"), &body));
    }
    state.timelines.insert(A.to_owned(), items);
    let mut rt = runtime(state);
    let sk = rt.state.active_timeline_scroll_key();
    let vp = rect_of(&rt, &sk).expect("scroll viewport");
    let (cx, cy) = (vp.0 + vp.2 * 0.5, vp.1 + vp.3 * 0.5);

    // Scroll 1600pt deep inside Turn 5 so only Turn 5 is visible and its prompt is off-screen.
    rt.update(|_, tx| tx.scroll_key_to("turn/u-5", 40.0));
    settle(&mut rt);
    rt.wheel_event(WheelEvent::new(0.0, -1600.0).at(cx, cy).phase(GesturePhase::Began).precise(true));
    rt.step_headless(1.0 / 60.0);
    rt.wheel_event(WheelEvent::new(0.0, 0.0).at(cx, cy).phase(GesturePhase::Ended).precise(true));
    settle(&mut rt);

    // Pick the topmost visible paragraph inside Turn 5 (what `.scroll_anchor()` holds).
    let sample = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.text.as_deref().is_some_and(|t| t.contains("Turn 5 paragraph"))
                && e.rect[1] + e.rect[3] > vp.1 + 1.0
                && e.rect[1] < vp.1 + 120.0
        })
        .min_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
        .expect("top visible paragraph inside Turn 5");
    let sample_text = sample.text.expect("sample text");
    let y_before = sample.rect[1];

    // Toggle right inspector panel open and verify the top visible paragraph stays anchored.
    let (tx_x, tx_y) = rt.find("inspector-toggle").expect("inspector-toggle");
    rt.pointer_move(tx_x, tx_y);
    rt.pointer_down(tx_x, tx_y);
    rt.pointer_up(tx_x, tx_y);
    settle(&mut rt);
    assert!(rt.state.is_right_panel_open());

    let y_open = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some(sample_text.as_str()))
        .expect("sample paragraph stays on screen after opening right panel")
        .rect[1];
    assert!(
        (y_open - y_before).abs() < 4.0,
        "opening right panel deep inside Turn 5 jumped top visible paragraph: {y_before:.1} -> {y_open:.1}"
    );

    // Toggle right inspector panel back closed and verify it stays anchored on widen too.
    let (tx_x2, tx_y2) = rt.find("inspector-toggle").expect("inspector-toggle");
    rt.pointer_move(tx_x2, tx_y2);
    rt.pointer_down(tx_x2, tx_y2);
    rt.pointer_up(tx_x2, tx_y2);
    settle(&mut rt);
    assert!(!rt.state.is_right_panel_open());

    let y_closed = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some(sample_text.as_str()))
        .expect("sample paragraph stays on screen after closing right panel")
        .rect[1];
    assert!(
        (y_closed - y_before).abs() < 4.0,
        "closing right panel deep inside Turn 5 jumped top visible paragraph: {y_before:.1} -> {y_closed:.1}"
    );
}

fn status_line_text(rt: &Runtime<AppState>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("thread-status-label"))
        .and_then(|e| e.text)
}

#[test]
fn timeline_status_line_settled_shows_relative_time_and_unsettles_on_click() {
    let (mut state, sent) = live();
    state.timelines.insert(
        A.to_owned(),
        vec![user_msg("u-1", "Hello"), assistant_msg("a-1", "Done.")],
    );
    let now = state.clock_now_secs();
    let now_min = now.div_euclid(60) * 60;
    let mut rt = runtime(state);

    // 1. Active (unsettled) thread renders no status line.
    assert!(rt.find("thread-status-line").is_none());

    // 2. Settled thread with timestamp shows relative phrase + inline `Un-settle` button.
    rt.update(|s, _| {
        let thr = s.thread_by_id_mut(A).unwrap();
        thr.settled_override = Some("settled".into());
        thr.settled_at = Some(crate::protocol::iso8601_utc_from_epoch_secs(now_min - 15 * 60).into());
    });
    settle(&mut rt);
    assert!(rt.find("thread-status-line").is_some());
    assert_eq!(status_line_text(&rt).as_deref(), Some("Settled 15m ago"));
    assert!(shows_text(&rt, "Un-settle"));

    // 3. Clicking `Un-settle` immediately unsettles the thread, removes the status line, and sends Unsettle.
    forget(&sent);
    rt.click("thread-status-action");
    settle(&mut rt);
    assert!(!rt.state.thread_by_id(A).unwrap().is_settled());
    assert!(rt.find("thread-status-line").is_none());
    let sent_unsettle = sent.try_iter().any(|cmd| {
        matches!(
            cmd,
            ClientCommand::ChangeThread {
                thread_id,
                change: crate::protocol::ThreadChange::Unsettle,
                ..
            } if thread_id == A
        )
    });
    assert!(sent_unsettle, "clicking Un-settle must dispatch ThreadChange::Unsettle");

    // 4. Settled thread without `settled_at` falls back to plain `Settled`.
    rt.update(|s, _| {
        let thr = s.thread_by_id_mut(A).unwrap();
        thr.settled_override = Some("settled".into());
        thr.settled_at = None;
    });
    settle(&mut rt);
    assert_eq!(status_line_text(&rt).as_deref(), Some("Settled"));

    // 5. Empty timeline exercises the memoized `timeline-content` branch across state flips.
    rt.update(|s, _| {
        s.timelines.remove(A);
    });
    settle(&mut rt);
    assert_eq!(status_line_text(&rt).as_deref(), Some("Settled"));
    rt.click("thread-status-action");
    settle(&mut rt);
    assert!(rt.find("thread-status-line").is_none());
}

#[test]
fn timeline_status_line_snoozed_priority_indefinite_and_wake_on_click() {
    let (mut state, sent) = live();
    state.timelines.insert(
        A.to_owned(),
        vec![user_msg("u-1", "Check later"), assistant_msg("a-1", "Sure.")],
    );
    let now_min = state.clock_now_secs().div_euclid(60) * 60;
    {
        let thr = state.thread_by_id_mut(A).unwrap();
        thr.settled_override = Some("settled".into());
        thr.settled_at = Some(crate::protocol::iso8601_utc_from_epoch_secs(now_min - 600).into());
        thr.snoozed_until = Some(crate::protocol::iso8601_utc_from_epoch_secs(now_min + 2 * 3600).into());
    }
    let mut rt = runtime(state);

    // 1. Snoozed takes priority over settled and shows remaining countdown.
    assert_eq!(status_line_text(&rt).as_deref(), Some("Snoozed, 2h left"));
    assert!(shows_text(&rt, "Wake now"));

    // 2. Indefinite snooze omits countdown and shows plain `Snoozed`.
    rt.update(|s, _| {
        s.thread_by_id_mut(A).unwrap().snoozed_until =
            Some(crate::protocol::INDEFINITE_SNOOZE_UNTIL.into());
    });
    settle(&mut rt);
    assert_eq!(status_line_text(&rt).as_deref(), Some("Snoozed"));

    // 3. Clicking `Wake now` clears snooze and dispatches ThreadChange::Wake (falling back to Settled).
    forget(&sent);
    rt.click("thread-status-action");
    settle(&mut rt);
    assert!(!rt.state.thread_by_id(A).unwrap().is_snoozed());
    assert_eq!(status_line_text(&rt).as_deref(), Some("Settled 10m ago"));
    let sent_wake = sent.try_iter().any(|cmd| {
        matches!(
            cmd,
            ClientCommand::ChangeThread {
                thread_id,
                change: crate::protocol::ThreadChange::Wake,
                ..
            } if thread_id == A
        )
    });
    assert!(sent_wake, "clicking Wake now must dispatch ThreadChange::Wake");
}

#[test]
fn timeline_status_line_woke_from_snooze_dismiss_and_superseded_by_run() {
    let (mut state, _sent) = live();
    state.environment.capabilities.thread_visited_tracking = Some(true);
    state.persisted.queued_thread_changes.clear();
    state.persisted.thread_last_visited_at.clear();
    state.timelines.insert(
        A.to_owned(),
        vec![user_msg("u-1", "Remind me"), assistant_msg("a-1", "Will do.")],
    );
    let now_secs = state.clock_now_secs();
    {
        let thr = state.thread_by_id_mut(A).unwrap();
        thr.last_visited_at =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 600).into());
        thr.latest_run_completed_at =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 600).into());
        thr.snoozed_until =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 60).into());
    }
    let mut rt = runtime(state);

    assert_eq!(status_line_text(&rt).as_deref(), Some("Woke from snooze"));
    assert!(shows_text(&rt, "Dismiss"));

    // Clicking Dismiss records the visit and hides the status line.
    rt.click("thread-status-action");
    settle(&mut rt);
    assert!(rt.find("thread-status-line").is_none());

    // If a run completed after the wake time, `Woke from snooze` is superseded and hidden.
    rt.update(|s, _| {
        s.persisted.queued_thread_changes.clear();
        let thr = s.thread_by_id_mut(A).unwrap();
        thr.last_visited_at =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 600).into());
        thr.snoozed_until =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 120).into());
        thr.latest_run_completed_at =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_secs - 30).into());
    });
    settle(&mut rt);
    assert!(rt.find("thread-status-line").is_none());
}

#[test]
fn timeline_status_line_disables_action_when_read_only_and_hides_for_archived() {
    let (mut state, sent) = live();
    state.timelines.insert(
        A.to_owned(),
        vec![user_msg("u-1", "Hi"), assistant_msg("a-1", "Finished.")],
    );
    let now_min = state.clock_now_secs().div_euclid(60) * 60;
    state.auth_session.authenticated = true;
    state.auth_session.permissions = Some(vec![]);
    state.auth_session.scopes = Some(vec!["orchestration:read".to_owned()]);
    assert!(!state.can_organize_threads());
    {
        let thr = state.thread_by_id_mut(A).unwrap();
        thr.settled_override = Some("settled".into());
        thr.settled_at = Some(crate::protocol::iso8601_utc_from_epoch_secs(now_min - 3600).into());
    }
    let mut rt = runtime(state);

    // Status line stays visible in read-only mode, but clicking `Un-settle` is a no-op.
    assert_eq!(status_line_text(&rt).as_deref(), Some("Settled 1h ago"));
    forget(&sent);
    rt.click("thread-status-action");
    settle(&mut rt);
    assert!(rt.state.thread_by_id(A).unwrap().is_settled());
    assert!(sent.try_iter().next().is_none());

    // Archived threads never render the settled/snoozed status line.
    rt.update(|s, _| {
        s.thread_by_id_mut(A).unwrap().archived_at =
            Some(crate::protocol::iso8601_utc_from_epoch_secs(now_min).into());
    });
    settle(&mut rt);
    assert!(rt.find("thread-status-line").is_none());
}

#[test]
fn thread_switch_has_no_crossfade_or_tab_slide_and_restores_same_thread_scroll() {
    let make_long_thread = |prefix: &str, turns: usize| {
        let mut items = Vec::new();
        for i in 0..turns {
            items.push(user_msg(
                &format!("{prefix}-u-{i}"),
                &format!("Prompt {prefix} #{i}"),
            ));
            items.push(assistant_msg(
                &format!("{prefix}-a-{i}"),
                &format!("Reply {prefix} #{i}: detailed explanation paragraph.\n\n").repeat(8),
            ));
        }
        items
    };

    let mut state = harness::connected();
    let (bridge, _cmd_rx, ev_tx) = crate::client::ServerBridge::recording_and_answering();
    state.bridge = Some(bridge);
    state.close_right_panel();
    state.sidebar.set_open(true);
    state.timelines.insert(A.to_owned(), make_long_thread("a", 8));
    state.timelines.insert(B.to_owned(), make_long_thread("b", 8));
    state.select_thread(A.to_owned());
    let mut rt = runtime(state);
    settle(&mut rt);

    // 1. Clicking thread B in the sidebar must immediately unmount thread A's timeline container
    //    and mount thread B's container at full opacity (zero crossfade ghosting).
    let (bx, by) = rt.find(&format!("thread/{B}")).expect("sidebar row B");
    rt.pointer_move(bx, by);
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.step_headless(1.0 / 60.0);
    assert!(
        rt.presented(&format!("timeline-area/{A}")).is_none(),
        "previous thread timeline-area must exit immediately without crossfading behind the new thread"
    );
    let (area_b_rect, area_b_op) = rt
        .presented(&format!("timeline-area/{B}"))
        .expect("new thread timeline-area must be presented on frame 0");
    assert!(
        (area_b_op - 1.0).abs() < 1e-3,
        "new thread timeline-area must mount at opacity 1.0, got {area_b_op}"
    );
    let rest_x = area_b_rect[0];
    settle(&mut rt);
    assert!(
        (rt.presented(&format!("timeline-area/{B}")).unwrap().0[0] - rest_x).abs() < 0.5,
        "chat-to-chat switch must not drift horizontally across frames"
    );

    // 2. Cold open C -> ThreadTimelineLoaded lands at full opacity and bottom-pinned with no pill.
    let c_id = "thr-ws-backpressure";
    rt.update(|s, _| {
        s.timelines.remove(c_id);
        s.cached_thread_pages.remove(c_id);
    });
    rt.step_headless(1.0 / 60.0);
    let (cx, cy) = rt.find(&format!("thread/{c_id}")).expect("sidebar row C");
    rt.pointer_move(cx, cy);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.step_headless(1.0 / 60.0);
    let _ = ev_tx.send(ClientEvent::ThreadTimelineLoaded {
        thread_id: c_id.to_owned(),
        items: make_long_thread("c", 8),
        run_ids: HashMap::new(),
        history_cursor: None,
        has_more_history: false,
        snapshot_sequence: Some(50),
    });
    rt.step_headless(1.0 / 60.0);
    let (_area_c_rect, area_c_op) = rt
        .presented(&format!("timeline-area/{c_id}"))
        .expect("cold-loaded timeline-area");
    assert!(
        (area_c_op - 1.0).abs() < 1e-3,
        "cold-loaded timeline must render at full opacity, got {area_c_op}"
    );
    assert_eq!(rt.scroll_at_bottom(&format!("timeline-scroll/{c_id}")), Some(true));
    assert!(
        rt.find("scroll-to-bottom-btn").is_none(),
        "cold-loaded timeline must not flash Scroll to end"
    );

    // 3. Scroll up in C, switch to Hub (collapsed sidebar), then return to the SAME thread C:
    //    SplitView must snap (zero horizontal slide across the window) AND C's saved scroll
    //    position must be restored even though `selected_thread` stayed C.
    rt.update(|_, tx| tx.scroll_key_to("turn/c-u-2", 40.0));
    settle(&mut rt);
    let saved_y_before = rt
        .scroll_offset_f64(&format!("timeline-scroll/{c_id}"))
        .expect("scroll offset in C")
        .1;
    assert!(saved_y_before > 50.0);
    assert_eq!(rt.scroll_at_bottom(&format!("timeline-scroll/{c_id}")), Some(false));

    rt.update(|s, tx| {
        s.open_master_home(tx);
    });
    settle(&mut rt);
    rt.update(|s, tx| {
        s.select_thread(c_id.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    rt.step_headless(1.0 / 60.0);
    let (area_c_ret_rect, area_c_ret_op) = rt
        .presented(&format!("timeline-area/{c_id}"))
        .expect("returned timeline-area C");
    assert!(
        (area_c_ret_op - 1.0).abs() < 1e-3,
        "returning from Hub to Chat must mount at full opacity, got {area_c_ret_op}"
    );
    assert!(
        (area_c_ret_rect[0] - rest_x).abs() < 1.0,
        "returning from Hub to Chat must snap sidebar width instead of sliding timeline horizontally (got x={}, expected {})",
        area_c_ret_rect[0],
        rest_x
    );
    let restored_y = rt
        .scroll_offset_f64(&format!("timeline-scroll/{c_id}"))
        .expect("restored scroll offset in C")
        .1;
    assert!(
        (restored_y - saved_y_before).abs() < 40.0,
        "returning from Hub to same selected thread must restore saved scroll offset (got {restored_y}, expected ~{saved_y_before})"
    );
    assert_eq!(
        rt.scroll_at_bottom(&format!("timeline-scroll/{c_id}")),
        Some(false),
        "returning to a scrolled-up thread from Hub must stay scrolled up"
    );

    // 4. Switching to a thread whose right panel open state differs must snap layout cleanly
    //    instead of sliding the newly entered timeline across frames.
    rt.update(|s, tx| {
        s.open_right_panel_diff();
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert!(rt.state.is_right_panel_open());
    rt.update(|s, tx| {
        s.select_thread(B.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    rt.step_headless(1.0 / 60.0);
    assert!(!rt.state.is_right_panel_open());
    let area_b_w_f0 = rt
        .presented(&format!("timeline-area/{B}"))
        .expect("area B frame 0")
        .0[2];
    settle(&mut rt);
    let area_b_w_rest = rt
        .presented(&format!("timeline-area/{B}"))
        .expect("area B settled")
        .0[2];
    assert!(
        (area_b_w_f0 - area_b_w_rest).abs() < 1.0,
        "switching between threads with different right-panel open states must snap width on frame 0 (f0={area_b_w_f0}, rest={area_b_w_rest})"
    );
}

#[test]
fn switching_threads_mid_scroll_to_bottom_glide_preserves_at_bottom() {
    let make_long_thread = |prefix: &str, turns: usize| {
        let mut items = Vec::new();
        for i in 0..turns {
            items.push(user_msg(
                &format!("{prefix}-u-{i}"),
                &format!("Prompt {prefix} #{i}"),
            ));
            items.push(assistant_msg(
                &format!("{prefix}-a-{i}"),
                &format!("Reply {prefix} #{i}: detailed explanation paragraph.\n\n").repeat(8),
            ));
        }
        items
    };

    let mut state = harness::connected();
    let (bridge, _cmd_rx, ev_tx) = crate::client::ServerBridge::recording_and_answering();
    state.bridge = Some(bridge);
    state.close_right_panel();
    state.sidebar.set_open(true);
    state.timelines.insert(A.to_owned(), make_long_thread("a", 8));
    state.timelines.insert(B.to_owned(), make_long_thread("b", 8));
    state.select_thread(B.to_owned());
    let mut rt = runtime(state);
    settle(&mut rt);

    // Scroll far up in B so `Scroll to end` is shown and `saved.at_bottom == false`.
    rt.update(|_, tx| tx.scroll_key_to("turn/b-u-1", 40.0));
    settle(&mut rt);
    assert!(rt.state.timeline_away_from_bottom);
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(B)
            .is_some_and(|s| !s.at_bottom)
    );

    // Submit a prompt in B (starts a smooth glide to bottom) and switch away after 2 frames
    // while the glide is still mid-flight.
    rt.update(|s, tx| {
        s.composer = rune::TextEdit::new("let's do phase 1.");
        assert!(s.submit_composer());
        s.request_timeline_scroll_to_bottom(tx);
    });
    rt.step_headless(1.0 / 60.0);
    rt.step_headless(1.0 / 60.0);
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(B)
            .is_some_and(|s| s.at_bottom && s.anchors.is_empty()),
        "mid-glide scroll frames must not corrupt saved scroll position back to at_bottom=false"
    );

    // Switch away to A mid-glide.
    rt.update(|s, tx| {
        s.select_thread(A.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(B)
            .is_some_and(|s| s.at_bottom && s.anchors.is_empty()),
        "leaving B mid-glide must keep B anchored at bottom"
    );

    // Return to B and deliver a tall newer assistant reply: B must land at the bottom with the
    // newer reply visible and NO `Scroll to end` pill.
    rt.update(|s, tx| {
        s.select_thread(B.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    let _ = ev_tx.send(ClientEvent::ThreadItemUpserted {
        thread_id: B.to_owned(),
        item: Box::new(assistant_msg(
            "b-phase1-final",
            &"Phase 1 verification complete.\n\n".repeat(16),
        )),
        run_id: None,
    });
    settle(&mut rt);
    assert_eq!(rt.scroll_at_bottom(&format!("timeline-scroll/{B}")), Some(true));
    assert_eq!(rt.scroll_pinned(&format!("timeline-scroll/{B}")), Some(true));
    assert!(!rt.state.timeline_away_from_bottom);
    assert!(rt.find("scroll-to-bottom-btn").is_none());
    assert!(
        rt.presented("item/b-phase1-final").is_some(),
        "newer assistant reply must be on screen at bottom after returning to B"
    );

    // Also verify clicking `Scroll to end` and switching away mid-glide preserves `at_bottom`.
    rt.update(|_, tx| tx.scroll_key_to("turn/b-u-1", 40.0));
    settle(&mut rt);
    assert!(rt.find("scroll-to-bottom-btn").is_some());
    rt.click("scroll-to-bottom-btn");
    rt.step_headless(1.0 / 60.0);
    rt.update(|s, tx| {
        s.select_thread(A.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(B)
            .is_some_and(|s| s.at_bottom),
        "leaving mid Scroll-to-end glide must preserve at_bottom=true"
    );

    // And verify that direct user wheel-up mid-glide cancels the guard so user scroll wins.
    rt.update(|s, tx| {
        s.select_thread(B.to_owned());
        s.apply_pending_layout_effects(tx);
    });
    settle(&mut rt);
    rt.update(|_, tx| tx.scroll_key_to("turn/b-u-1", 40.0));
    settle(&mut rt);
    rt.click("scroll-to-bottom-btn");
    rt.step_headless(1.0 / 60.0);
    let (sx, sy) = rt.find(&format!("timeline-scroll/{B}")).expect("scroll viewport");
    rt.wheel(sx, sy, 240.0);
    settle(&mut rt);
    assert!(
        rt.state.scroll_bottom_glide_guard.borrow().is_none(),
        "direct user wheel scroll must clear bottom-glide guard"
    );
    assert!(
        rt.state
            .thread_scroll_positions
            .borrow()
            .get(B)
            .is_some_and(|s| !s.at_bottom),
        "user scroll away from bottom mid-glide must be persisted"
    );
}

#[test]
fn offscreen_hydrated_thread_refreshes_on_idle_hover_and_snapshot_without_jump_in() {
    use crate::client::ClientCommand;
    use crate::protocol::CachedThreadPage;

    let (mut state, cmd_rx) = harness::live();
    state.environment.environment_id = "env-fresh".to_owned();
    state.close_right_panel();
    state.sidebar.set_open(true);
    state.timelines.insert(
        A.to_owned(),
        vec![user_msg("a-u-0", "Working in A"), assistant_msg("a-a-0", "Reply A")],
    );
    state.timelines.insert(
        B.to_owned(),
        vec![
            user_msg("b-u-0", "let's do phase 1."),
            assistant_msg("b-a-old", "Fixed the borrow error; waiting for checks."),
        ],
    );
    state.thread_sequences.insert(B.to_owned(), 10);
    if let Some(t) = state.thread_by_id_mut(B) {
        t.status = "running".to_owned();
        t.active_run_id = Some("run-phase-1".into());
        t.latest_run_id = Some("run-phase-1".into());
        t.item_count = 2;
    }
    state.select_thread(A.to_owned());
    // Seed `seen_thread_runs` while B is running.
    state.detect_and_prefetch_idle_threads();
    while cmd_rx.try_recv().is_ok() {}

    // 1. While B is still running off-screen and gets a same-run update, hover/press preloading
    //    must consider B stale even though B is already hydrated in `timelines`.
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: B.to_owned(),
        patch: serde_json::json!({ "itemCount": 4 }),
    });
    assert!(
        state.should_prefetch_thread(B),
        "hydrated off-screen thread with newer server activity must be eligible for hover/press prefetch"
    );

    // 2. When B finishes running (`running -> idle`), `detect_and_prefetch_idle_threads` must
    //    automatically prefetch B even though B is already hydrated in `timelines`.
    let mut done_b = state.thread_by_id(B).unwrap().clone();
    done_b.status = "idle".to_owned();
    done_b.active_run_id = None;
    done_b.latest_run_completed_at = Some("2027-01-01T00:05:00Z".into());
    done_b.item_count = 5;
    state.apply_event(ClientEvent::ThreadUpdated(Box::new(done_b)));
    let cmds: Vec<ClientCommand> = cmd_rx.try_iter().collect();
    assert!(
        cmds.iter().any(|c| matches!(
            c,
            ClientCommand::PrefetchIdleThreadSnapshots(ids) if ids.iter().any(|id| id == B)
        )),
        "finished off-screen thread already in timelines must be background-prefetched, got {cmds:?}"
    );

    // 3. When the fresher IdleThreadSnapshotCached arrives (`seq = 20 > 10`), `timelines[B]` and
    //    `thread_sequences[B]` upgrade in lockstep so clicking B shows the newer message on frame 0.
    state.apply_event(ClientEvent::IdleThreadSnapshotCached {
        environment_id: "env-fresh".to_owned(),
        thread_id: B.to_owned(),
        page: Arc::new(CachedThreadPage {
            snapshot_sequence: 20,
            items: vec![
                user_msg("b-u-0", "let's do phase 1."),
                assistant_msg("b-a-old", "Fixed the borrow error; waiting for checks."),
                assistant_msg(
                    "b-a-final",
                    &"Phase 1 complete — all checks passed.\n\n".repeat(12),
                ),
            ],
            ..CachedThreadPage::default()
        }),
    });
    assert_eq!(state.thread_sequences.get(B), Some(&20));
    assert!(
        !state.should_prefetch_thread(B),
        "freshly hydrated idle thread must clear staleness and stop redundant hover prefetches"
    );

    // 4. Same-run update on an already-idle hydrated off-screen thread also triggers a one-shot
    //    background refresh and re-marks staleness for hover prefetch if it fails.
    while cmd_rx.try_recv().is_ok() {}
    state.apply_event(ClientEvent::ThreadPatched {
        thread_id: B.to_owned(),
        patch: serde_json::json!({
            "itemCount": 6,
            "latestVisibleMessage": {
                "role": "assistant",
                "text": "Follow-up summary",
                "updatedAt": "2027-01-01T00:06:00Z"
            }
        }),
    });
    let idle_cmds: Vec<ClientCommand> = cmd_rx.try_iter().collect();
    assert!(
        idle_cmds.iter().any(|c| matches!(
            c,
            ClientCommand::PrefetchIdleThreadSnapshots(ids) if ids.iter().any(|id| id == B)
        )),
        "same-run update on idle hydrated off-screen thread must queue background refresh, got {idle_cmds:?}"
    );
    state.apply_event(ClientEvent::ThreadPrefetchFailed(B.to_owned()));
    assert!(
        state.should_prefetch_thread(B),
        "failed background refresh must leave thread marked stale so hover/press retries"
    );
    // An unrelated update to another thread must not loop failed idle prefetches.
    while cmd_rx.try_recv().is_ok() {}
    state.detect_and_prefetch_idle_threads();
    assert!(
        cmd_rx.try_iter().next().is_none(),
        "failed same-run idle refresh must not retry-loop on unrelated updates"
    );

    // 5. Clicking B renders `b-a-final` immediately on frame 0 at opacity 1.0, pinned at bottom.
    let mut rt = runtime(state);
    settle(&mut rt);
    let (bx, by) = rt.find(&format!("thread/{B}")).expect("sidebar row B");
    rt.pointer_move(bx, by);
    rt.pointer_down(bx, by);
    rt.pointer_up(bx, by);
    rt.step_headless(1.0 / 60.0);
    let (_area_b_rect, area_b_op) = rt
        .presented(&format!("timeline-area/{B}"))
        .expect("timeline-area B on frame 0");
    assert!((area_b_op - 1.0).abs() < 1e-3);
    assert!(
        rt.presented("item/b-a-final").is_some(),
        "background-refreshed newer message must be presented on frame 0 without waiting for catch-up"
    );
    assert_eq!(rt.scroll_at_bottom(&format!("timeline-scroll/{B}")), Some(true));
    assert!(rt.find("scroll-to-bottom-btn").is_none());
}

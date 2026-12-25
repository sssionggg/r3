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
    state.prompt_history = vec!["Sent before".to_owned()];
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
        crate::composer_md::new_rich_edit("Launch this draft from a popout window");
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

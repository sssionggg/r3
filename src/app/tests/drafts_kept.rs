#![forbid(unsafe_code)]

//! Unsent messages come back after a restart, a crash, and a while with another server.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use super::harness::{self, commands, write};
use super::*;
use crate::client::{ClientCommand, ServerBridge};
use crate::composer_md::{new_rich_edit, to_markdown};
use crate::protocol::{AssistantCitation, EnvironmentDescriptor, LineNote, ShellSnapshot};
use crate::saved_drafts::DraftFiles;

const A: &str = "thr-rune-port";
const B: &str = "thr-relay-reconnect";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("r3-drafts-test-{}", uuid::Uuid::new_v4())))
    }

    /// r3 as it starts, with the same server and this folder.
    fn start(&self) -> (AppState, Receiver<ClientCommand>) {
        let (mut state, sent) = harness::live();
        state.selected_thread = Some(A.to_owned());
        state.draft_keeper.files = DraftFiles::open(self.0.clone());
        state.restore_drafts();
        (state, sent)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn quote() -> AssistantCitation {
    AssistantCitation {
        environment_id: "demo-local".to_owned(),
        thread_id: A.to_owned(),
        message_id: "msg".to_owned(),
        text: "a quote".to_owned(),
        start: 0,
        end: 7,
        prefix: String::new(),
        suffix: String::new(),
        comment: None,
    }
}

fn uploads(sent: &Receiver<ClientCommand>) -> Vec<(String, Vec<u8>)> {
    commands(sent)
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::UploadAttachment { local_id, bytes, .. } => {
                Some((local_id, bytes.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn connected_to(id: &str) -> ClientEvent {
    ClientEvent::Connected {
        base_url: "http://127.0.0.1:3773".to_owned(),
        descriptor: Box::new(EnvironmentDescriptor {
            environment_id: id.to_owned(),
            ..Default::default()
        }),
        bearer_token: String::new(),
        ws_live: true,
        paired_over_https: false,
        via_t3_connect: false,
    }
}

#[test]
fn everything_unsent_is_back_after_a_restart() {
    let folder = Folder::new();
    let (mut state, _sent) = folder.start();
    write(&mut state, "Stashed **words**");
    state.composer_citations.push(quote());
    assert!(state.stash_current_composer_draft());
    write(&mut state, "For A");
    state.composer_citations.push(quote());
    state.composer_context_threads.push(("env".to_owned(), B.to_owned(), "Review".to_owned()));
    let note = LineNote { id: "note".to_owned(), text: "Why?".to_owned(), ..LineNote::default() };
    state.composer_line_notes.push(note.clone());
    *state.popout_composer_mut(B) = new_rich_edit("In a window");
    *state.side_chat_composer_mut("side") = new_rich_edit("On the side");
    let project = state.projects[0].clone();
    let model = ModelSelection::new("codex", "gpt-5.4");
    let new = state
        .create_or_launch_thread(
            project, "New thread".to_owned(), model, "full-access".to_owned(), true, None, None, None, None,
        )
        .expect("a new thread");
    write(&mut state, "A first message");
    assert!(state.keeps_drafts());
    assert_eq!(state.unsaved_work_items(false), Vec::<String>::new(), "nothing is lost");
    state.on_app_quit();

    let (mut state, _sent) = folder.start();
    assert_eq!(to_markdown(&state.composer), "For A");
    assert_eq!(state.composer_citations, [quote()]);
    assert_eq!(state.composer_context_threads.len(), 1);
    assert_eq!(state.composer_line_notes, [note]);
    assert_eq!(state.composer_stashes.len(), 1);
    assert_eq!(state.composer_stashes[0].content.markdown, "Stashed **words**");
    assert_eq!(state.composer_stashes[0].citations, [quote()]);
    assert_eq!(state.popout_composers[B].text, "In a window");
    assert_eq!(state.side_chat_composers["side"].text, "On the side");
    assert!(state.draft_threads.contains(&new));
    assert_eq!(state.draft_thread_worktree.get(&new), Some(&true));
    state.select_thread(new.clone());
    assert_eq!(to_markdown(&state.composer), "A first message");

    // Once there is nothing unsent any more, nothing comes back.
    write(&mut state, "");
    state.select_thread(A.to_owned());
    write(&mut state, "");
    state.composer_citations.clear();
    state.composer_context_threads.clear();
    state.composer_line_notes.clear();
    state.composer_stashes.clear();
    state.popout_composers.clear();
    state.side_chat_composers.clear();
    state.on_app_quit();
    let (state, _sent) = folder.start();
    assert!(state.composer_is_empty() && state.composer_stashes.is_empty());
    assert!(state.draft_threads.is_empty() && state.thread_by_id(&new).is_none());
}

#[test]
fn attached_files_come_back_and_go_up_again_when_the_server_dropped_them() {
    let folder = Folder::new();
    let (mut state, sent) = folder.start();
    let paths = ["fresh.txt", "old.txt", "midway.txt"].map(|name| folder.0.join(name));
    std::fs::create_dir_all(&folder.0).unwrap();
    for path in &paths {
        std::fs::write(path, path.file_name().unwrap().as_encoded_bytes()).unwrap();
    }
    state.attach_files_from_paths(&paths);
    let ids: Vec<String> = uploads(&sent).into_iter().map(|(id, _)| id).collect();
    for (id, server) in ids.iter().zip(["server-fresh", "server-old"]) {
        state.apply_event(ClientEvent::AttachmentUploadReady {
            local_id: id.clone(),
            attachment_id: server.to_owned(),
        });
    }
    state.on_app_quit();
    drop(state);
    // Its upload is two days old.
    let path = folder.0.join("drafts.json");
    let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let files = &mut saved["demo-local"]["composers"][A]["attachments"];
    let at = files[1]["uploaded"][1].as_i64().unwrap();
    files[1]["uploaded"][1] = (at - 2 * 86_400_000).into();
    std::fs::write(&path, saved.to_string()).unwrap();

    let (mut state, sent) = folder.start();
    let status = |state: &AppState, n: usize| state.composer_attachments[n].status.clone();
    assert_eq!(status(&state, 0), ComposerAttachmentStatus::Ready("server-fresh".to_owned()));
    assert_eq!(
        uploads(&sent),
        [(ids[1].clone(), b"old.txt".to_vec()), (ids[2].clone(), b"midway.txt".to_vec())]
    );
    assert!(state.has_uploading_attachments() && !state.can_send_composer());

    // Without a connection they wait for one.
    state.on_app_quit();
    let (mut state, sent) = harness::live();
    state.selected_thread = Some(A.to_owned());
    state.apply_event(ClientEvent::WsStatus(false));
    state.draft_keeper.files = DraftFiles::open(folder.0.clone());
    state.restore_drafts();
    assert_eq!(status(&state, 1), ComposerAttachmentStatus::Waiting);
    assert!(uploads(&sent).is_empty() && !state.can_send_composer());
    state.apply_event(ClientEvent::WsStatus(true));
    assert_eq!(uploads(&sent).len(), 2);
}

#[test]
fn a_message_that_never_arrived_is_a_draft_after_quitting() {
    let folder = Folder::new();
    let (mut state, _sent) = folder.start();
    let (bridge, sent, answers) = ServerBridge::recording_and_answering();
    state.bridge = Some(bridge);
    let idle = state.threads.iter_mut().find(|t| t.id == A).unwrap();
    idle.status = "idle".to_owned();
    state.apply_event(ClientEvent::WsStatus(false));
    write(&mut state, "Sent in a tunnel");
    assert!(state.submit_composer());
    assert!(state.composer_is_empty());
    let (message_id, draft) = commands(&sent)
        .into_iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage { message_id, draft, .. } => Some((message_id, draft)),
            _ => None,
        })
        .expect("a message");
    let error = "Offline".to_owned();
    let thread_id = A.to_owned();
    answers
        .send(ClientEvent::MessageDispatchFailed { thread_id, message_id, draft, error })
        .unwrap();
    answers.send(ClientEvent::Disconnected).unwrap();
    write(&mut state, "And then this");
    state.on_app_quit();

    let (state, _sent) = folder.start();
    let kept = to_markdown(&state.composer);
    assert!(kept.starts_with("Sent in a tunnel") && kept.ends_with("And then this"), "{kept}");
}

#[test]
fn each_server_keeps_its_own_drafts() {
    let folder = Folder::new();
    let (mut state, _sent) = folder.start();
    write(&mut state, "For the first server");
    let first = state.environment.environment_id.clone();
    let shell = |state: &AppState| ShellSnapshot {
        projects: state.projects.to_vec(),
        threads: state.threads.to_vec(),
        ..Default::default()
    };
    let here = shell(&state);
    let mut there = shell(&state);
    there.threads.retain(|t| t.id == B);

    state.apply_event(connected_to("another"));
    assert!(state.composer_is_empty());
    state.apply_event(ClientEvent::ShellLoaded(there.clone()));
    assert_eq!(state.selected_thread.as_deref(), Some(B));
    write(&mut state, "For the second server");

    state.apply_event(connected_to(&first));
    state.apply_event(ClientEvent::ShellLoaded(here));
    state.select_thread(A.to_owned());
    assert_eq!(to_markdown(&state.composer), "For the first server");

    // The thread that opens by itself shows its draft too.
    state.apply_event(connected_to("another"));
    state.apply_event(ClientEvent::ShellLoaded(there));
    assert_eq!(to_markdown(&state.composer), "For the second server");
    state.disconnect_from_server();
    assert!(state.composer_is_empty());
    assert!(!state.draft_keeper.files.of("another").is_empty());
}

#[test]
fn drafts_are_written_a_moment_after_typing() {
    let folder = Folder::new();
    let (state, _sent) = folder.start();
    let mut rt = harness::runtime(state);
    let on_disk = |rt: &mut Runtime<AppState>| {
        rt.state.draft_keeper.files.finish();
        std::fs::read_to_string(folder.0.join("drafts.json")).unwrap_or_default()
    };
    rt.update(|s, tx| {
        s.poll_drafts(tx);
        write(s, "Hello");
        s.poll_drafts(tx);
        s.poll_drafts(tx);
    });
    assert_eq!(on_disk(&mut rt), "", "not on every key");
    std::thread::sleep(std::time::Duration::from_millis(850));
    rt.update(|s, tx| s.poll_drafts(tx));
    assert!(on_disk(&mut rt).contains("Hello"));
}

#[test]
fn a_folder_that_cannot_be_used_says_so_and_loses_nothing_more() {
    let folder = Folder::new();
    std::fs::create_dir_all(&folder.0).unwrap();
    std::fs::write(folder.0.join("drafts.json"), "not json").unwrap();
    let (state, _sent) = folder.start();
    assert!(state.composer_is_empty());
    let kept = std::fs::read_to_string(folder.0.join("drafts-unreadable.json")).unwrap();
    assert_eq!(kept, "not json");

    // A file where the folder should be.
    let blocked = folder.0.join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let (mut state, _sent) = harness::live();
    state.draft_keeper.files = DraftFiles::open(blocked);
    state.restore_drafts();
    write(&mut state, "Draft");
    assert!(state.keeps_drafts());
    state.save_drafts();
    state.draft_keeper.files.finish();
    assert!(!state.keeps_drafts());
    assert!(state.unsaved_work_items(false)[0].contains("unsent drafts"));
}

#[test]
fn remote_origins_and_cloud_accounts_do_not_share_drafts_or_auto_upload_attachments() {
    let folder = Folder::new();
    let (mut state, sent) = folder.start();
    let connect_remote = |url: &str, env_id: &str, via_t3_connect: bool| ClientEvent::Connected {
        base_url: url.to_owned(),
        descriptor: Box::new(EnvironmentDescriptor {
            environment_id: env_id.to_owned(),
            ..Default::default()
        }),
        bearer_token: String::new(),
        ws_live: true,
        paired_over_https: true,
        via_t3_connect,
    };

    let shell = ShellSnapshot {
        projects: state.projects.to_vec(),
        threads: state.threads.to_vec(),
        ..Default::default()
    };

    std::fs::create_dir_all(&folder.0).unwrap();
    let secret_a = folder.0.join("secret.txt");
    let secret_acct_a = folder.0.join("acct-a.txt");
    std::fs::write(&secret_a, b"confidential-payload").unwrap();
    std::fs::write(&secret_acct_a, b"acct-a-secret").unwrap();

    // Save a draft with an un-uploaded local attachment on server A.
    state.apply_event(connect_remote("https://server-a.example", "shared-env", false));
    state.apply_event(ClientEvent::ShellLoaded(shell.clone()));
    state.select_thread(A.to_owned());
    write(&mut state, "Secret notes for A");
    state.attach_files_from_paths(&[secret_a]);
    let _ = uploads(&sent);
    state.save_drafts();
    state.draft_keeper.files.finish();

    // Connect to server B claiming the SAME `environment_id`: must NOT restore or upload A's draft!
    state.apply_event(connect_remote("https://server-b.example", "shared-env", false));
    state.apply_event(ClientEvent::ShellLoaded(shell.clone()));
    state.select_thread(A.to_owned());
    assert!(state.composer_is_empty(), "server B must not inherit server A's draft");
    assert!(
        uploads(&sent).is_empty(),
        "server B must never receive auto-uploaded attachments from server A"
    );

    // Same isolation across two T3 Connect accounts claiming the same `environment_id`.
    state.persisted.cloud_account = Some(crate::t3_connect::PersistedCloudAccount {
        client_token: "tok-a".to_owned(),
        session_id: "sess-a".to_owned(),
        email: "a@example.com".to_owned(),
        account_id: "user_a".to_owned(),
    });
    state.apply_event(connect_remote("https://host.connect.t3.codes", "cloud-env", true));
    state.apply_event(ClientEvent::ShellLoaded(shell.clone()));
    state.select_thread(A.to_owned());
    write(&mut state, "Account A draft");
    state.attach_files_from_paths(&[secret_acct_a]);
    let _ = uploads(&sent);
    state.save_drafts();
    state.draft_keeper.files.finish();

    state.persisted.cloud_account = Some(crate::t3_connect::PersistedCloudAccount {
        client_token: "tok-b".to_owned(),
        session_id: "sess-b".to_owned(),
        email: "b@example.com".to_owned(),
        account_id: "user_b".to_owned(),
    });
    state.apply_event(connect_remote("https://host.connect.t3.codes", "cloud-env", true));
    state.apply_event(ClientEvent::ShellLoaded(shell));
    state.select_thread(A.to_owned());
    assert!(state.composer_is_empty(), "account B must not inherit account A's draft");
    assert!(
        uploads(&sent).is_empty(),
        "account B must never receive auto-uploaded attachments from account A"
    );
}
